//! Platform-specific folder paths and install layout.
//!
//! When `PHOENIX_HELPER_HOME` is set, every file operation happens under that
//! folder. This keeps tests away from the real Discord/Sunbird installation.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Windows,
    Linux,
    Macos,
}

impl Layout {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }

    pub fn sunbird_binary_name(self) -> &'static str {
        match self {
            Self::Windows => "sunbird.exe",
            _ => "sunbird",
        }
    }

    pub fn platform_key(self) -> &'static str {
        match (self, std::env::consts::ARCH) {
            (Self::Windows, "aarch64") => "windows-aarch64",
            (Self::Windows, _) => "windows-x86_64",
            (Self::Macos, "aarch64") => "macos-aarch64",
            (Self::Macos, _) => "macos-x86_64",
            (Self::Linux, "aarch64") => "linux-aarch64",
            (Self::Linux, _) => "linux-x86_64",
        }
    }

    pub fn manifest_platform(self) -> &'static str {
        match self {
            Self::Windows => "win",
            Self::Macos => "osx",
            Self::Linux => "linux",
        }
    }

    pub fn manifest_arch() -> &'static str {
        if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        }
    }
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub layout: Layout,
    /// Discord Phoenix install root (`DiscordPhoenix` on Windows, the equivalent elsewhere).
    pub install_root: PathBuf,
    /// Is `PHOENIX_HELPER_HOME` being used (tests)?
    pub override_active: bool,
    /// Sunbird executable (the `.app` folder on macOS).
    pub sunbird_exe: PathBuf,
    /// Sunbird data folder (plugins.json, unclean-starts live here).
    pub sunbird_data_dir: PathBuf,
    pub home: PathBuf,
}

