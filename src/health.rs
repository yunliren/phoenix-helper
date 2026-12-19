//! Install health checks and safe repairs.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::paths::Paths;
use crate::version::{self, is_newer};

#[derive(Clone, Debug, Default)]
pub struct HealthReport {
    pub safe_mode_crashes: Option<u32>,
    pub installed_version: Option<String>,
    pub recommended_version: Option<String>,
    pub version_newer_than_recommended: bool,
    pub sunbird_target: Option<PathBuf>,
    pub sunbird_target_ok: bool,
    pub discord_installs: Vec<crate::version::DiscordInstall>,
    pub plugins_disabled: bool,
    pub plugin_files: usize,
}

pub fn scan(paths: &Paths, recommended: Option<&str>) -> HealthReport {
    let safe_mode_crashes = fs::read_to_string(paths.unclean_starts_path())
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok());

    let version = version::detect(paths);
    let version_newer_than_recommended = match (version.version.as_deref(), recommended) {
        (Some(installed), Some(recommended)) => is_newer(installed, recommended),
        _ => false,
    };

    let sunbird_target = paths
        .sunbird_discord_txt()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| crate::sunbird::parse_discord_txt(&text));
    let sunbird_target_ok = sunbird_target.as_ref().is_none_or(|target| {
        paths
            .phoenix_roots()
            .iter()
            .any(|root| crate::paths::path_is_within(target, root))
    });
    let discord_installs = crate::version::discord_installs(paths, sunbird_target.as_deref());

    let (plugins_disabled, plugin_files) = plugins_state(paths);

    HealthReport {
        safe_mode_crashes,
        installed_version: version.version,
        recommended_version: recommended.map(str::to_owned),
        version_newer_than_recommended,
        sunbird_target,
        sunbird_target_ok,
        discord_installs,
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
        fs::create_dir_all(canonical.join("app")).unwrap();
        fs::write(canonical.join("app").join("Discord.exe"), b"x").unwrap();
        fs::create_dir_all(other.join("app")).unwrap();
        fs::write(other.join("app").join("Discord.exe"), b"x").unwrap();
        let paths = Paths::with_override(canonical, Layout::Windows);
        let report = scan(&paths, None);
        assert_eq!(report.discord_installs.len(), 2);
    }
}
