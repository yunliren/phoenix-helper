//! Detecting the actually installed Discord Phoenix version.
//!
//! Real sources are preferred over Phoenix Helper's own install record:
//! Windows PE version resource, Sunbird's `.install-discord` marker,
//! macOS `Info.plist`, then the helper record, then backup folder names.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::paths::{Layout, Paths, app_bundles, file_name_lower, path_is_within, read_first_line};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VersionSource {
    #[default]
    Unknown,
    PeResource,
    SunbirdMarker,
    MacBundle,
    HelperRecord,
    BackupName,
}

impl VersionSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::PeResource => "Discord.exe version resource",
            Self::SunbirdMarker => "Sunbird install marker",
            Self::MacBundle => "macOS app bundle",
            Self::HelperRecord => "Phoenix Helper install record",
            Self::BackupName => "backup folder name",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct InstalledVersion {
    pub version: Option<String>,
    pub source: VersionSource,
}

pub fn detect(paths: &Paths) -> InstalledVersion {
    if let Some(found) = platform_version(paths) {
        return found;
    }
    if let Some(version) = read_install_record(paths) {
        return InstalledVersion {
            version: Some(version),
            source: VersionSource::HelperRecord,
        };
    }
    if let Some((version, _)) = paths.newest_backup_version() {
        return InstalledVersion {
            version: Some(version),
            source: VersionSource::BackupName,
        };
    }
    InstalledVersion::default()
}