impl Paths {
    pub fn detect() -> Self {
        let layout = Layout::current();

        if let Some(root) = env::var_os("PHOENIX_HELPER_HOME").filter(|v| !v.is_empty()) {
            return Self::with_override(PathBuf::from(root), layout);
        }

        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));

        match layout {
            Layout::Windows => {
                let local = env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join("AppData").join("Local"));
                let install_root = local.join("DiscordPhoenix");
                Self {
                    layout,
                    sunbird_exe: local.join("Sunbird").join("sunbird.exe"),
                    sunbird_data_dir: install_root.join("sunbird"),
                    install_root,
                    override_active: false,
                    home,
                }
            }
            Layout::Linux => {
                let data = home.join(".local").join("share").join("sunbird");
                let bin = home.join(".local").join("bin").join("sunbird");
                let exe = if data.join("sunbird").exists() {
                    data.join("sunbird")
                } else if bin.exists() {
                    bin
                } else {
                    data.join("sunbird")
                };
                Self {
                    layout,
                    install_root: home.join(".local").join("opt").join("discord-phoenix"),
                    override_active: false,
                    sunbird_exe: exe,
                    sunbird_data_dir: data,
                    home,
                }
            }
            Layout::Macos => {
                let exe = mac_find_app(&home.join("Applications"), "sunbird")
                    .or_else(|| mac_find_app(Path::new("/Applications"), "sunbird"))
                    .unwrap_or_else(|| PathBuf::from("/Applications/Sunbird.app"));
                Self {
                    layout,
                    install_root: home.join("Applications"),
                    override_active: false,
                    sunbird_exe: exe,
                    sunbird_data_dir: home
                        .join("Library")
                        .join("Application Support")
                        .join("Sunbird"),
                    home,
                }
            }
        }
    }

    /// For tests and `PHOENIX_HELPER_HOME`: every path is moved under `root`.
    pub fn with_override(root: PathBuf, layout: Layout) -> Self {
        let sunbird_exe = root.join("Sunbird").join(layout.sunbird_binary_name());
        Self {
            layout,
            sunbird_data_dir: root.join("sunbird"),
            install_root: root.clone(),
            override_active: true,
            sunbird_exe,
            home: root,
        }
    }

    /// Discord application folder (Windows: `DiscordPhoenix\app`, elsewhere: the root).
    pub fn app_dir(&self) -> PathBuf {
        match self.layout {
            Layout::Windows => self.install_root.join("app"),
            _ => self.install_root.clone(),
        }
    }

    /// Sunbird's `.install-discord` marker file.
    pub fn marker_path(&self) -> PathBuf {
        self.install_root.join(".install-discord")
    }

    /// Small file where Phoenix Helper remembers the version it installed.
    pub fn version_marker_path(&self) -> PathBuf {
        match self.layout {
            Layout::Windows => self.app_dir().join(".phoenix-helper-version"),
            _ => self.install_root.join(".phoenix-helper-version"),
        }
    }

    /// Folder holding backups (directly the root on Windows).
    pub fn backup_root(&self) -> PathBuf {
        match self.layout {
            Layout::Windows => self.install_root.clone(),
            _ => self.install_root.join(".phoenix-helper-backups"),
        }
    }

    pub fn work_dir(&self) -> PathBuf {
        self.install_root.join(".phoenix-helper")
    }

    pub fn unclean_starts_path(&self) -> PathBuf {
        self.sunbird_data_dir.join("unclean-starts")
    }

    pub fn plugins_json_path(&self) -> PathBuf {
        self.sunbird_data_dir.join("plugins.json")
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.sunbird_data_dir.join("plugins")
    }

    /// Existing Discord Phoenix install (Discord.exe on Windows, the executable
    /// on Linux, the `.app` folder on macOS).
    pub fn discord_install_path(&self) -> Option<PathBuf> {
        match self.layout {
            Layout::Windows => {
                let exe = self.app_dir().join("Discord.exe");
                exe.exists().then_some(exe)
            }
            Layout::Linux => {
                let candidates = [
                    self.install_root.join("bin").join("discord-phoenix"),
                    self.install_root.join("bin").join("DiscordDevelopment"),
                    self.install_root.join("Discord"),
                    self.install_root.join("discord"),
                    self.install_root.join("DiscordDevelopment"),
                ];
                candidates.into_iter().find(|p| p.exists())
            }
            Layout::Macos => {
                let apps = self.discord_app_bundles();
                if let Some(app) = apps.iter().find(|p| file_name_lower(p).contains("phoenix")) {
                    return Some(app.clone());
                }
                apps.into_iter().next()
            }
        }
    }

    /// Discord-related `.app` bundles on macOS (excluding Sunbird.app).
    pub fn discord_app_bundles(&self) -> Vec<PathBuf> {
        let mut apps = app_bundles(&self.install_root);
        if !self.override_active {
            apps.extend(app_bundles(Path::new("/Applications")));
        }
        apps.retain(|p| file_name_lower(p).contains("discord"));
        apps.sort();
        apps.dedup();
        apps
    }

    /// Path passed to the Sunbird install script (the .app on macOS).
    pub fn discord_launch_target(&self) -> Option<PathBuf> {
        self.discord_install_path()
    }

    /// The actual executable (on macOS `.app/Contents/MacOS/...`).
    pub fn discord_executable(&self) -> Option<PathBuf> {
        let path = self.discord_install_path()?;
        if self.layout != Layout::Macos {
            return Some(path);
        }
        let macos_dir = path.join("Contents").join("MacOS");
        let exe_name = path.file_stem()?.to_string_lossy().to_string();
        let direct = macos_dir.join(&exe_name);
        if direct.exists() {
            return Some(direct);
        }
        fs::read_dir(&macos_dir)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| p.is_file())
    }

    /// Folders whose executables count as "this Phoenix install".
    pub fn phoenix_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        match self.layout {
            // ~/Applications is too broad on macOS; match Phoenix-named bundles only.
            Layout::Macos => {
                roots.extend(
                    self.discord_app_bundles()
                        .into_iter()
                        .filter(|app| file_name_lower(app).contains("phoenix")),
                );
            }
            _ => roots.push(self.app_dir()),
        }
        if self.layout != Layout::Macos
            && let Some(exe) = self.discord_executable()
            && let Some(parent) = exe.parent()
        {
            roots.push(parent.to_path_buf());
        }
        roots.retain(|path| !path.as_os_str().is_empty());
        roots.sort();
        roots.dedup();
        roots
    }

    /// `discord.txt` next to Sunbird (or in its data folder), if present.
    pub fn sunbird_discord_txt(&self) -> Option<PathBuf> {
        let mut candidates = Vec::new();
        if let Some(parent) = self.sunbird_exe.parent() {
            candidates.push(parent.join("discord.txt"));
        }
        candidates.push(self.sunbird_data_dir.join("discord.txt"));
        candidates.into_iter().find(|path| path.exists())
    }

    pub fn sunbird_installed(&self) -> bool {
        if self.override_active {
            return self.sunbird_exe.exists() || self.sunbird_shortcut().is_some();
        }
        match self.layout {
            Layout::Windows => self.sunbird_exe.exists() || self.sunbird_shortcut().is_some(),
            Layout::Linux => {
                self.sunbird_exe.exists()
                    || self
                        .home
                        .join(".local")
                        .join("bin")
                        .join("sunbird")
                        .exists()
            }
            Layout::Macos => {
                self.sunbird_exe.exists()
                    || mac_find_app(&self.home.join("Applications"), "sunbird").is_some()
                    || mac_find_app(Path::new("/Applications"), "sunbird").is_some()
            }
        }
    }

    /// Windows Start Menu programs folder (honors the test override).
    pub fn start_menu_programs_dir(&self) -> PathBuf {
        if self.override_active {
            return self.install_root.join("Start Menu").join("Programs");
        }
        env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.home.join("AppData").join("Roaming"))
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
    }

    /// Linux applications folder (honors the test override).
    pub fn applications_dir(&self) -> PathBuf {
        if self.override_active {
            return self.install_root.join("applications");
        }
        self.home.join(".local").join("share").join("applications")
    }

    /// Desktop folders; OneDrive can redirect the Windows Desktop.
    pub fn desktop_dirs(&self) -> Vec<PathBuf> {
        if self.override_active {
            return vec![self.install_root.join("Desktop")];
        }
        vec![
            self.home.join("Desktop"),
            self.home.join("OneDrive").join("Desktop"),
        ]
    }

    /// Sunbird's own launcher shortcut, if it exists.
    pub fn sunbird_default_shortcut(&self) -> Option<PathBuf> {
        match self.layout {
            Layout::Windows => self.sunbird_shortcut(),
            Layout::Linux => {
                let path = self.applications_dir().join("sunbird.desktop");
                path.exists().then_some(path)
            }
            Layout::Macos => None,
        }
    }

    /// Windows Start Menu shortcut, if present.
    pub fn sunbird_shortcut(&self) -> Option<PathBuf> {
        if self.layout != Layout::Windows {
            return None;
        }
        if self.override_active {
            let path = self.start_menu_programs_dir().join("Sunbird.lnk");
            return path.exists().then_some(path);
        }
        let mut candidates = Vec::new();
        if let Some(appdata) = env::var_os("APPDATA") {
            candidates.push(
                PathBuf::from(appdata)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Start Menu")
                    .join("Programs")
                    .join("Sunbird.lnk"),
            );
        }
        if let Some(programdata) = env::var_os("PROGRAMDATA") {
            candidates.push(
                PathBuf::from(programdata)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Start Menu")
                    .join("Programs")
                    .join("Sunbird.lnk"),
            );
        }
        candidates.into_iter().find(|p| p.exists())
    }

    /// Path where Sunbird appears to be installed (exe or shortcut).
    pub fn sunbird_location(&self) -> Option<PathBuf> {
        if self.sunbird_exe.exists() {
            Some(self.sunbird_exe.clone())
        } else {
            self.sunbird_shortcut()
        }
    }

    /// Newest version found in backup folders (informational only).
    pub fn newest_backup_version(&self) -> Option<(String, PathBuf)> {
        let mut entries = self.backup_entries();
        entries.sort_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
        entries
            .into_iter()
            .rev()
            .find_map(|p| extract_version(&p.file_name()?.to_string_lossy()).map(|v| (v, p)))
    }

    pub fn backup_entries(&self) -> Vec<PathBuf> {
        let dir = self.backup_root();
        let Ok(rd) = fs::read_dir(&dir) else {
            return Vec::new();
        };
        rd.filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                let Some(name) = p.file_name().map(|n| n.to_string_lossy().to_string()) else {
                    return false;
                };
                match self.layout {
                    Layout::Windows => {
                        p.is_dir() && name.starts_with("app-") && name.contains("-backup")
                    }
                    _ => p.is_dir() && name.starts_with("app-"),
                }
            })
            .collect()
    }
}

