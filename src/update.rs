//! Phoenix update checking: installed version vs. Discord's newest manifest,
//! with Sunbird's recommended version for the compatibility hint.

use crate::install::{self, VersionCatalog};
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
        assert!(info.latest.is_some(), "no latest version");
    }
}