fn platform_version(paths: &Paths) -> Option<InstalledVersion> {
    match paths.layout {
        Layout::Windows => {
            let exe = paths.discord_executable()?;
            let version = windows_file_version(&exe)?;
            Some(InstalledVersion {
                version: Some(version),
                source: VersionSource::PeResource,
            })
        }
        Layout::Linux => read_first_line(&paths.marker_path()).map(|version| InstalledVersion {
            version: Some(version),
            source: VersionSource::SunbirdMarker,
        }),
        Layout::Macos => {
            if let Some(version) = read_first_line(&paths.marker_path()) {
                return Some(InstalledVersion {
                    version: Some(version),
                    source: VersionSource::SunbirdMarker,
                });
            }
            let version = paths.discord_app_bundles().into_iter().find_map(|app| {
                let plist = fs::read_to_string(app.join("Contents").join("Info.plist")).ok()?;
                plist_string(&plist, "CFBundleShortVersionString")
            })?;
            Some(InstalledVersion {
                version: Some(version),
                source: VersionSource::MacBundle,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Own install record (JSON under the app dir)
// ---------------------------------------------------------------------------

pub fn record_path(paths: &Paths) -> PathBuf {
    paths.app_dir().join(".phoenix-helper-install.json")
}

pub fn write_install_record(paths: &Paths, version: &str, channel: &str) -> Result<()> {
    let record = serde_json::json!({
        "version": version,
        "timestamp": SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        "channel": channel,
    });
    let path = record_path(paths);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, serde_json::to_vec_pretty(&record)?)
        .with_context(|| format!("Could not write the install record: {}", path.display()))?;
    Ok(())
}

fn read_install_record(paths: &Paths) -> Option<String> {
    let text = fs::read_to_string(record_path(paths)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("version")?
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

// ---------------------------------------------------------------------------
// Version helpers
// ---------------------------------------------------------------------------

pub fn parse_version(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}

/// Is version `a` newer than version `b`?
pub fn is_newer(a: &str, b: &str) -> bool {
    let a = parse_version(a);
    let b = parse_version(b);
    let len = a.len().max(b.len());
    for i in 0..len {
        let x = *a.get(i).unwrap_or(&0);
        let y = *b.get(i).unwrap_or(&0);
        if x != y {
            return x > y;
        }
    }
    false
}

/// Extracts `<key>...<string>value</string>` from a plist without a full parser.
pub fn plist_string(plist: &str, key: &str) -> Option<String> {
    let marker = format!("<key>{key}</key>");
    let key_pos = plist.find(&marker)?;
    let rest = &plist[key_pos + marker.len()..];
    let start = rest.find("<string>")? + "<string>".len();
    let end = rest[start..].find("</string>")?;
    let value = rest[start..start + end].trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// The PE version resource of any executable (Windows only, `None` elsewhere).
pub fn file_version(path: &Path) -> Option<String> {
    windows_file_version(path)
}

// ---------------------------------------------------------------------------
// All Discord installs (Phoenix, regular Discord, PTB...)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct DiscordInstall {
    /// Install folder (or `.app` bundle on macOS).
    pub path: PathBuf,
    pub exe: Option<PathBuf>,
    pub version: Option<String>,
    pub is_phoenix: bool,
    /// Does Sunbird's `discord.txt` point at this install?
    pub sunbird_targets: bool,
}

pub fn discord_installs(paths: &Paths, sunbird_target: Option<&Path>) -> Vec<DiscordInstall> {
    match paths.layout {
        Layout::Windows => windows_installs(paths, sunbird_target),
        Layout::Linux => linux_installs(paths, sunbird_target),
        Layout::Macos => macos_installs(paths, sunbird_target),
    }
}

fn install_entry(
    paths: &Paths,
    path: PathBuf,
    exe: Option<PathBuf>,
    version: Option<String>,
    target: Option<&Path>,
) -> DiscordInstall {
    let roots = paths.phoenix_roots();
    let is_phoenix = match &exe {
        Some(exe) => roots.iter().any(|root| path_is_within(exe, root)),
        None => roots.iter().any(|root| path_is_within(&path, root)),
    };
    let sunbird_targets = target.is_some_and(|target| match &exe {
        Some(exe) => path_is_within(exe, target),
        None => path_is_within(&path, target),
    });
    DiscordInstall {
        path,
        exe,
        version,
        is_phoenix,
        sunbird_targets,
    }
}

fn windows_installs(paths: &Paths, target: Option<&Path>) -> Vec<DiscordInstall> {
    let Some(parent) = paths.install_root.parent() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path.file_name().is_some_and(|name| {
                    name.to_string_lossy().to_lowercase().starts_with("discord")
                })
        })
        .collect();
    if !dirs.iter().any(|dir| dir == &paths.install_root) {
        dirs.push(paths.install_root.clone());
    }
    dirs.sort();
    dirs.dedup();
    dirs.into_iter()
        .filter_map(|dir| {
            let (exe, app_dir) = windows_exe(&dir);
            if dir != paths.install_root && exe.is_none() {
                return None;
            }
            let version = exe
                .as_deref()
                .and_then(file_version)
                .or_else(|| app_dir.as_deref().and_then(folder_version));
            Some(install_entry(paths, dir, exe, version, target))
        })
        .collect()
}

fn windows_exe(dir: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut app_dirs: Vec<PathBuf> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_dir()
                        && path.file_name().is_some_and(|name| {
                            name.to_string_lossy().to_lowercase().starts_with("app")
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    app_dirs.sort_by(|a, b| {
        let a_name = a
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let b_name = b
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        // The canonical `app` folder first, then the newest `app-*` backup.
        b_name
            .eq("app")
            .cmp(&a_name.eq("app"))
            .then_with(|| b_name.cmp(&a_name))
    });

    for app in &app_dirs {
        let Ok(entries) = fs::read_dir(app) else {
            continue;
        };
        let mut exes: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path.file_name().is_some_and(|name| {
                        let name = name.to_string_lossy().to_lowercase();
                        name.starts_with("discord") && name.ends_with(".exe")
                    })
            })
            .collect();
        // Main executable before helper processes.
        exes.sort_by_key(|path| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let score = if name == "discord.exe"
                || name == "discordptb.exe"
                || name == "discordcanary.exe"
                || name == "discorddevelopment.exe"
            {
                0
            } else if name.contains("helper") {
                2
            } else {
                1
            };
            (score, name)
        });
        if let Some(exe) = exes.into_iter().next() {
            return (Some(exe), Some(app.clone()));
        }
    }
    (None, app_dirs.first().cloned())
}

fn folder_version(app_dir: &Path) -> Option<String> {
    let name = app_dir.file_name()?.to_string_lossy().to_string();
    crate::paths::extract_version(&name)
}

fn linux_installs(paths: &Paths, target: Option<&Path>) -> Vec<DiscordInstall> {
    let mut dirs = vec![paths.install_root.clone()];
    let bases = [
        paths.home.join(".local").join("opt"),
        paths.home.join(".local").join("share"),
        PathBuf::from("/opt"),
        PathBuf::from("/usr/share"),
    ];
    for base in bases {
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if entry.path().is_dir() && name.contains("discord") {
                dirs.push(entry.path());
            }
        }
    }
    dirs.sort();
    dirs.dedup();
    dirs.into_iter()
        .map(|dir| {
            let exe = if dir == paths.install_root {
                paths.discord_install_path()
            } else {
                None
            }
            .or_else(|| linux_exe(&dir));
            let version = if dir == paths.install_root {
                read_first_line(&dir.join(".install-discord"))
            } else {
                None
            };
            install_entry(paths, dir, exe, version, target)
        })
        .collect()
}

fn linux_exe(dir: &Path) -> Option<PathBuf> {
    [
        dir.join("Discord"),
        dir.join("discord"),
        dir.join("bin").join("discord-phoenix"),
        dir.join("bin").join("DiscordDevelopment"),
        dir.join("DiscordDevelopment"),
    ]
    .into_iter()
    .find(|path| path.exists())
}

fn macos_installs(paths: &Paths, target: Option<&Path>) -> Vec<DiscordInstall> {
    let mut apps = app_bundles(&paths.home.join("Applications"));
    if !paths.override_active {
        apps.extend(app_bundles(Path::new("/Applications")));
    }
    apps.retain(|app| file_name_lower(app).contains("discord"));
    apps.sort();
    apps.dedup();
    apps.into_iter()
        .map(|app| {
            let version = fs::read_to_string(app.join("Contents").join("Info.plist"))
                .ok()
                .and_then(|plist| plist_string(&plist, "CFBundleShortVersionString"));
            let exe = fs::read_dir(app.join("Contents").join("MacOS"))
                .ok()
                .and_then(|entries| {
                    entries
                        .flatten()
                        .map(|entry| entry.path())
                        .find(|path| path.is_file())
                });
            install_entry(paths, app, exe, version, target)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Windows PE version resource (windows-sys FFI)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn windows_file_version(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `wide` is NUL-terminated, the buffer is sized by the API, and
    // every returned pointer is only read for the length the API reports.
    unsafe {
        let mut handle = 0u32;
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), handle, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }

        let translation_key: Vec<u16> = "\\VarFileInfo\\Translation\0".encode_utf16().collect();
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(
            data.as_ptr().cast(),
            translation_key.as_ptr(),
            &mut ptr,
            &mut len,
        ) == 0
            || len < 4
            || ptr.is_null()
        {
            return None;
        }
        let translation = std::slice::from_raw_parts(ptr as *const u16, 2);
        let sub_key: Vec<u16> = format!(
            "\\StringFileInfo\\{:04x}{:04x}\\FileVersion\0",
            translation[0], translation[1]
        )
        .encode_utf16()
        .collect();

        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(data.as_ptr().cast(), sub_key.as_ptr(), &mut ptr, &mut len) == 0
            || len == 0
            || ptr.is_null()
        {
            return None;
        }
        let value = std::slice::from_raw_parts(ptr as *const u16, len as usize);
        let text = String::from_utf16_lossy(value);
        let text = text.trim_matches('\0').trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}

#[cfg(not(windows))]
fn windows_file_version(_path: &Path) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison() {
        assert!(is_newer("2.0.101652", "2.0.101321"));
        assert!(!is_newer("2.0.101321", "2.0.101652"));
        assert!(!is_newer("2.0.101652", "2.0.101652"));
        assert!(is_newer("2.1", "2.0.999"));
        assert!(!is_newer("2.0", "2.0.0.1"));
        assert!(is_newer("v0.8.5", "0.8.4"));
    }

    #[test]
    fn parses_bundle_version_from_plist() {
        let plist = r#"<dict>
            <key>CFBundleName</key><string>Discord</string>
            <key>CFBundleShortVersionString</key>
            <string>2.0.101652</string>
        </dict>"#;
        assert_eq!(
            plist_string(plist, "CFBundleShortVersionString").as_deref(),
            Some("2.0.101652")
        );
        assert_eq!(plist_string(plist, "MissingKey"), None);
    }

    #[test]
    fn prefers_real_marker_over_helper_record() {
        let root = std::env::temp_dir().join(format!(
            "phoenix-helper-version-{}-{}",
            std::process::id(),
            1
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::with_override(root.clone(), Layout::Linux);
        fs::write(paths.marker_path(), "2.0.101652\n").unwrap();
        write_install_record(&paths, "2.0.101321", "stable").unwrap();

        let detected = detect(&paths);
        assert_eq!(detected.version.as_deref(), Some("2.0.101652"));
        assert_eq!(detected.source, VersionSource::SunbirdMarker);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lists_phoenix_and_regular_installs() {
        let root =
            std::env::temp_dir().join(format!("phoenix-helper-installs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let local = root.join("Local");
        let phoenix = local.join("DiscordPhoenix");
        let regular = local.join("Discord");
        fs::create_dir_all(phoenix.join("app")).unwrap();
        fs::write(phoenix.join("app").join("Discord.exe"), b"x").unwrap();
        fs::create_dir_all(regular.join("app-1.0.9000")).unwrap();
        fs::write(regular.join("app-1.0.9000").join("Discord.exe"), b"x").unwrap();

        let paths = Paths::with_override(phoenix.clone(), Layout::Windows);
        let installs = discord_installs(&paths, Some(&phoenix.join("app")));
        assert_eq!(installs.len(), 2);

        let phoenix_entry = installs
            .iter()
            .find(|install| install.is_phoenix)
            .expect("Phoenix install missing");
        assert!(phoenix_entry.sunbird_targets);

        let regular_entry = installs
            .iter()
            .find(|install| !install.is_phoenix)
            .expect("regular Discord install missing");
        assert_eq!(regular_entry.version.as_deref(), Some("1.0.9000"));
        assert!(!regular_entry.sunbird_targets);

        let _ = fs::remove_dir_all(&root);
    }

    /// Manual only: reads the real Discord.exe (never modifies it).
    /// `cargo test reads_real_discord_version -- --ignored`
    #[cfg(windows)]
    #[test]
    #[ignore = "reads the real Discord.exe version resource"]
    fn reads_real_discord_version() {
        let paths = Paths::detect();
        let Some(exe) = paths.discord_executable() else {
            eprintln!("Discord.exe not installed; skipping");
            return;
        };
        let version = windows_file_version(&exe).expect("could not read the version resource");
        assert!(version.starts_with("2."), "unexpected version: {version}");
        eprintln!("{} -> {version}", exe.display());
    }
}