pub fn read_first_line(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

pub fn app_bundles(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_dir()
                && p.extension()
                    .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("app"))
        })
        .collect()
}

pub fn mac_find_app(dir: &Path, needle: &str) -> Option<PathBuf> {
    let needle = needle.to_lowercase();
    app_bundles(dir)
        .into_iter()
        .find(|p| file_name_lower(p).contains(&needle))
}

pub fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Is `exe` inside `root`? Windows paths are compared case-insensitively and
/// on component boundaries (`app` must not match `app-backup`).
pub fn path_is_within(exe: &Path, root: &Path) -> bool {
    if cfg!(windows) {
        let exe = exe.to_string_lossy().replace('/', "\\").to_lowercase();
        let root = root
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase();
        !root.is_empty() && (exe == root || exe.starts_with(&(root + "\\")))
    } else {
        exe.starts_with(root)
    }
}

/// Extracts a version from names like `app-2.0.101652-backup`.
pub fn extract_version(name: &str) -> Option<String> {
    let rest = name.strip_prefix("app-")?;
    let version: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let version = version.trim_end_matches('.').to_string();
    (!version.is_empty()).then_some(version)
}

pub fn format_mtime(path: &Path) -> Option<String> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let secs = modified.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    Some(format_date(secs))
}

pub fn format_date(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Howard Hinnant's `civil_from_days` algorithm (1970-01-01 = day 0).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_from_backup_name() {
        assert_eq!(
            extract_version("app-2.0.101652-backup").as_deref(),
            Some("2.0.101652")
        );
        assert_eq!(
            extract_version("app-2.0.101321-2-backup").as_deref(),
            Some("2.0.101321")
        );
        assert_eq!(extract_version("app-unknown-backup"), None);
        assert_eq!(extract_version("sunbird"), None);
    }

    #[test]
    fn date_formatting() {
        assert_eq!(format_date(0), "1970-01-01");
        assert_eq!(format_date(1_767_225_600), "2026-01-01");
    }

    #[test]
    fn override_keeps_everything_under_root() {
        let root = std::env::temp_dir().join("phoenix-helper-path-test");
        let paths = Paths::with_override(root.clone(), Layout::Windows);
        assert!(paths.app_dir().starts_with(&root));
        assert!(paths.work_dir().starts_with(&root));
        assert!(paths.unclean_starts_path().starts_with(&root));
        assert!(paths.sunbird_exe.starts_with(&root));
        assert!(paths.override_active);
    }
}
