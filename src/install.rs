//! Downloading, verification, archive extraction and installation.

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::paths::{Layout, Paths, path_is_within};

const DISCORD_MANIFEST: &str = "https://updates.discord.com/distributions/phoenix/manifests/latest";
const SUNBIRD_DISCORD_JSON: &str = "https://assets.sunbird.tools/discord.json";

const MAX_BACKUPS: usize = 2;

// ---------------------------------------------------------------------------
// Common types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Progress {
    pub fraction: f32,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildSource {
    Latest,
    SunbirdRecommended,
    SunbirdPrevious,
    ManifestDelta,
    Custom,
}

impl BuildSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Latest => "latest stable",
            Self::SunbirdRecommended => "Sunbird recommendation (tested)",
            Self::SunbirdPrevious => "Sunbird previous pin",
            Self::ManifestDelta => "manifest delta",
            Self::Custom => "custom version",
        }
    }
}

#[derive(Clone, Debug)]
pub struct BuildInfo {
    pub version: String,
    /// Known only for versions published in a manifest/pin.
    pub sha256: Option<String>,
    pub size: Option<u64>,
    pub source: BuildSource,
}

#[derive(Clone, Debug, Default)]
pub struct VersionCatalog {
    pub latest: Option<BuildInfo>,
    pub recommended: Option<BuildInfo>,
    /// Other selectable versions (Sunbird's previous pin, manifest deltas...).
    pub others: Vec<BuildInfo>,
    /// Partial fetch errors (one source failed but the catalog is usable).
    pub notices: Vec<String>,
}

