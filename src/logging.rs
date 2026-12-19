//! Persistent log file and OS "open" helpers.
//!
//! Every launch/install/diagnostic line is appended with a timestamp to
//! `%LOCALAPPDATA%\PhoenixHelper\phoenix-helper.log` (rotated at 1 MB).
//! `PHOENIX_HELPER_HOME` redirects it under the override folder.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::paths::{Paths, format_date};

const MAX_LOG_BYTES: u64 = 1024 * 1024;
static WRITE_LOCK: Mutex<()> = Mutex::new(());

pub fn log_path(paths: &Paths) -> PathBuf {
    if paths.override_active {
        return paths.work_dir().join("phoenix-helper.log");
    }
    let base = dirs::data_local_dir().unwrap_or_else(|| paths.home.join(".local").join("share"));
    base.join("PhoenixHelper").join("phoenix-helper.log")
}

/// Appends one line. Logging must never break the app, so errors are ignored.
pub fn log(paths: &Paths, text: &str) {
    let _ = append(paths, text);
}

fn append(paths: &Paths, text: &str) -> Result<()> {
    let _guard = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = log_path(paths);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Could not create the log folder: {}", parent.display()))?;
    }
    rotate(&path)?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("Could not open the log file: {}", path.display()))?;
    writeln!(file, "{} {}", timestamp(), text.trim_end())?;
    Ok(())
}

fn rotate(path: &Path) -> Result<()> {
    let Ok(metadata) = fs::metadata(path) else {
        return Ok(());
    };
    if metadata.len() < MAX_LOG_BYTES {
        return Ok(());
    }
    let old = path.with_extension("log.1");
    let _ = fs::remove_file(&old);
    fs::rename(path, &old).with_context(|| format!("Could not rotate: {}", path.display()))?;
    Ok(())
}

pub fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let time = secs.rem_euclid(86_400);
    format!(
        "{} {:02}:{:02}:{:02}",
        format_date(secs),
        time / 3600,
        (time % 3600) / 60,
        time % 60
    )
}

/// Opens a file or folder with the OS default handler.
pub fn open_path(path: &Path) -> Result<()> {
    if !path.exists() {
        anyhow::bail!("Path does not exist: {}", path.display());
    }
    #[cfg(windows)]
    {
        Command::new("cmd")
            .args(["/C", "start", "", &path.to_string_lossy()])
            .spawn()
            .with_context(|| format!("Could not open: {}", path.display()))?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(path).spawn()?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(path).spawn()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Layout;

    fn temp_root(tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("phoenix-helper-log-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn rotates_at_one_megabyte() {
        let root = temp_root("rotate");
        let paths = Paths::with_override(root.clone(), Layout::Windows);
        let path = log_path(&paths);

        append(&paths, &"x".repeat(MAX_LOG_BYTES as usize + 10)).unwrap();
        append(&paths, "second line").unwrap();

        assert!(path.exists());
        assert!(
            path.with_extension("log.1").exists(),
            "old log should be rotated"
        );
        let current = fs::read_to_string(&path).unwrap();
        assert!(current.contains("second line"));
        assert!((fs::metadata(&path).unwrap().len() as u64) < MAX_LOG_BYTES);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn timestamp_contains_date_and_time() {
        let stamp = timestamp();
        assert_eq!(stamp.len(), "2026-12-19 14:03:22".len());
        assert_eq!(stamp.matches(':').count(), 2);
    }
}
