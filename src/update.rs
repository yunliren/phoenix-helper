//! Phoenix update checking: installed version vs. Discord's newest manifest,
//! with Sunbird's recommended version for the compatibility hint.

use anyhow::{Context, Result, bail};

use crate::install::{self, BuildInfo, BuildSource, VersionCatalog, VersionChoice};
use crate::paths::Paths;
use crate::version::{self, is_newer};

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub installed: Option<String>,
    pub installed_source: String,
    pub latest: Option<String>,
    pub recommended: Option<String>,
    /// Fresh catalog from the same fetch, so the version picker stays current.
    pub catalog: VersionCatalog,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PhoenixUpdate {
    Unknown,
    UpToDate { latest: String },
    Available { latest: String, installed: String },
}

/// Pure decision logic for the update card.
pub fn phoenix_update(installed: Option<&str>, latest: Option<&str>) -> PhoenixUpdate {
    match (installed, latest) {
        (Some(installed), Some(latest)) if is_newer(latest, installed) => {
            PhoenixUpdate::Available {
                latest: latest.to_string(),
                installed: installed.to_string(),
            }
        }
        (Some(_), Some(latest)) => PhoenixUpdate::UpToDate {
            latest: latest.to_string(),
        },
        _ => PhoenixUpdate::Unknown,
    }
}

/// Should the card warn that Sunbird may not support the newest build?
pub fn needs_sunbird_warning(latest: Option<&str>, recommended: Option<&str>) -> bool {
    matches!((latest, recommended), (Some(latest), Some(recommended)) if is_newer(latest, recommended))
}

/// Turns a picker choice into a concrete build. The download URL is derived
/// from the version; the SHA-256 is only known for catalog entries.
pub fn resolve_build(
    choice: &VersionChoice,
    custom: &str,
    catalog: &VersionCatalog,
) -> Result<BuildInfo> {
    let version = choice.selected_version(catalog, custom).context(
        "No version selected. Check your internet connection or enter a version manually.",
    )?;
    if !install::is_valid_version(&version) {
        bail!("Invalid version: {version}");
    }
    let known = catalog.lookup(&version);
    Ok(BuildInfo {
        version,
        sha256: known.and_then(|build| build.sha256.clone()),
        size: known.and_then(|build| build.size),
        source: known
            .map(|build| build.source)
            .unwrap_or(BuildSource::Custom),
    })
}

pub fn check(paths: &Paths) -> anyhow::Result<UpdateInfo> {
    let catalog = install::fetch_catalog()?;
    let installed = version::detect(paths);
    Ok(UpdateInfo {
        installed: installed.version,
        installed_source: installed.source.label().to_string(),
        latest: catalog.latest.as_ref().map(|build| build.version.clone()),
        recommended: catalog
            .recommended
            .as_ref()
            .map(|build| build.version.clone()),
        catalog,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_state_decisions() {
        assert_eq!(
            phoenix_update(Some("2.0.101321"), Some("2.0.101652")),
            PhoenixUpdate::Available {
                latest: "2.0.101652".into(),
                installed: "2.0.101321".into(),
            }
        );
        assert_eq!(
            phoenix_update(Some("2.0.101652"), Some("2.0.101652")),
            PhoenixUpdate::UpToDate {
                latest: "2.0.101652".into()
            }
        );
        assert_eq!(
            phoenix_update(Some("2.0.101700"), Some("2.0.101652")),
            PhoenixUpdate::UpToDate {
                latest: "2.0.101652".into()
            }
        );
        assert_eq!(
            phoenix_update(None, Some("2.0.101652")),
            PhoenixUpdate::Unknown
        );
        assert_eq!(
            phoenix_update(Some("2.0.101652"), None),
            PhoenixUpdate::Unknown
        );
    }

    #[test]
    fn sunbird_warning_only_when_newest_is_ahead() {
        assert!(needs_sunbird_warning(
            Some("2.0.101652"),
            Some("2.0.101321")
        ));
        assert!(!needs_sunbird_warning(
            Some("2.0.101321"),
            Some("2.0.101321")
        ));
        assert!(!needs_sunbird_warning(
            Some("2.0.101000"),
            Some("2.0.101321")
        ));
        assert!(!needs_sunbird_warning(Some("2.0.101652"), None));
    }

    #[test]
    fn resolves_default_choice_to_newest() {
        let catalog = VersionCatalog {
            latest: Some(BuildInfo {
                version: "2.0.101652".into(),
                sha256: Some("abc".into()),
                size: Some(1),
                source: BuildSource::Latest,
            }),
            recommended: Some(BuildInfo {
                version: "2.0.101321".into(),
                sha256: Some("def".into()),
                size: Some(2),
                source: BuildSource::SunbirdRecommended,
            }),
            ..Default::default()
        };

        let build = resolve_build(&VersionChoice::default(), "", &catalog).unwrap();
        assert_eq!(build.version, "2.0.101652");
        assert_eq!(build.sha256.as_deref(), Some("abc"));

        let build = resolve_build(&VersionChoice::Custom, "2.0.100000", &catalog).unwrap();
        assert_eq!(build.version, "2.0.100000");
        assert_eq!(build.sha256, None);
        assert_eq!(build.source, BuildSource::Custom);

        assert!(resolve_build(&VersionChoice::Custom, "bad/../x", &catalog).is_err());
    }

    /// Manual only: reads the real install and the network (never modifies anything).
    /// `cargo test checks_real_environment -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the real install and needs internet"]
    fn checks_real_environment() {
        let paths = Paths::detect();
        let info = check(&paths).expect("update check failed");
        eprintln!(
            "installed={:?} source={} latest={:?} recommended={:?}",
            info.installed, info.installed_source, info.latest, info.recommended
        );
        let sunbird = crate::sunbird::detect(&paths);
        eprintln!("sunbird target: {:?}", sunbird.target);
        for install in crate::version::discord_installs(&paths, sunbird.target.as_deref()) {
            eprintln!("install: {install:?}");
        }
        for process in crate::install::discord_processes(&paths) {
            eprintln!("process: {process:?}");
        }
        let shortcuts = crate::shortcut::scan(&paths);
        if let Some(item) = &shortcuts.sunbird {
            eprintln!(
                "sunbird shortcut {:?}: {} -> {:?}",
                item.status, item.entry.name, item.entry.target
            );
        } else {
            eprintln!("sunbird shortcut: not found");
        }
        for item in &shortcuts.phoenix {
            eprintln!(
                "phoenix shortcut {:?}: {} -> {:?}",
                item.status, item.entry.name, item.entry.target
            );
        }
        for error in &shortcuts.errors {
            eprintln!("shortcut error: {error}");
        }
        assert!(info.latest.is_some(), "no latest version");
    }
}