impl VersionCatalog {
    pub fn lookup(&self, version: &str) -> Option<&BuildInfo> {
        self.latest
            .iter()
            .chain(self.recommended.iter())
            .chain(self.others.iter())
            .find(|build| build.version == version)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VersionChoice {
    #[default]
    Newest,
    Recommended,
    Known(String),
    Custom,
}

impl VersionChoice {
    /// The concrete version string for this choice, or `None` if it cannot be
    /// resolved yet (catalog still loading) or the custom text is invalid.
    pub fn selected_version(&self, catalog: &VersionCatalog, custom: &str) -> Option<String> {
        match self {
            Self::Newest => catalog.latest.as_ref().map(|b| b.version.clone()),
            Self::Recommended => catalog.recommended.as_ref().map(|b| b.version.clone()),
            Self::Known(version) => Some(version.clone()),
            Self::Custom => {
                let version = custom.trim();
                is_valid_version(version).then(|| version.to_string())
            }
        }
    }
}

#[derive(Debug)]
pub struct InstallReport {
    pub version: String,
    pub target: PathBuf,
    pub backup: Option<PathBuf>,
    pub warnings: Vec<String>,
    /// True when a known SHA-256 was checked.
    pub verified: bool,
}

/// Stable-channel full-distro URL for a version.
pub fn distro_url_for(platform: &str, arch: &str, version: &str) -> String {
    format!(
        "https://stable.dl2.discordapp.net/distro/phoenix/stable/{platform}/{arch}/{version}/full.distro"
    )
}

pub fn distro_url(layout: Layout, version: &str) -> String {
    distro_url_for(layout.manifest_platform(), Layout::manifest_arch(), version)
}

/// A version may only contain digits and dots, so it is safe inside a URL.
pub fn is_valid_version(version: &str) -> bool {
    let version = version.trim();
    !version.is_empty()
        && version.len() <= 40
        && version.chars().all(|c| c.is_ascii_digit() || c == '.')
        && version.chars().any(|c| c.is_ascii_digit())
        && !version.starts_with('.')
        && !version.ends_with('.')
}

// ---------------------------------------------------------------------------
// Manifestler
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SunbirdDiscordJson {
    distros: std::collections::HashMap<String, SunbirdDistro>,
}

#[derive(Deserialize)]
struct SunbirdDistro {
    version: String,
    sha256: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    previous: Option<Box<SunbirdDistro>>,
}

#[derive(Deserialize)]
struct DiscordManifest {
    full: DiscordFull,
    #[serde(default)]
    deltas: Vec<DiscordDelta>,
}

#[derive(Deserialize)]
struct DiscordFull {
    host_version: Vec<u64>,
    package_sha256: String,
    #[serde(default)]
    package_size: u64,
}

#[derive(Deserialize)]
struct DiscordDelta {
    host_version: Vec<u64>,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("PhoenixHelper/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(40)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .build()
        .into()
}

fn http_error(err: ureq::Error) -> anyhow::Error {
    match err {
        ureq::Error::StatusCode(403) => anyhow!(
            "Access denied (HTTP 403). Discord may no longer host this version. Choose another version."
        ),
        ureq::Error::StatusCode(404) => anyhow!(
            "Not found (HTTP 404). Discord may no longer host this version. Choose another version."
        ),
        ureq::Error::StatusCode(code) => {
            anyhow!("The server returned an error (HTTP {code}). Try again later.")
        }
        other => anyhow!("Could not connect to the internet: {other}"),
    }
}

pub(crate) fn get_json<T: serde::de::DeserializeOwned>(url: &str) -> Result<T> {
    let resp = agent().get(url).call().map_err(http_error)?;
    let mut body = resp.into_body();
    serde_json::from_reader(body.as_reader()).context("Could not read the server response")
}

/// Fetches the latest manifest, Sunbird's pins and the manifest delta
/// versions. Partial failures end up in `VersionCatalog::notices`.
pub fn fetch_catalog() -> Result<VersionCatalog> {
    let sunbird = fetch_sunbird_pins();
    let manifest = fetch_manifest_info();

    let mut catalog = VersionCatalog::default();
    let mut errors = Vec::new();
    let mut others: Vec<BuildInfo> = Vec::new();

    match sunbird {
        Ok((recommended, previous)) => {
            catalog.recommended = recommended;
            if let Some(previous) = previous {
                others.push(previous);
            }
        }
        Err(err) => errors.push(format!("{err:#}")),
    }

    match manifest {
        Ok((latest, delta_versions)) => {
            catalog.latest = Some(latest);
            for version in delta_versions {
                others.push(BuildInfo {
                    version,
                    sha256: None,
                    size: None,
                    source: BuildSource::ManifestDelta,
                });
            }
        }
        Err(err) => errors.push(format!("{err:#}")),
    }

    let mut seen = std::collections::HashSet::new();
    for build in others {
        if catalog.lookup(&build.version).is_none() && seen.insert(build.version.clone()) {
            catalog.others.push(build);
        }
    }

    if catalog.latest.is_none() && catalog.recommended.is_none() {
        bail!("Could not get version info. {}", errors.join(" | "));
    }
    catalog.notices = errors;
    Ok(catalog)
}

fn fetch_sunbird_pins() -> Result<(Option<BuildInfo>, Option<BuildInfo>)> {
    let json: SunbirdDiscordJson = get_json(SUNBIRD_DISCORD_JSON)
        .context("Could not fetch the Sunbird recommendation (assets.sunbird.tools)")?;
    let key = Layout::current().platform_key();
    let Some(distro) = json.distros.get(key) else {
        return Ok((None, None));
    };
    let recommended = Some(BuildInfo {
        version: distro.version.clone(),
        sha256: Some(distro.sha256.clone()),
        size: (distro.size > 0).then_some(distro.size),
        source: BuildSource::SunbirdRecommended,
    });
    let previous = distro.previous.as_ref().map(|previous| BuildInfo {
        version: previous.version.clone(),
        // The pin's URL points at the development channel, while we always
        // download from the stable channel, so its SHA-256 would not match.
        sha256: None,
        size: None,
        source: BuildSource::SunbirdPrevious,
    });
    Ok((recommended, previous))
}

fn fetch_manifest_info() -> Result<(BuildInfo, Vec<String>)> {
    let layout = Layout::current();
    let url = format!(
        "{DISCORD_MANIFEST}?platform={}&arch={}&channel=stable",
        layout.manifest_platform(),
        Layout::manifest_arch()
    );
    let manifest: DiscordManifest =
        get_json(&url).context("Could not get Discord version info (updates.discord.com)")?;
    let version = version_string(&manifest.full.host_version)
        .context("Discord's server did not return valid version info.")?;
    let latest = BuildInfo {
        version,
        sha256: Some(manifest.full.package_sha256),
        size: (manifest.full.package_size > 0).then_some(manifest.full.package_size),
        source: BuildSource::Latest,
    };
    let delta_versions = manifest
        .deltas
        .iter()
        .filter_map(|delta| version_string(&delta.host_version))
        .collect();
    Ok((latest, delta_versions))
}

fn version_string(parts: &[u64]) -> Option<String> {
    (!parts.is_empty()).then(|| {
        parts
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(".")
    })
}

// ---------------------------------------------------------------------------
// Download
// ---------------------------------------------------------------------------

fn http_get(url: &str) -> Result<ureq::Body> {
    let resp = agent().get(url).call().map_err(http_error)?;
    Ok(resp.into_body())
}

/// Simple file download (for the Sunbird installer/script).
pub fn download_url(
    url: &str,
    dest: &Path,
    label: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<u64> {
    let (size, _) = download_file(url, dest, label, 1.0, 0, progress)?;
    Ok(size)
}

/// Downloads and optionally verifies SHA-256. Returns: (size, sha256).
fn download_file(
    url: &str,
    dest: &Path,
    label: &str,
    fraction_end: f32,
    known_size: u64,
    progress: &mut dyn FnMut(Progress),
) -> Result<(u64, String)> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).context("Could not create the download folder")?;
    }
    let mut body = http_get(url)?;
    let total = body.content_length().unwrap_or(known_size);
    let mut reader = body.as_reader();
    let file = File::create(dest)
        .with_context(|| format!("Could not create the download file: {}", dest.display()))?;
    let mut out = BufWriter::new(file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done: u64 = 0;
    let mut last_report = Instant::now() - Duration::from_secs(1);

    progress(Progress {
        fraction: 0.0,
        text: format!("{label}… 0 B / {}", human_bytes(total)),
    });

    loop {
        let n = reader
            .read(&mut buf)
            .context("Connection lost during download")?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])
            .context("Could not write the downloaded file (disk may be full)")?;
        hasher.update(&buf[..n]);
        done += n as u64;

        if last_report.elapsed() >= Duration::from_millis(120) {
            let ratio = if total > 0 {
                (done as f64 / total as f64).min(1.0) as f32
            } else {
                0.0
            };
            let text = if total > 0 {
                format!("{label}… {} / {}", human_bytes(done), human_bytes(total))
            } else {
                format!("{label}… {}", human_bytes(done))
            };
            progress(Progress {
                fraction: fraction_end * ratio,
                text,
            });
            last_report = Instant::now();
        }
    }
    out.flush()
        .context("Could not write the downloaded file to disk")?;

