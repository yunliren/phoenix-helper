//! Sunbird detection, installation and launching.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::install::{self, Progress};
use crate::paths::{Layout, Paths, read_first_line};

const GITHUB_LATEST: &str = "https://api.github.com/repos/sunbird-tools/sunbird/releases/latest";
const SUNBIRD_LINUX_SH: &str = "https://assets.sunbird.tools/plugins/sunbird-linux.sh";
const SUNBIRD_MACOS_SH: &str = "https://assets.sunbird.tools/plugins/sunbird-macos.sh";

#[derive(Clone, Debug, Default)]
pub struct SunbirdStatus {
    pub installed: bool,
    pub location: Option<PathBuf>,
    pub version: Option<String>,
    /// Discord path Sunbird is configured to start (from discord.txt).
    pub target: Option<PathBuf>,
}

pub fn detect(paths: &Paths) -> SunbirdStatus {
    let location = paths.sunbird_location();
    let version = location.as_ref().and_then(|p| {
        let dir = if p.is_dir() {
            p.as_path()
        } else {
            p.parent().unwrap_or(Path::new("."))
        };
        read_first_line(&dir.join("version.txt"))
            .or_else(|| read_first_line(&paths.sunbird_data_dir.join("version.txt")))
    });
    let target = paths
        .sunbird_discord_txt()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| parse_discord_txt(&text));
    SunbirdStatus {
        installed: paths.sunbird_installed(),
        location,
        version,
        target,
    }
}

/// Reads Sunbird's `discord.txt`: either `discord=<path>` or a plain path line.
pub fn parse_discord_txt(text: &str) -> Option<PathBuf> {
    let mut fallback = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(value) = line.strip_prefix("discord=") {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        }
        if fallback.is_none() {
            let value = line.trim_matches('"');
            if !value.is_empty() {
                fallback = Some(PathBuf::from(value));
            }
        }
    }
    fallback
}

pub fn launch(paths: &Paths) -> Result<()> {
    if !paths.sunbird_installed() {
        bail!("Sunbird is not installed.");
    }
    match paths.layout {
        Layout::Windows | Layout::Linux => {
            let exe = paths
                .sunbird_location()
                .unwrap_or_else(|| paths.sunbird_exe.clone());
            let is_shortcut = exe
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"));
            if is_shortcut {
                Command::new("cmd")
                    .args(["/C", "start", "", &exe.to_string_lossy()])
                    .spawn()
                    .context("Could not open the Sunbird shortcut")?;
            } else {
                Command::new(&exe)
                    .spawn()
                    .with_context(|| format!("Could not start Sunbird: {}", exe.display()))?;
            }
        }
        Layout::Macos => {
            Command::new("open")
                .args(["-a", "Sunbird"])
                .spawn()
                .context("Could not open Sunbird (open -a Sunbird)")?;
        }
    }
    Ok(())
}

pub fn install(paths: &Paths, progress: &mut dyn FnMut(Progress)) -> Result<String> {
    match paths.layout {
        Layout::Windows => install_windows(paths, progress),
        _ => install_script(paths, progress),
    }
}

#[derive(Deserialize)]
struct GhRelease {
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

fn install_windows(paths: &Paths, progress: &mut dyn FnMut(Progress)) -> Result<String> {
    progress(Progress {
        fraction: 0.0,
        text: "Looking for the Sunbird installer…".into(),
    });
    let release: GhRelease =
        install::get_json(GITHUB_LATEST).context("Could not get Sunbird release info (GitHub)")?;

    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };
    let lower = |s: &str| s.to_lowercase();
    let asset = release
        .assets
        .iter()
        .find(|a| {
            let n = lower(&a.name);
            n.contains("windows") && n.contains(arch) && n.ends_with(".exe")
        })
        .or_else(|| {
            release.assets.iter().find(|a| {
                let n = lower(&a.name);
                n.contains("windows") && n.ends_with(".exe")
            })
        })
        .context("Could not find the Sunbird installer (no Windows exe in the GitHub release).")?;

    let dest = paths.work_dir().join("sunbird-setup.exe");
    install::download_url(
        &asset.browser_download_url,
        &dest,
        "Downloading Sunbird",
        progress,
    )?;
    Command::new(&dest)
        .spawn()
        .context("Could not start the Sunbird installer")?;
    Ok("The Sunbird installer was opened. Finish it, then press 'Problem check > Refresh'.".into())
}

fn install_script(paths: &Paths, progress: &mut dyn FnMut(Progress)) -> Result<String> {
    let target = paths
        .discord_launch_target()
        .context("Discord Phoenix is not installed; install Discord first.")?;
    let url = if paths.layout == Layout::Macos {
        SUNBIRD_MACOS_SH
    } else {
        SUNBIRD_LINUX_SH
    };
    let script = paths.work_dir().join("sunbird-install.sh");
    install::download_url(
        url,
        &script,
        "Downloading the Sunbird install script",
        progress,
    )?;

    progress(Progress {
        fraction: 0.9,
        text: "Installing Sunbird…".into(),
    });
    let output = Command::new("sh")
        .arg(&script)
        .arg(&target)
        .output()
        .context("Could not run the Sunbird install script")?;
    let _ = fs::remove_file(&script);

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = lines
            .iter()
            .rev()
            .take(4)
            .rev()
            .copied()
            .collect::<Vec<_>>()
            .join(" | ");
        bail!(
            "The Sunbird install script failed (exit code {}). {}",
            output.status.code().unwrap_or(-1),
            tail
        );
    }
    Ok("Sunbird installed.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_discord_txt() {
        assert_eq!(
            parse_discord_txt(r"discord=C:\A\Phoenix\app"),
            Some(PathBuf::from(r"C:\A\Phoenix\app"))
        );
        assert_eq!(
            parse_discord_txt(r"C:\A\Discord\app-1.0"),
            Some(PathBuf::from(r"C:\A\Discord\app-1.0"))
        );
        assert_eq!(
            parse_discord_txt("\"C:\\A\\Discord\\app\"\n"),
            Some(PathBuf::from(r"C:\A\Discord\app"))
        );
        assert_eq!(
            parse_discord_txt("discord=C:\\first\nC:\\second\n"),
            Some(PathBuf::from(r"C:\first"))
        );
        assert_eq!(parse_discord_txt("  \n# comment\n"), None);
    }
}
