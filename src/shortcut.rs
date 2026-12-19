//! Read-only report of Sunbird and Discord Phoenix shortcuts.
//!
//! Phoenix Helper never creates, retargets or deletes Start Menu/Desktop
//! shortcuts. This module only lists what exists.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::paths::{Layout, Paths, path_is_within};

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
    Stale,
}

impl ShortcutStatus {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Ok => "[OK]",
            Self::Stale => "[STALE]",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReportedShortcut {
    pub entry: ShortcutEntry,
    pub status: ShortcutStatus,
}

#[derive(Clone, Debug, Default)]
pub struct ShortcutReport {
    /// Sunbird's own default shortcut, if one exists.
    pub sunbird: Option<ReportedShortcut>,
    /// Any shortcut that looks like it belongs to Discord Phoenix.
    pub phoenix: Vec<ReportedShortcut>,
    pub errors: Vec<String>,
}

/// [OK] only when the target exists; missing/unknown targets are [STALE].
pub fn status_for(target: Option<&Path>) -> ShortcutStatus {
    match target {
        Some(target) if target.exists() => ShortcutStatus::Ok,
        _ => ShortcutStatus::Stale,
    }
}

// ---------------------------------------------------------------------------
// Scanning (read-only)
// ---------------------------------------------------------------------------

pub fn scan(paths: &Paths) -> ShortcutReport {
    let mut report = ShortcutReport::default();
    if paths.layout == Layout::Macos {
        return report;
    }

    let mut files = Vec::new();
    for dir in shortcut_dirs(paths) {
        collect_files(&dir, 3, &mut files);
    }
    files.sort();
    files.dedup();

    let wanted_ext = match paths.layout {
        Layout::Windows => "lnk",
        _ => "desktop",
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
                report
                    .errors
                    .push(format!("Could not read .lnk targets: {err:#}"));
                HashMap::new()
            }
        }
    };

    let entries: Vec<ShortcutEntry> = files
        .iter()
        .map(|file| read_entry(file, &lnk_targets))
        .collect();

    if let Some(sunbird_path) = paths.sunbird_default_shortcut() {
        let entry = entries
            .iter()
            .find(|entry| same_file(&entry.path, &sunbird_path))
            .cloned()
            .unwrap_or_else(|| ShortcutEntry {
                path: sunbird_path.clone(),
                name: sunbird_path
                    .file_stem()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Sunbird".into()),
                target: None,
            });
        report.sunbird = Some(ReportedShortcut {
            status: status_for(entry.target.as_deref()),
            entry,
        });
    }

    let roots = paths.phoenix_roots();
    for entry in entries {
        let name_matches = entry.name.to_lowercase().contains("phoenix");
        let target_matches = entry
            .target
            .as_deref()
            .is_some_and(|target| roots.iter().any(|root| path_is_within(target, root)));
        if name_matches || target_matches {
            report.phoenix.push(ReportedShortcut {
                status: status_for(entry.target.as_deref()),
                entry,
            });
        }
    }

    report
}

fn shortcut_dirs(paths: &Paths) -> Vec<PathBuf> {
    let mut dirs = match paths.layout {
        Layout::Windows => vec![paths.start_menu_programs_dir()],
        Layout::Linux => vec![paths.applications_dir()],
        Layout::Macos => return Vec::new(),
    };
    dirs.extend(paths.desktop_dirs());
    dirs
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

fn read_entry(file: &Path, lnk_targets: &HashMap<PathBuf, Option<PathBuf>>) -> ShortcutEntry {
    if extension(file).as_deref() == Some("desktop") {
        let (name, target) = read_desktop_entry(file);
        ShortcutEntry {
            path: file.to_path_buf(),
            name: name.unwrap_or_else(|| file_stem(file)),
            target,
        }
    } else {
        ShortcutEntry {
            path: file.to_path_buf(),
            name: file_stem(file),
            target: lnk_targets.get(file).cloned().flatten(),
        }
    }
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
}

fn same_file(a: &Path, b: &Path) -> bool {
    path_is_within(a, b) && path_is_within(b, a)
}

// ---------------------------------------------------------------------------
// .desktop files
// ---------------------------------------------------------------------------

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
// Reading .lnk targets (one PowerShell call, read-only)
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

    #[test]
    fn shortcut_status_is_ok_only_when_target_exists() {
        let root = temp_root("status");
        let exists = root.join("Discord.exe");
        fs::write(&exists, b"x").unwrap();
        assert_eq!(status_for(Some(&exists)), ShortcutStatus::Ok);
        assert_eq!(
            status_for(Some(&root.join("missing.exe"))),
            ShortcutStatus::Stale
        );
        assert_eq!(status_for(None), ShortcutStatus::Stale);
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
    fn scan_reports_sunbird_and_phoenix_without_writing() {
        let root = temp_root("scan");
        let paths = Paths::with_override(root.clone(), Layout::Linux);

        let sunbird_target =
            std::env::temp_dir().join(format!("phoenix-helper-sunbird-{}", std::process::id()));
        fs::write(&sunbird_target, b"x").unwrap();
        let phoenix_target = root.join("app").join("Discord.exe");
        fs::create_dir_all(phoenix_target.parent().unwrap()).unwrap();
        fs::write(&phoenix_target, b"x").unwrap();

        let applications = paths.applications_dir();
        fs::create_dir_all(&applications).unwrap();
        fs::write(
            applications.join("sunbird.desktop"),
            format!(
                "[Desktop Entry]\nName=Sunbird\nExec={}\n",
                sunbird_target.display()
            ),
        )
        .unwrap();
        fs::write(
            applications.join("Discord Phoenix.desktop"),
            format!(
                "[Desktop Entry]\nName=Discord Phoenix\nExec={}\n",
                phoenix_target.display()
            ),
        )
        .unwrap();

        let before: Vec<_> = fs::read_dir(&applications).unwrap().flatten().collect();
        let report = scan(&paths);
        let after: Vec<_> = fs::read_dir(&applications).unwrap().flatten().collect();
        assert_eq!(before.len(), after.len(), "scan must not write shortcuts");

        let sunbird = report.sunbird.expect("Sunbird shortcut missing");
        assert_eq!(sunbird.entry.name, "Sunbird");
        assert_eq!(
            sunbird.entry.target.as_deref(),
            Some(sunbird_target.as_path())
        );
        assert_eq!(sunbird.status, ShortcutStatus::Ok);

        assert_eq!(report.phoenix.len(), 1);
        assert_eq!(report.phoenix[0].entry.name, "Discord Phoenix");
        assert_eq!(report.phoenix[0].status, ShortcutStatus::Ok);

        let _ = fs::remove_file(&sunbird_target);
        let _ = fs::remove_dir_all(&root);
    }
}