    if total > 0 && done != total {
        bail!(
            "Download did not finish ({} / {} bytes). Did your connection drop?",
            done,
            total
        );
    }
    if done == 0 {
        bail!("The server returned an empty response.");
    }

    let digest = hex::encode(hasher.finalize());
    Ok((done, digest))
}

// ---------------------------------------------------------------------------
// Archive extraction
// ---------------------------------------------------------------------------

/// Strips the leading component from `files/...` paths in the tar archive.
/// Returns `None` for dangerous components such as `..` or an absolute root.
pub fn strip_files_prefix(path: &Path) -> Option<PathBuf> {
    let mut found_files = false;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) if !found_files => {
                if part == std::ffi::OsStr::new("files") {
                    found_files = true;
                } else {
                    return None;
                }
            }
            Component::Normal(part) => out.push(part),
            _ => return None,
        }
    }
    (found_files && !out.as_os_str().is_empty()).then_some(out)
}

fn unpack_archive(
    distro: &Path,
    staging: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<Vec<String>> {
    let file = File::open(distro).context("Could not open the downloaded archive")?;
    let decompressor = brotli::Decompressor::new(BufReader::new(file), 64 * 1024);
    let mut archive = tar::Archive::new(decompressor);
    let mut warnings = Vec::new();
    let mut unpacked: u64 = 0;

    let entries = archive.entries().context("Could not read the archive")?;
    for entry in entries {
        let mut entry = entry.context("Could not read a file in the archive")?;
        let path = entry
            .path()
            .context("Could not read a file name in the archive")?
            .into_owned();
        let Some(rel) = strip_files_prefix(&path) else {
            continue;
        };
        let dest = staging.join(&rel);
        if !dest.starts_with(staging) {
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).context("Could not create the archive folder")?;
        }

        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir() || kind.is_symlink() || kind.is_hard_link()) {
            continue;
        }

        match entry.unpack(&dest) {
            Ok(_) => unpacked += 1,
            Err(err) if cfg!(windows) && kind.is_symlink() => {
                warnings.push(format!("Skipped symbolic link: {}", rel.display()));
                let _ = err;
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "Could not extract a file from the archive: {}",
                        rel.display()
                    )
                });
            }
        }

        if unpacked.is_multiple_of(250) {
            progress(Progress {
                fraction: (0.80 + (unpacked as f32 * 0.0002).min(0.13)),
                text: format!("Extracting archive… {unpacked} files"),
            });
        }
    }

    if unpacked == 0 {
        bail!("No installable files were found in the archive.");
    }
    Ok(warnings)
}

// ---------------------------------------------------------------------------
// Installation
// ---------------------------------------------------------------------------

