//! Install health checks and safe repairs.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::paths::Paths;

#[derive(Clone, Debug, Default)]
pub struct HealthReport {
    pub safe_mode_crashes: Option<u32>,
    pub installed_version: Option<String>,
    pub recommended_version: Option<String>,
    pub version_newer_than_recommended: bool,
    pub multiple_installs: Vec<PathBuf>,
    pub plugins_disabled: bool,
    pub plugin_files: usize,
}

pub fn scan(paths: &Paths, recommended: Option<&str>) -> HealthReport {
    let safe_mode_crashes = fs::read_to_string(paths.unclean_starts_path())
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok());

    let version = paths.installed_version();
    let version_newer_than_recommended = match (version.version.as_deref(), recommended) {
        (Some(installed), Some(recommended)) => is_newer(installed, recommended),
        _ => false,
    };

    let installs = paths.all_discord_installs();
    let multiple_installs = if installs.len() > 1 {
        installs
    } else {
        Vec::new()
    };

    let (plugins_disabled, plugin_files) = plugins_state(paths);

    HealthReport {
        safe_mode_crashes,
        installed_version: version.version,
        recommended_version: recommended.map(str::to_owned),
        version_newer_than_recommended,
        multiple_installs,
        plugins_disabled,
        plugin_files,
    }
}

/// Reports when `plugins.json` has an empty `enabled` list but plugin files exist.
fn plugins_state(paths: &Paths) -> (bool, usize) {
    let plugin_files = fs::read_dir(paths.plugins_dir())
        .map(|rd| rd.flatten().filter(|e| e.path().is_file()).count())
        .unwrap_or(0);

    let enabled_empty = fs::read_to_string(paths.plugins_json_path())
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|json| json.get("enabled").cloned())
        .and_then(|enabled| enabled.as_array().map(|list| list.is_empty()))
        .unwrap_or(false);

    (enabled_empty && plugin_files > 0, plugin_files)
}

pub fn reset_safe_mode(paths: &Paths) -> Result<()> {
    let path = paths.unclean_starts_path();
    fs::write(&path, b"0")
        .with_context(|| format!("Could not reset the safe-mode counter: {}", path.display()))?;
    Ok(())
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Layout;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "phoenix-helper-health-{tag}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn version_comparison() {
        assert!(is_newer("2.0.101652", "2.0.101321"));
        assert!(!is_newer("2.0.101321", "2.0.101652"));
        assert!(!is_newer("2.0.101321", "2.0.101321"));
        assert!(is_newer("2.1", "2.0.999"));
        assert!(!is_newer("2.0", "2.0.0.1"));
    }

    #[test]
    fn safe_mode_and_plugins_checks() {
        let tmp = TempDir::new("scan");
        let paths = Paths::with_override(tmp.path().to_path_buf(), Layout::Windows);
        fs::create_dir_all(paths.sunbird_data_dir.clone()).unwrap();
        fs::write(paths.unclean_starts_path(), b"3").unwrap();
        fs::create_dir_all(paths.plugins_dir()).unwrap();
        fs::write(paths.plugins_dir().join("a.wasm"), b"x").unwrap();
        fs::write(
            paths.plugins_json_path(),
            br#"{"enabled":[],"disabled":[]}"#,
        )
        .unwrap();

        let report = scan(&paths, Some("2.0.1"));
        assert_eq!(report.safe_mode_crashes, Some(3));
        assert!(report.plugins_disabled);
        assert_eq!(report.plugin_files, 1);

        reset_safe_mode(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(paths.unclean_starts_path())
                .unwrap()
                .trim(),
            "0"
        );
    }

    #[test]
    fn multiple_installs_are_detected() {
        let tmp = TempDir::new("multi");
        let parent = tmp.path().join("Local");
        let canonical = parent.join("DiscordPhoenix");
        let other = parent.join("DiscordPhoenix-old");
        fs::create_dir_all(&canonical).unwrap();
        fs::create_dir_all(&other).unwrap();
        let paths = Paths::with_override(canonical, Layout::Windows);
        let report = scan(&paths, None);
        assert_eq!(report.multiple_installs.len(), 2);
    }
}
