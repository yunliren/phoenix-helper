//! Start Menu / application launcher shortcuts and the Shortcuts manager.
//!
//! All file operations honor `PHOENIX_HELPER_HOME` through [`Paths`].

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::paths::{Layout, Paths, path_is_within};

pub const CANONICAL_NAME: &str = "Discord Phoenix (Sunbird)";
const CANONICAL_DESKTOP_FILE: &str = "discord-phoenix-sunbird.desktop";

// ---------------------------------------------------------------------------
// Public data
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ShortcutEntry {
    pub path: PathBuf,
    pub name: String,
    pub target: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutStatus {
    Ok,
    Wrong,
    Duplicate,
    Stale,
}

impl ShortcutStatus {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Ok => "[OK]",
            Self::Wrong => "[WRONG]",
            Self::Duplicate => "[DUPLICATE]",
            Self::Stale => "[STALE]",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ClassifiedShortcut {
    pub entry: ShortcutEntry,
    pub status: ShortcutStatus,
    pub canonical: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ShortcutScan {
    pub entries: Vec<ClassifiedShortcut>,
    pub canonical_path: Option<PathBuf>,
    pub canonical_target: Option<PathBuf>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ShortcutFixReport {
    pub actions: Vec<String>,
    pub errors: Vec<String>,
}

// ---------------------------------------------------------------------------
// Canonical shortcut
// ---------------------------------------------------------------------------

/// Sunbird if available, otherwise the Phoenix executable.
pub fn canonical_target(paths: &Paths) -> Option<PathBuf> {
    if paths.sunbird_installed() {
        if paths.sunbird_exe.exists() {
            return Some(paths.sunbird_exe.clone());
        }
        if let Some(location) = paths.sunbird_location() {
            return Some(location);
        }
    }
    paths.discord_executable()
}

/// The canonical `Discord Phoenix (Sunbird)` shortcut path.
pub fn shortcut_path(paths: &Paths) -> Option<PathBuf> {
    match paths.layout {
        Layout::Windows => Some(start_menu_dir(paths).join(format!("{CANONICAL_NAME}.lnk"))),
        Layout::Linux => Some(applications_dir(paths).join(CANONICAL_DESKTOP_FILE)),
        Layout::Macos => None,
    }
}

/// Creates or refreshes the canonical launcher shortcut.
/// Returns the written path, or `None` when nothing is needed (macOS/no target).
pub fn refresh(paths: &Paths) -> Result<Option<PathBuf>> {
    let Some(target) = canonical_target(paths) else {
        return Ok(None);
    };
    let Some(path) = shortcut_path(paths) else {
        return Ok(None);
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!("Could not create the shortcut folder: {}", parent.display())
        })?;
    }
    write_shortcut(&path, &target, CANONICAL_NAME)?;
    Ok(Some(path))
}

fn write_shortcut(path: &Path, target: &Path, name: &str) -> Result<()> {
    match extension(path).as_deref() {
        Some("lnk") => create_windows_shortcut(target, path, name),
        Some("desktop") => fs::write(path, desktop_entry_named(target, name))
            .with_context(|| format!("Could not write: {}", path.display())),
        _ => bail!("Unsupported shortcut type: {}", path.display()),
    }
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
}

// ---------------------------------------------------------------------------
// Shortcut folders
// ---------------------------------------------------------------------------

fn start_menu_dir(paths: &Paths) -> PathBuf {
    if paths.override_active {
        return paths.install_root.join("Start Menu").join("Programs");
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

fn desktop_dirs(paths: &Paths) -> Vec<PathBuf> {
    if paths.override_active {
        return vec![paths.install_root.join("Desktop")];
    }
    vec![
        paths.home.join("Desktop"),
        paths.home.join("OneDrive").join("Desktop"),
    ]
}

fn shortcut_dirs(paths: &Paths) -> Vec<PathBuf> {
    let mut dirs = match paths.layout {
        Layout::Windows => vec![start_menu_dir(paths)],
        Layout::Linux => vec![applications_dir(paths)],
        Layout::Macos => return Vec::new(),
    };
    dirs.extend(desktop_dirs(paths));
    dirs
}

// ---------------------------------------------------------------------------
// Scanning and classification
// ---------------------------------------------------------------------------

pub fn scan(paths: &Paths) -> ShortcutScan {
    let mut scan = ShortcutScan {
        canonical_path: shortcut_path(paths),
        canonical_target: canonical_target(paths),
        ..Default::default()
    };

    let mut files = Vec::new();
    for dir in shortcut_dirs(paths) {
        collect_files(&dir, 3, &mut files);
    }
    files.sort();
    files.dedup();

    let wanted_ext = match paths.layout {
        Layout::Windows => "lnk",
        Layout::Linux => "desktop",
        Layout::Macos => return scan,
    };
    files.retain(|file| extension(file).as_deref() == Some(wanted_ext));

    let lnk_files: Vec<PathBuf> = files
        .iter()
        .filter(|file| extension(file).as_deref() == Some("lnk"))
        .cloned()
        .collect();
    let lnk_targets = if lnk_files.is_empty() {
        HashMap::new()
    } else {
        match resolve_lnk_targets(paths, &lnk_files) {
            Ok(targets) => targets,
            Err(err) => {
                scan.errors
                    .push(format!("Could not read .lnk targets: {err:#}"));
                HashMap::new()
            }
        }
    };

    let mut entries = Vec::new();
    for file in files {
        let (name, target) = if extension(&file).as_deref() == Some("desktop") {
            let (name, target) = read_desktop_entry(&file);
            (name, target)
        } else {
            let name = file
                .file_stem()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            (Some(name), lnk_targets.get(&file).cloned().flatten())
        };
        let name = name.unwrap_or_else(|| {
            file.file_stem()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        });
        if !contains_keyword(&name) && !contains_keyword(&file.to_string_lossy()) {
            continue;
        }
        entries.push(ShortcutEntry {
            path: file,
            name,
            target,
        });
    }

    scan.entries = classify(
        &entries,
        paths.sunbird_installed(),
        scan.canonical_target.as_deref(),
        scan.canonical_path.as_deref(),
    );
    scan
}

fn collect_files(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, depth - 1, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn contains_keyword(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("discord") || text.contains("phoenix") || text.contains("sunbird")
}

/// Pure classification used by the UI and tests.
pub fn classify(
    entries: &[ShortcutEntry],
    sunbird_installed: bool,
    canonical_target: Option<&Path>,
    canonical_path: Option<&Path>,
) -> Vec<ClassifiedShortcut> {
    let mut result: Vec<ClassifiedShortcut> = entries
        .iter()
        .map(|entry| {
            let canonical = canonical_path.is_some_and(|path| same_path(&entry.path, path));
            let canonical_ok = canonical
                && match (canonical_target, entry.target.as_deref()) {
                    (Some(expected), Some(actual)) => same_path(expected, actual),
                    _ => false,
                };
            let stale = entry.target.as_ref().is_none_or(|target| !target.exists());
            let wrong = sunbird_installed
                && entry.name.to_lowercase().contains("discord phoenix")
                && entry.target.as_deref().is_some_and(is_raw_discord_exe);
            let status = if canonical_ok {
                ShortcutStatus::Ok
            } else if stale {
                ShortcutStatus::Stale
            } else if wrong {
                ShortcutStatus::Wrong
            } else {
                ShortcutStatus::Ok
            };
            ClassifiedShortcut {
                entry: entry.clone(),
                status,
                canonical,
            }
        })
        .collect();

    // Same display name with different targets -> mark the extra ones.
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, item) in result.iter().enumerate() {
        groups
            .entry(item.entry.name.to_lowercase())
            .or_default()
            .push(index);
    }
    for indices in groups.values().filter(|group| group.len() > 1) {
        if !has_different_targets(&result, indices) {
            continue;
        }
        let keeper = indices
            .iter()
            .find(|index| result[**index].canonical)
            .or_else(|| {
                indices.iter().find(|index| {
                    result[**index]
                        .entry
                        .target
                        .as_ref()
                        .is_some_and(|target| target.exists())
                })
            })
            .copied()
            .unwrap_or(indices[0]);
        for index in indices {
            if *index != keeper && result[*index].status == ShortcutStatus::Ok {
                result[*index].status = ShortcutStatus::Duplicate;
            }
        }
    }
    result
}

fn has_different_targets(entries: &[ClassifiedShortcut], indices: &[usize]) -> bool {
    for a in 0..indices.len() {
        for b in (a + 1)..indices.len() {
            let ta = entries[indices[a]].entry.target.as_deref();
            let tb = entries[indices[b]].entry.target.as_deref();
            let same = match (ta, tb) {
                (Some(x), Some(y)) => same_path(x, y),
                (None, None) => true,
                _ => false,
            };
            if !same {
                return true;
            }
        }
    }
    false
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    path_is_within(a, b) && path_is_within(b, a)
}

pub fn is_raw_discord_exe(path: &Path) -> bool {
    path.file_name()
        .map(|name| {
            let name = name.to_string_lossy().to_lowercase();
            name.starts_with("discord") && name.ends_with(".exe")
        })
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// One-click fix
// ---------------------------------------------------------------------------

pub fn fix(paths: &Paths, remove_duplicates: bool, scan: &ShortcutScan) -> ShortcutFixReport {
    let mut report = ShortcutFixReport::default();

    match refresh(paths) {
        Ok(Some(path)) => report
            .actions
            .push(format!("Canonical shortcut refreshed: {}", path.display())),
        Ok(None) => report
            .actions
            .push("No Discord Phoenix or Sunbird target; canonical shortcut skipped.".into()),
        Err(err) => report.errors.push(format!("Canonical shortcut: {err:#}")),
    }

    let sunbird_target = if paths.sunbird_installed() {
        if paths.sunbird_exe.exists() {
            Some(paths.sunbird_exe.clone())
        } else {
            paths.sunbird_location()
        }
    } else {
        None
    };

    // Retarget one legacy "Discord Phoenix" shortcut at Sunbird.
    if let Some(sunbird) = &sunbird_target {
        let candidate = scan
            .entries
            .iter()
            .filter(|item| item.entry.name.eq_ignore_ascii_case("Discord Phoenix"))
            .filter(|item| item.entry.target.as_deref().is_some_and(is_raw_discord_exe))
            .min_by_key(|item| {
                let in_start_menu = item
                    .entry
                    .path
                    .parent()
                    .is_some_and(|parent| parent.starts_with(start_menu_dir(paths)));
                (!in_start_menu, item.entry.path.clone())
            });
        if let Some(item) = candidate {
            match write_shortcut(&item.entry.path, sunbird, "Discord Phoenix") {
                Ok(()) => report.actions.push(format!(
                    "Retargeted {} -> {}",
                    item.entry.path.display(),
                    sunbird.display()
                )),
                Err(err) => report.errors.push(format!(
                    "Could not retarget {}: {err:#}",
                    item.entry.path.display()
                )),
            }
        }
    }

    if remove_duplicates {
        for item in &scan.entries {
            if item.status != ShortcutStatus::Duplicate {
                continue;
            }
            // Only Phoenix-named duplicates; never Discord's own shortcuts.
            if !item.entry.name.to_lowercase().contains("phoenix") {
                continue;
            }
            if item
                .entry
                .target
                .as_deref()
                .is_some_and(|target| useful_target(paths, target, sunbird_target.as_deref()))
            {
                continue;
            }
            match fs::remove_file(&item.entry.path) {
                Ok(()) => report.actions.push(format!(
                    "Removed duplicate: {} ({})",
                    item.entry.path.display(),
                    item.entry
                        .target
                        .as_ref()
                        .map(|t| t.display().to_string())
                        .unwrap_or_else(|| "target unknown".into())
                )),
                Err(err) => report.errors.push(format!(
                    "Could not remove {}: {err}",
                    item.entry.path.display()
                )),
            }
        }
    }

    report
}

fn useful_target(paths: &Paths, target: &Path, sunbird_target: Option<&Path>) -> bool {
    if sunbird_target.is_some_and(|sunbird| same_path(target, sunbird)) {
        return true;
    }
    if paths
        .phoenix_roots()
        .iter()
        .any(|root| path_is_within(target, root))
    {
        return true;
    }
    if path_is_within(target, &paths.sunbird_data_dir) {
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// .desktop files
// ---------------------------------------------------------------------------

pub fn desktop_entry_named(exec: &Path, name: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={name}\n\
         Comment={name}\n\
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

fn read_desktop_entry(path: &Path) -> (Option<String>, Option<PathBuf>) {
    let Ok(text) = fs::read_to_string(path) else {
        return (None, None);
    };
    let mut name = None;
    let mut exec = None;
    for line in text.lines() {
        let line = line.trim();
        if name.is_none()
            && let Some(value) = line.strip_prefix("Name=")
        {
            name = Some(value.trim().to_string());
        } else if exec.is_none()
            && let Some(value) = line.strip_prefix("Exec=")
        {
            exec = parse_exec(value);
        }
    }
    (name, exec)
}

fn parse_exec(value: &str) -> Option<PathBuf> {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('"') {
        let end = rest.find('"')?;
        Some(PathBuf::from(&rest[..end]))
    } else {
        let first = value.split_whitespace().next()?;
        Some(PathBuf::from(first))
    }
}

// ---------------------------------------------------------------------------
// Reading .lnk targets
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn resolve_lnk_targets(
    paths: &Paths,
    files: &[PathBuf],
) -> Result<HashMap<PathBuf, Option<PathBuf>>> {
    if files.is_empty() {
        return Ok(HashMap::new());
    }
    let work = paths.work_dir();
    fs::create_dir_all(&work).context("Could not create the working folder")?;
    let query = work.join(format!("lnk-query-{}.json", std::process::id()));
    let payload: Vec<String> = files
        .iter()
        .map(|file| file.to_string_lossy().to_string())
        .collect();
    fs::write(&query, serde_json::to_vec(&payload)?).context("Could not write the .lnk query")?;

    let query_literal = query.display().to_string().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         $ws=New-Object -ComObject WScript.Shell; \
         $items=Get-Content -Raw -LiteralPath '{query_literal}' | ConvertFrom-Json; \
         $result=@{{}}; \
         foreach($item in $items){{ \
             $value=''; \
             try {{ $value=$ws.CreateShortcut([string]$item).TargetPath }} catch {{ $value='' }}; \
             $result[[string]$item]=$value \
         }}; \
         $result | ConvertTo-Json -Compress"
    );
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .context("Could not run PowerShell to read .lnk targets")?;
    let _ = fs::remove_file(&query);

    let text = String::from_utf8_lossy(&output.stdout);
    let parsed: HashMap<String, String> = serde_json::from_str(text.trim()).unwrap_or_default();
    Ok(files
        .iter()
        .map(|file| {
            let target = parsed
                .get(&file.to_string_lossy().to_string())
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .map(PathBuf::from);
            (file.clone(), target)
        })
        .collect())
}

#[cfg(not(windows))]
fn resolve_lnk_targets(
    _paths: &Paths,
    _files: &[PathBuf],
) -> Result<HashMap<PathBuf, Option<PathBuf>>> {
    Ok(HashMap::new())
}

// ---------------------------------------------------------------------------
// Writing .lnk files
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn create_windows_shortcut(target: &Path, link: &Path, name: &str) -> Result<()> {
    use mslnk::ShellLink;

    let mut shell_link = ShellLink::new(target)
        .map_err(|err| anyhow::anyhow!("Could not prepare the shortcut: {err}"))?;
    shell_link.set_name(Some(name.into()));
    shell_link.set_icon_location(Some(target.to_string_lossy().into_owned()));
    shell_link
        .create_lnk(link)
        .map_err(|err| anyhow::anyhow!("Could not write the shortcut: {err}"))?;
    Ok(())
}

#[cfg(not(windows))]
fn create_windows_shortcut(_target: &Path, _link: &Path, _name: &str) -> Result<()> {
    bail!("Windows shortcuts can only be created on Windows")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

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

    fn entry(name: &str, target: Option<&str>, path: &str) -> ShortcutEntry {
        ShortcutEntry {
            path: PathBuf::from(path),
            name: name.into(),
            target: target.map(PathBuf::from),
        }
    }

    #[test]
    fn classifies_ok_wrong_duplicate_stale() {
        let root = temp_root("classify");
        let existing = root.join("Discord.exe");
        fs::write(&existing, b"x").unwrap();
        let other = root.join("other.exe");
        fs::write(&other, b"x").unwrap();
        let missing = root.join("missing.exe");
        let sunbird = root.join("sunbird.exe");
        fs::write(&sunbird, b"x").unwrap();
        let canonical_path = root.join("Discord Phoenix (Sunbird).lnk");

        let entries = vec![
            entry(
                "Discord Phoenix (Sunbird)",
                Some(sunbird.to_str().unwrap()),
                canonical_path.to_str().unwrap(),
            ),
            entry(
                "Discord Phoenix",
                Some(existing.to_str().unwrap()),
                root.join("Discord Phoenix.lnk").to_str().unwrap(),
            ),
            entry(
                "Discord Phoenix",
                Some(other.to_str().unwrap()),
                root.join("Discord Phoenix (2).lnk").to_str().unwrap(),
            ),
            entry(
                "Old Discord Phoenix",
                Some(missing.to_str().unwrap()),
                root.join("Old Discord Phoenix.lnk").to_str().unwrap(),
            ),
            entry(
                "Discord",
                Some(existing.to_str().unwrap()),
                root.join("Discord.lnk").to_str().unwrap(),
            ),
        ];

        let classified = classify(&entries, true, Some(&sunbird), Some(&canonical_path));
        assert_eq!(classified[0].status, ShortcutStatus::Ok);
        assert!(classified[0].canonical);
        assert_eq!(classified[1].status, ShortcutStatus::Wrong);
        assert_eq!(classified[2].status, ShortcutStatus::Duplicate);
        assert_eq!(classified[3].status, ShortcutStatus::Stale);
        assert_eq!(classified[4].status, ShortcutStatus::Ok);
        assert!(!classified[4].canonical);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_desktop_exec_and_name() {
        let root = temp_root("desktop-parse");
        let path = root.join("discord.desktop");
        fs::write(
            &path,
            "[Desktop Entry]\nName=Discord Phoenix\nExec=\"/opt/my discord/Discord\" --flag\n",
        )
        .unwrap();
        let (name, target) = read_desktop_entry(&path);
        assert_eq!(name.as_deref(), Some("Discord Phoenix"));
        assert_eq!(target, Some(PathBuf::from("/opt/my discord/Discord")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scans_desktop_files_under_override() {
        let root = temp_root("desktop-scan");
        let paths = Paths::with_override(root.clone(), Layout::Linux);
        fs::create_dir_all(paths.install_root.join("applications")).unwrap();
        fs::write(
            paths
                .install_root
                .join("applications")
                .join("discord.desktop"),
            "[Desktop Entry]\nName=Discord Phoenix\nExec=/opt/Discord/app/Discord\n",
        )
        .unwrap();

        let scan = scan(&paths);
        assert_eq!(scan.entries.len(), 1);
        assert_eq!(scan.entries[0].entry.name, "Discord Phoenix");
        assert_eq!(
            scan.entries[0].entry.target,
            Some(PathBuf::from("/opt/Discord/app/Discord"))
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn desktop_entry_quotes_paths_with_spaces() {
        let entry =
            desktop_entry_named(Path::new("/opt/discord-phoenix/Discord"), "Discord Phoenix");
        assert!(entry.contains("Name=Discord Phoenix"));
        assert!(entry.contains("Exec=/opt/discord-phoenix/Discord"));

        let spaced = desktop_entry_named(Path::new("/opt/my discord/Discord"), "Discord Phoenix");
        assert!(spaced.contains("Exec=\"/opt/my discord/Discord\""));
        assert!(spaced.contains("Name=Discord Phoenix"));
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
        fs::create_dir_all(root.join("Discord")).unwrap();
        fs::write(root.join("Discord").join("Discord"), b"x").unwrap();
        let paths = Paths::with_override(root.clone(), Layout::Linux);
        let written = refresh(&paths).unwrap().expect("desktop file");
        assert!(written.starts_with(&root));
        let content = fs::read_to_string(&written).unwrap();
        assert!(content.contains(&format!("Name={CANONICAL_NAME}")));
        assert!(content.contains("Exec="));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn windows_shortcut_is_written_and_resolved_under_override() {
        let root = temp_root("windows");
        let paths = Paths::with_override(root.clone(), Layout::Windows);
        fs::create_dir_all(paths.app_dir()).unwrap();
        let discord = paths.app_dir().join("Discord.exe");
        fs::write(&discord, b"x").unwrap();
        fs::create_dir_all(paths.sunbird_exe.parent().unwrap()).unwrap();
        fs::write(&paths.sunbird_exe, b"x").unwrap();

        let link = refresh(&paths).unwrap().expect("shortcut");
        assert!(link.starts_with(&root));
        assert!(link.exists(), "shortcut was not created");

        // A legacy "Discord Phoenix" link pointing at the raw Discord.exe.
        let legacy = start_menu_dir(&paths).join("Discord Phoenix.lnk");
        create_windows_shortcut(&discord, &legacy, "Discord Phoenix").unwrap();

        let scan = scan(&paths);
        let legacy_item = scan
            .entries
            .iter()
            .find(|item| item.entry.name.eq_ignore_ascii_case("Discord Phoenix"))
            .expect("legacy shortcut not scanned");
        assert_eq!(
            legacy_item.entry.target.as_deref(),
            Some(discord.as_path()),
            "PowerShell should resolve the .lnk target"
        );
        assert_eq!(legacy_item.status, ShortcutStatus::Wrong);

        let report = fix(&paths, false, &scan);
        assert!(
            report
                .actions
                .iter()
                .any(|action| action.contains("Retargeted")),
            "actions: {:?}",
            report.actions
        );
        let _ = fs::remove_dir_all(&root);
    }
}