/// Full flow: download → verify → extract → back up → install.
pub fn install_build(
    paths: &Paths,
    build: &BuildInfo,
    progress: &mut dyn FnMut(Progress),
) -> Result<InstallReport> {
    let work = paths.work_dir();
    fs::create_dir_all(&work).context("Could not create the working folder")?;

    let distro = work.join(format!("full-{}.distro", sanitize_version(&build.version)));
    let url = distro_url(paths.layout, &build.version);
    let (size, digest) = download_file(
        &url,
        &distro,
        "Downloading",
        0.75,
        build.size.unwrap_or(0),
        progress,
    )?;

    let verified = build.sha256.is_some();
    progress(Progress {
        fraction: 0.77,
        text: if verified {
            "Verifying file…".into()
        } else {
            "SHA-256 unknown for this version - skipping verification.".into()
        },
    });
    if let Some(expected) = &build.sha256
        && !digest.eq_ignore_ascii_case(expected)
    {
        let _ = fs::remove_file(&distro);
        bail!("The downloaded file is corrupt (SHA-256 mismatch). Please try again.");
    }
    let size_warning = build
        .size
        .filter(|expected| *expected > 0 && size != *expected)
        .map(|expected| {
            format!("Downloaded file size differs from expected: {size} / {expected} bytes")
        });

    let staging = work.join("staging");
    if staging.exists() {
        fs::remove_dir_all(&staging).context("Could not delete the old temporary folder")?;
    }
    fs::create_dir_all(&staging).context("Could not create the temporary folder")?;

    progress(Progress {
        fraction: 0.80,
        text: "Extracting archive…".into(),
    });
    let unpack_warnings = unpack_archive(&distro, &staging, progress)?;

    let mut report = install_staged(paths, &staging, &build.version, progress)?;
    report.verified = verified;
    report.warnings.extend(unpack_warnings);
    if let Some(warning) = size_warning {
        report.warnings.push(warning);
    }

    let _ = fs::remove_file(&distro);
    let _ = fs::remove_dir_all(&staging);
    Ok(report)
}

/// Moves the prepared folder into the target; backs up the current install first.
pub fn install_staged(
    paths: &Paths,
    staging: &Path,
    version: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<InstallReport> {
    progress(Progress {
        fraction: 0.95,
        text: "Installing…".into(),
    });

    let backup = backup_existing(paths)?;
    let target = paths.app_dir();

    match move_staged_into(staging, &target) {
        Ok(_moved) => {
            if let Err(err) = write_markers(paths, version) {
                let _ = restore_backup(paths, backup.as_deref());
                return Err(err);
            }
            let mut warnings = Vec::new();
            if let Err(err) = crate::version::write_install_record(paths, version, "stable") {
                warnings.push(format!("Could not write the install record: {err:#}"));
            }
            progress(Progress {
                fraction: 1.0,
                text: "Installation complete.".into(),
            });
            Ok(InstallReport {
                version: version.to_string(),
                target,
                backup,
                warnings,
                verified: false,
            })
        }
        Err(err) => {
            let _ = restore_backup(paths, backup.as_deref());
            Err(err).with_context(|| {
                "Could not move files into the install folder. The old version was restored."
                    .to_string()
            })
        }
    }
}

fn move_staged_into(staging: &Path, target: &Path) -> Result<usize> {
    fs::create_dir_all(target).context("Could not create the install folder")?;
    let mut moved = 0usize;
    for entry in fs::read_dir(staging).context("Could not read the temporary install folder")? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".phoenix-helper"
            || name == ".phoenix-helper-backups"
            || name == ".install-discord"
            || name == ".phoenix-helper-version"
            || name == ".phoenix-helper-install.json"
        {
            continue;
        }
        let from = entry.path();
        let to = target.join(&name);
        remove_existing(&to)?;
        move_path(&from, &to)
            .with_context(|| format!("Could not move file: {}", from.display()))?;
        moved += 1;
    }
    if moved == 0 {
        bail!("No installable files were found in the archive.");
    }
    Ok(moved)
}

fn remove_existing(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    if path.is_dir() {
        fs::remove_dir_all(path)
            .with_context(|| format!("Could not delete the old folder: {}", path.display()))?;
    } else {
        fs::remove_file(path)
            .with_context(|| format!("Could not delete the old file: {}", path.display()))?;
    }
    Ok(())
}

fn backup_existing(paths: &Paths) -> Result<Option<PathBuf>> {
    // Name the backup after the old version (spec: app-<oldver>-backup).
    let old_version = crate::version::detect(paths).version;
    let ver = sanitize_version(old_version.as_deref().unwrap_or("unknown"));
    match paths.layout {
        Layout::Windows => {
            let app = paths.app_dir();
            if !app.exists() {
                return Ok(None);
            }
            let dest = unique_dir(&paths.install_root, &format!("app-{ver}-backup"));
            fs::rename(&app, &dest)
                .with_context(|| format!("Could not back up the old version: {}", app.display()))?;
            rotate_backups(paths, MAX_BACKUPS)?;
            Ok(Some(dest))
        }
        Layout::Linux => {
            let root = paths.install_root.clone();
            let entries: Vec<PathBuf> = fs::read_dir(&root)
                .context("Could not read the install folder")?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    !matches!(
                        name.as_str(),
                        ".phoenix-helper"
                            | ".phoenix-helper-backups"
                            | ".install-discord"
                            | ".phoenix-helper-version"
                            | ".phoenix-helper-install.json"
                    )
                })
                .collect();
            if entries.is_empty() {
                return Ok(None);
            }
            let backups = paths.backup_root();
            fs::create_dir_all(&backups)?;
            let dest = unique_dir(&backups, &format!("app-{ver}-{}", timestamp()));
            fs::create_dir_all(&dest)?;
            for entry in entries {
                if let Some(name) = entry.file_name() {
                    move_path(&entry, &dest.join(name))?;
                }
            }
            rotate_backups(paths, MAX_BACKUPS)?;
            Ok(Some(dest))
        }
        Layout::Macos => {
            let apps = paths.discord_app_bundles();
            if apps.is_empty() {
                return Ok(None);
            }
            let backups = paths.backup_root();
            fs::create_dir_all(&backups)?;
            let dest = unique_dir(&backups, &format!("app-{ver}-{}", timestamp()));
            fs::create_dir_all(&dest)?;
            for app in apps {
                if let Some(name) = app.file_name() {
                    move_path(&app, &dest.join(name))?;
                }
            }
            rotate_backups(paths, MAX_BACKUPS)?;
            Ok(Some(dest))
        }
    }
}

