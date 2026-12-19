//! Detecting the actually installed Discord Phoenix version.
//!
//! Real sources are preferred over Phoenix Helper's own install record:
//! Windows PE version resource, Sunbird's `.install-discord` marker,
//! macOS `Info.plist`, then the helper record, then backup folder names.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::paths::{Layout, Paths, read_first_line};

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
