//! Start Menu / application launcher shortcuts.
//!
//! All file operations honor `PHOENIX_HELPER_HOME` through [`Paths`].

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::paths::{Layout, Paths};

/// Which executable a "Discord Phoenix" launcher should start.
pub fn launcher_target(sunbird_installed: bool, sunbird_exe: &Path, discord_exe: &Path) -> PathBuf {
    if sunbird_installed {
        sunbird_exe.to_path_buf()
    } else {
        discord_exe.to_path_buf()
    }
}

/// Creates or refreshes the launcher shortcut for the installed Phoenix.
/// Returns the written path, or `None` when nothing is needed (macOS).
pub fn refresh(paths: &Paths) -> Result<Option<PathBuf>> {
    let Some(discord_install) = paths.discord_install_path() else {
        return Ok(None);
    };

    match paths.layout {
        Layout::Windows => {
            let sunbird_launcher = if paths.sunbird_exe.exists() {
                paths.sunbird_exe.clone()
            } else {
                paths
                    .sunbird_location()
                    .unwrap_or_else(|| paths.sunbird_exe.clone())
            };
            let discord_exe = paths.discord_executable().unwrap_or(discord_install);
            let target =
                launcher_target(paths.sunbird_installed(), &sunbird_launcher, &discord_exe);
            let link = shortcut_path(paths).context("No shortcut path on Windows")?;
            if let Some(parent) = link.parent() {
                fs::create_dir_all(parent).context("Could not create the Start Menu folder")?;
            }
            create_windows_shortcut(&target, &link)?;
            Ok(Some(link))
        }
        Layout::Linux => {
            let exe = paths.discord_executable().unwrap_or(discord_install);
            let path = shortcut_path(paths).context("No shortcut path on Linux")?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).context("Could not create the applications folder")?;
            }
            fs::write(&path, desktop_entry(&exe)).context("Could not write the .desktop file")?;
            Ok(Some(path))
        }
        Layout::Macos => Ok(None),
    }
}

/// Where the launcher shortcut lives (also used for display).
pub fn shortcut_path(paths: &Paths) -> Option<PathBuf> {
    match paths.layout {
        Layout::Windows => Some(start_menu_dir(paths).join("Discord Phoenix.lnk")),
        Layout::Linux => Some(applications_dir(paths).join("discord-phoenix.desktop")),
        Layout::Macos => None,
    }
}

fn start_menu_dir(paths: &Paths) -> PathBuf {
    if paths.override_active {
        return paths.install_root.join("Start Menu");
    }
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| paths.home.join("AppData").join("Roaming"))
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
}

fn applications_dir(paths: &Paths) -> PathBuf {
    if paths.override_active {
        return paths.install_root.join("applications");
    }
    paths.home.join(".local").join("share").join("applications")
}

/// Minimal freedesktop entry for the installed Phoenix binary.
pub fn desktop_entry(exec: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Discord Phoenix\n\
         Comment=Discord Phoenix with Sunbird\n\
         Exec={}\n\
         Terminal=false\n\
         Categories=Network;InstantMessaging;\n",
        desktop_exec(exec)
    )
}

fn desktop_exec(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if raw
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '$' | '`'))
    {
        let escaped = raw
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace('`', "\\`");
        format!("\"{escaped}\"")
    } else {
        raw.into_owned()
    }
}

#[cfg(windows)]
fn create_windows_shortcut(target: &Path, link: &Path) -> Result<()> {
    use mslnk::ShellLink;

    let mut shell_link = ShellLink::new(target)
        .map_err(|err| anyhow::anyhow!("Could not prepare the shortcut: {err}"))?;
    shell_link.set_name(Some("Discord Phoenix".into()));
    shell_link.set_icon_location(Some(target.to_string_lossy().into_owned()));
    shell_link
        .create_lnk(link)
        .map_err(|err| anyhow::anyhow!("Could not write the shortcut: {err}"))?;
    Ok(())
}

#[cfg(not(windows))]
fn create_windows_shortcut(_target: &Path, _link: &Path) -> Result<()> {
    anyhow::bail!("Windows shortcuts can only be created on Windows")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "phoenix-helper-shortcut-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn launcher_target_prefers_sunbird_when_installed() {
        let sunbird = Path::new(r"C:\Sunbird\sunbird.exe");
        let discord = Path::new(r"C:\Discord\Discord.exe");
        assert_eq!(launcher_target(true, sunbird, discord), sunbird);
        assert_eq!(launcher_target(false, sunbird, discord), discord);
    }

    #[test]
    fn desktop_entry_quotes_paths_with_spaces() {
        let entry = desktop_entry(Path::new("/opt/discord-phoenix/Discord"));
        assert!(entry.contains("Name=Discord Phoenix"));
        assert!(entry.contains("Exec=/opt/discord-phoenix/Discord"));

        let spaced = desktop_entry(Path::new("/opt/my discord/Discord"));
        assert!(spaced.contains("Exec=\"/opt/my discord/Discord\""));
    }

    #[test]
    fn shortcut_paths_stay_under_override() {
        let root = temp_root("path");
        for layout in [Layout::Windows, Layout::Linux] {
            let paths = Paths::with_override(root.clone(), layout);
            let path = shortcut_path(&paths).unwrap();
            assert!(
                path.starts_with(&root),
                "layout {layout:?}: {}",
                path.display()
            );
        }
        let mac = Paths::with_override(root, Layout::Macos);
        assert!(shortcut_path(&mac).is_none());
    }

    #[test]
    fn linux_desktop_file_is_written_under_override() {
        let root = temp_root("linux");
        fs::write(root.join("Discord"), b"x").unwrap();
        let paths = Paths::with_override(root.clone(), Layout::Linux);
        let written = refresh(&paths).unwrap().expect("desktop file");
        assert!(written.starts_with(&root));
        let content = fs::read_to_string(&written).unwrap();
        assert!(content.contains("Name=Discord Phoenix"));
        assert!(content.contains("Exec="));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn windows_shortcut_is_written_under_override() {
        let root = temp_root("windows");
        let paths = Paths::with_override(root.clone(), Layout::Windows);
        fs::create_dir_all(paths.app_dir()).unwrap();
        fs::write(paths.app_dir().join("Discord.exe"), b"x").unwrap();
        fs::create_dir_all(paths.sunbird_exe.parent().unwrap()).unwrap();
        fs::write(&paths.sunbird_exe, b"x").unwrap();

        let link = refresh(&paths).unwrap().expect("shortcut");
        assert!(link.starts_with(&root));
        assert!(link.exists(), "shortcut was not created");
        let _ = fs::remove_dir_all(&root);
    }
}