fn restore_backup(paths: &Paths, backup: Option<&Path>) -> Result<()> {
    let Some(backup) = backup else {
        return Ok(());
    };
    if !backup.exists() {
        return Ok(());
    }
    if paths.layout == Layout::Windows {
        let app = paths.app_dir();
        if app.exists() {
            fs::remove_dir_all(&app)?;
        }
        fs::rename(backup, app)?;
        return Ok(());
    }
    for entry in fs::read_dir(backup)? {
        let entry = entry?;
        let to = paths.app_dir().join(entry.file_name());
        remove_existing(&to)?;
        move_path(&entry.path(), &to)?;
    }
    let _ = fs::remove_dir(backup);
    Ok(())
}

fn write_markers(paths: &Paths, version: &str) -> Result<()> {
    if let Some(parent) = paths.version_marker_path().parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(paths.version_marker_path(), format!("{version}\n"))
        .context("Could not write the version record")?;

    if paths.layout != Layout::Windows {
        let content = if paths.layout == Layout::Macos {
            let bundle = paths
                .discord_app_bundles()
                .first()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            format!("{version}\n{bundle}\n")
        } else {
            format!("{version}\n")
        };
        fs::write(paths.marker_path(), content)
            .context("Could not write the Sunbird marker file (.install-discord)")?;
    }
    Ok(())
}

fn rotate_backups(paths: &Paths, keep: usize) -> Result<()> {
    let mut entries: Vec<(SystemTime, PathBuf)> = paths
        .backup_entries()
        .into_iter()
        .filter_map(|p| {
            let time = fs::metadata(&p).ok()?.modified().ok()?;
            Some((time, p))
        })
        .collect();
    entries.sort_by_key(|(time, _)| *time);
    while entries.len() > keep {
        let (_, oldest) = entries.remove(0);
        if oldest.is_dir() {
            fs::remove_dir_all(&oldest).with_context(|| {
                format!("Could not delete the old backup: {}", oldest.display())
            })?;
        } else {
            fs::remove_file(&oldest).with_context(|| {
                format!("Could not delete the old backup: {}", oldest.display())
            })?;
        }
    }
    Ok(())
}

fn unique_dir(parent: &Path, name: &str) -> PathBuf {
    let mut candidate = parent.join(name);
    let mut counter = 2;
    while candidate.exists() {
        candidate = parent.join(format!("{name}-{counter}"));
        counter += 1;
    }
    candidate
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn sanitize_version(version: &str) -> String {
    let cleaned: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "unknown".into()
    } else {
        cleaned
    }
}

fn move_path(from: &Path, to: &Path) -> Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    // Different disk/partition possible: copy, then remove the source.
    if from.is_dir() {
        copy_dir_all(from, to)?;
        fs::remove_dir_all(from)?;
    } else {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(from, to)?;
        fs::remove_file(from)?;
    }
    Ok(())
}

fn copy_dir_all(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir_all(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), &dest)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Running Discord process
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscordProcess {
    pub pid: u32,
    pub name: String,
    pub exe: PathBuf,
    pub is_phoenix: bool,
}

/// All processes that look like Discord, with their executable paths.
pub fn discord_processes(paths: &Paths) -> Vec<DiscordProcess> {
    let roots = paths.phoenix_roots();
    let mut found = Vec::new();
    for (pid, name, exe) in all_processes() {
        if !looks_like_discord(&name, &exe) {
            continue;
        }
        let is_phoenix = roots.iter().any(|root| path_is_within(&exe, root));
        found.push(DiscordProcess {
            pid,
            name,
            exe,
            is_phoenix,
        });
    }
    found.sort_by_key(|process| process.pid);
    found
}

fn looks_like_discord(name: &str, exe: &Path) -> bool {
    name.to_lowercase().contains("discord")
        || exe
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase().contains("discord"))
            .unwrap_or(false)
}

/// PIDs of processes that belong to this Phoenix install.
///
/// Matching is by executable path, so a regular Discord or Discord PTB install
/// (`%LOCALAPPDATA%\Discord\...`) never blocks Phoenix installs.
pub fn phoenix_pids(paths: &Paths) -> Vec<u32> {
    let roots = paths.phoenix_roots();
    if roots.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<u32> = all_processes()
        .into_iter()
        .filter(|(_, _, exe)| roots.iter().any(|root| path_is_within(exe, root)))
        .map(|(pid, _, _)| pid)
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

fn all_processes() -> Vec<(u32, String, PathBuf)> {
    let Ok(mut system) = System::new() else {
        return Vec::new();
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    system
        .processes()
        .iter()
        .filter_map(|(pid, process)| {
            let exe = process.exe()?;
            if exe.as_os_str().is_empty() {
                return None;
            }
            Some((
                pid.as_u32(),
                process.name().to_string_lossy().to_string(),
                exe.to_path_buf(),
            ))
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchOutcome {
    Phoenix(Vec<DiscordProcess>),
    Other(Vec<DiscordProcess>),
    Nothing,
}

/// Phoenix wins if both kinds appeared; otherwise report the other install.
pub fn classify_launch(mut processes: Vec<DiscordProcess>) -> LaunchOutcome {
    processes.sort_by_key(process_rank);
    let phoenix: Vec<DiscordProcess> = processes
        .iter()
        .filter(|process| process.is_phoenix)
        .cloned()
        .collect();
    if !phoenix.is_empty() {
        return LaunchOutcome::Phoenix(phoenix);
    }
    if !processes.is_empty() {
        return LaunchOutcome::Other(processes);
    }
    LaunchOutcome::Nothing
}

/// Main executable first, helper processes last.
fn process_rank(process: &DiscordProcess) -> (u8, u32) {
    let name = process.name.to_lowercase();
    let score = if name.contains("helper") {
        2
    } else if name.starts_with("discord") {
        0
    } else {
        1
    };
    (score, process.pid)
}

pub fn discord_running(paths: &Paths) -> bool {
    !phoenix_pids(paths).is_empty()
}

/// Asks only Phoenix processes to close (graceful, no force kill).
pub fn ask_discord_to_quit(paths: &Paths) -> Result<usize> {
    let pids = phoenix_pids(paths);
    for pid in &pids {
        signal_process(*pid, false)?;
    }
    Ok(pids.len())
}

/// Force-kills only Phoenix processes.
pub fn force_close_discord(paths: &Paths) -> Result<usize> {
    let pids = phoenix_pids(paths);
    for pid in &pids {
        signal_process(*pid, true)?;
    }
    Ok(pids.len())
}

fn signal_process(pid: u32, force: bool) -> Result<()> {
    let pid = pid.to_string();
    #[cfg(windows)]
    {
        let mut command = Command::new("taskkill");
        command.args(["/PID", &pid]);
        if force {
            command.arg("/F");
        }
        let _ = command.status().context("Could not run taskkill")?;
    }
    #[cfg(not(windows))]
    {
        let signal = if force { "-KILL" } else { "-TERM" };
        let _ = Command::new("kill")
            .args([signal, &pid])
            .status()
            .context("Could not run kill")?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "phoenix-helper-test-{tag}-{}-{id}",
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

    fn seed_old_install(paths: &Paths) {
        match paths.layout {
            Layout::Windows => {
                fs::create_dir_all(paths.app_dir()).unwrap();
                fs::write(paths.app_dir().join("Discord.exe"), b"old-exe").unwrap();
                fs::create_dir_all(paths.app_dir().join("modules")).unwrap();
                fs::write(paths.app_dir().join("modules").join("old.dll"), b"old").unwrap();
            }
            Layout::Linux => {
                fs::create_dir_all(paths.install_root.join("bin")).unwrap();
                fs::write(
                    paths.install_root.join("bin").join("discord-phoenix"),
                    b"old",
                )
                .unwrap();
                fs::write(paths.install_root.join("Discord"), b"old").unwrap();
            }
            Layout::Macos => {
                let app = paths.install_root.join("Discord Phoenix.app");
                fs::create_dir_all(app.join("Contents").join("MacOS")).unwrap();
                fs::write(app.join("Contents").join("MacOS").join("Discord"), b"old").unwrap();
            }
        }
    }

    fn stage_new_install(paths: &Paths) -> PathBuf {
        let staging = paths.work_dir().join("staging");
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir_all(&staging).unwrap();
        match paths.layout {
            Layout::Windows => {
                fs::write(staging.join("Discord.exe"), b"new-exe").unwrap();
                fs::create_dir_all(staging.join("modules")).unwrap();
                fs::write(staging.join("modules").join("new.dll"), b"new").unwrap();
            }
            Layout::Linux => {
                fs::create_dir_all(staging.join("bin")).unwrap();
                fs::write(staging.join("bin").join("discord-phoenix"), b"new").unwrap();
                fs::write(staging.join("Discord"), b"new").unwrap();
            }
            Layout::Macos => {
                let app = staging.join("Discord Phoenix.app");
                fs::create_dir_all(app.join("Contents").join("MacOS")).unwrap();
                fs::write(app.join("Contents").join("MacOS").join("Discord"), b"new").unwrap();
                fs::write(app.join("Contents").join("Info.plist"), b"plist").unwrap();
            }
        }
        staging
    }

    #[test]
    fn tar_path_prefix_is_stripped_safely() {
        assert_eq!(
            strip_files_prefix(Path::new("files/Discord.exe")).as_deref(),
            Some(Path::new("Discord.exe"))
        );
        assert_eq!(
            strip_files_prefix(Path::new("./files/modules/a.dll")).as_deref(),
            Some(Path::new("modules/a.dll"))
        );
        assert_eq!(strip_files_prefix(Path::new("files")), None);
        assert_eq!(strip_files_prefix(Path::new("other/Discord.exe")), None);
        assert_eq!(strip_files_prefix(Path::new("files/../evil.exe")), None);
        assert_eq!(strip_files_prefix(Path::new("/files/evil.exe")), None);
    }

    #[test]
    fn process_path_matching_is_scoped_to_the_install() {
        let root = Path::new("/opt/discord-phoenix");
        assert!(path_is_within(
            Path::new("/opt/discord-phoenix/Discord"),
            root
        ));
        assert!(path_is_within(
            Path::new("/opt/discord-phoenix/bin/discord-phoenix"),
            root
        ));
        assert!(!path_is_within(
            Path::new("/opt/discord-phoenix-backup/Discord"),
            root
        ));
        assert!(!path_is_within(Path::new("/opt/discord/Discord"), root));
    }

    #[test]
    fn classifies_launched_processes() {
        let phoenix = DiscordProcess {
            pid: 10,
            name: "Discord.exe".into(),
            exe: PathBuf::from(r"C:\Users\me\AppData\Local\DiscordPhoenix\app\Discord.exe"),
            is_phoenix: true,
        };
        let other = DiscordProcess {
            pid: 20,
            name: "Discord.exe".into(),
            exe: PathBuf::from(r"C:\Users\me\AppData\Local\Discord\app-1.0\Discord.exe"),
            is_phoenix: false,
        };

        assert_eq!(classify_launch(Vec::new()), LaunchOutcome::Nothing);
        assert!(matches!(
            classify_launch(vec![other.clone()]),
            LaunchOutcome::Other(_)
        ));
        assert!(matches!(
            classify_launch(vec![other, phoenix]),
            LaunchOutcome::Phoenix(_)
        ));
    }

    #[test]
    fn byte_formatting() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(211_232_359), "201.4 MB");
    }

    #[test]
    fn version_sanitizing() {
        assert_eq!(sanitize_version("2.0.101321"), "2.0.101321");
        assert_eq!(sanitize_version("../evil"), ".._evil");
        assert_eq!(sanitize_version(""), "unknown");
    }

    #[test]
    fn distro_url_is_built_from_version() {
        assert_eq!(
            distro_url_for("win", "x64", "2.0.101652"),
            "https://stable.dl2.discordapp.net/distro/phoenix/stable/win/x64/2.0.101652/full.distro"
        );
        assert_eq!(
            distro_url_for("linux", "arm64", "2.0.100825"),
            "https://stable.dl2.discordapp.net/distro/phoenix/stable/linux/arm64/2.0.100825/full.distro"
        );
    }

    #[test]
    fn version_validation() {
        assert!(is_valid_version("2.0.101321"));
        assert!(!is_valid_version(""));
        assert!(!is_valid_version("../evil"));
        assert!(!is_valid_version("2.0.1 beta"));
        assert!(!is_valid_version(".2"));
        assert!(!is_valid_version("2."));
    }

    #[test]
    fn default_version_choice_is_newest() {
        let catalog = VersionCatalog {
            latest: Some(test_build("2.0.101652", BuildSource::Latest)),
            recommended: Some(test_build("2.0.101321", BuildSource::SunbirdRecommended)),
            ..Default::default()
        };
        assert_eq!(VersionChoice::default(), VersionChoice::Newest);
        assert_eq!(
            VersionChoice::default().selected_version(&catalog, ""),
            Some("2.0.101652".to_string())
        );
        assert_eq!(
            VersionChoice::Recommended.selected_version(&catalog, ""),
            Some("2.0.101321".to_string())
        );
        assert_eq!(
            VersionChoice::Known("2.0.100825".into()).selected_version(&catalog, ""),
            Some("2.0.100825".to_string())
        );
        assert_eq!(
            VersionChoice::Custom.selected_version(&catalog, " 2.0.1 "),
            Some("2.0.1".to_string())
        );
        assert_eq!(
            VersionChoice::Custom.selected_version(&catalog, "nope/../x"),
            None
        );
    }

    fn test_build(version: &str, source: BuildSource) -> BuildInfo {
        BuildInfo {
            version: version.into(),
            sha256: None,
            size: None,
            source,
        }
    }

    #[test]
    fn installs_for_every_layout_and_rotates_backups() {
        for layout in [Layout::Windows, Layout::Linux, Layout::Macos] {
            let tmp = TempDir::new("install");
            let root = tmp.path().join("home");
            fs::create_dir_all(&root).unwrap();
            let paths = Paths::with_override(root, layout);

            seed_old_install(&paths);
            if layout == Layout::Windows {
                fs::create_dir_all(paths.install_root.join("accounts")).unwrap();
                fs::write(
                    paths.install_root.join("accounts").join("user.txt"),
                    b"keep",
                )
                .unwrap();
            }

            let versions = ["2.0.101", "2.0.102", "2.0.103", "2.0.104"];
            for version in versions {
                let staging = stage_new_install(&paths);
                let report = install_staged(&paths, &staging, version, &mut |_p| {}).unwrap();
                assert_eq!(report.version, version);
                assert!(
                    paths.discord_install_path().is_some(),
                    "layout {layout:?}: install not visible"
                );
                let installed = crate::version::detect(&paths);
                assert_eq!(
                    installed.version.as_deref(),
                    Some(version),
                    "layout {layout:?}"
                );
            }

            // Reinstalling the same version: even if the backup name collides,
            // at most 2 backups should remain.
            let staging = stage_new_install(&paths);
            install_staged(&paths, &staging, "2.0.104", &mut |_p| {}).unwrap();
            assert!(
                paths.backup_entries().len() <= MAX_BACKUPS,
                "layout {layout:?}: backup count {}",
                paths.backup_entries().len()
            );
            if layout == Layout::Windows {
                assert_eq!(
                    fs::read(paths.install_root.join("accounts").join("user.txt")).unwrap(),
                    b"keep",
                    "user data must be preserved"
                );
            }

            if layout != Layout::Windows {
                let marker = fs::read_to_string(paths.marker_path()).unwrap();
                let lines: Vec<&str> = marker.lines().collect();
                assert_eq!(lines[0], "2.0.104");
                if layout == Layout::Macos {
                    assert_eq!(lines.get(1).copied(), Some("Discord Phoenix.app"));
                }
            }
        }
    }

    #[test]
    fn failed_move_restores_backup() {
        let tmp = TempDir::new("rollback");
        let root = tmp.path().join("home");
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::with_override(root, Layout::Windows);
        seed_old_install(&paths);
        let old = fs::read(paths.app_dir().join("Discord.exe")).unwrap();

        // no staging -> install fails, the backup must be restored
        let missing = paths.work_dir().join("does-not-exist");
        assert!(install_staged(&paths, &missing, "9.9.9", &mut |_p| {}).is_err());
        assert_eq!(fs::read(paths.app_dir().join("Discord.exe")).unwrap(), old);
    }

    /// Real download + archive extraction + install. Manual only:
    /// `cargo test full_install_from_network -- --ignored`
    /// `PHOENIX_HELPER_HOME` points to a temp folder, so the real install is untouched.
    #[test]
    #[ignore = "Requires internet and a ~200 MB download"]
    fn full_install_from_network() {
        let tmp = TempDir::new("network");
        let root = tmp.path().join("home");
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::with_override(root, Layout::current());
        let catalog = fetch_catalog().expect("could not fetch version info");
        let build = catalog.recommended.expect("no Sunbird recommendation");
        let mut last = String::new();
        let report = install_build(&paths, &build, &mut |p| {
            last = p.text;
        })
        .expect("installation failed");
        assert_eq!(report.version, build.version);
        assert!(report.verified, "the Sunbird pin has a known SHA-256");
        assert!(
            paths.discord_install_path().is_some(),
            "Discord not installed"
        );
        assert!(!last.is_empty());
    }

    /// Same resolution + install path as the "Update now" button, into a temp
    /// PHOENIX_HELPER_HOME. Manual only:
    /// `cargo test newest_update_changes_version_readout -- --ignored --nocapture`
    #[test]
    #[ignore = "Requires internet and a ~200 MB download"]
    fn newest_update_changes_version_readout() {
        let tmp = TempDir::new("network-latest");
        let root = tmp.path().join("home");
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::with_override(root, Layout::current());
        let catalog = fetch_catalog().expect("could not fetch version info");
        let build = crate::update::resolve_build(&VersionChoice::Newest, "", &catalog)
            .expect("could not resolve the newest version");
        let before = crate::version::detect(&paths).version;
        install_build(&paths, &build, &mut |_p| {}).expect("installation failed");
        let after = crate::version::detect(&paths).version;
        eprintln!(
            "before={before:?} after={after:?} expected={}",
            build.version
        );
        assert_eq!(after.as_deref(), Some(build.version.as_str()));
        assert_ne!(before, after);
    }
}
