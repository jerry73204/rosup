//! ROS distro management: the rustup half of rosup.
//!
//! - The distro list and each distro's status come from the rosdistro
//!   `index.yaml` (the public index, or `[resolve] index` /
//!   `ROSDISTRO_INDEX_URL`), cached for 24 hours under the rosdistro cache.
//! - A distro is installed either by apt (`ros-<d>-ros-base`, lands in
//!   `/opt/ros/<d>`) or from the official binary archive of the `ros2/ros2`
//!   GitHub release, unpacked into `<data>/distros/<d>` without root.
//! - `<data>/settings.toml` holds the default distro, used by `rosup init` /
//!   `rosup new` when neither `--ros-distro` nor `ROS_DISTRO` is given.
//!
//! `<data>` is `$ROSUP_DATA_DIR`, else `$XDG_DATA_HOME/rosup` or
//! `~/.local/share/rosup`. See `docs/dev/design/toolchain.md`.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::resolver::rosdistro::{
    DEFAULT_INDEX_URL, RosdistroError, index_cache_dir, is_stale, read_location,
};

/// Overrides the rosup data directory (managed distros, settings).
pub const DATA_DIR_ENV: &str = "ROSUP_DATA_DIR";
/// Overrides where the `ros2/ros2` release list is read from (URL or path to
/// a GitHub releases JSON document). Used by tests.
pub const RELEASES_URL_ENV: &str = "ROSUP_ARCHIVE_RELEASES_URL";
/// Overrides the detected host platform, as `<os>:<codename>:<arch>`
/// (e.g. `ubuntu:jammy:amd64`). Used by tests.
pub const HOST_PLATFORM_ENV: &str = "ROSUP_HOST_PLATFORM";

const RELEASES_URL: &str = "https://api.github.com/repos/ros2/ros2/releases?per_page=100";

#[derive(Debug, Error)]
pub enum DistroError {
    #[error(transparent)]
    Rosdistro(#[from] RosdistroError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse {what}: {message}")]
    Parse { what: String, message: String },
    #[error("cannot determine the rosup data directory (no home directory)")]
    NoDataDir,
    #[error("distro \"{0}\" is not listed in the rosdistro index")]
    Unknown(String),
    #[error("{0}")]
    NotAvailable(String),
    #[error("distro \"{0}\" is not installed by rosup")]
    NotManaged(String),
    #[error("{0} failed with {1}")]
    Command(String, std::process::ExitStatus),
    #[error("failed to run {0}: {1}")]
    Spawn(String, std::io::Error),
}

// ── Index ───────────────────────────────────────────────────────────────────

/// One entry of the rosdistro index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistroInfo {
    pub name: String,
    /// `distribution_status`: `active`, `end-of-life`, `rolling`, `prerelease`.
    pub status: String,
    /// `distribution_type`: `ros1` or `ros2`.
    pub kind: String,
}

impl DistroInfo {
    pub fn is_eol(&self) -> bool {
        self.status == "end-of-life"
    }
}

#[derive(Debug, Deserialize)]
struct RawIndex {
    #[serde(default)]
    distributions: BTreeMap<String, RawDistribution>,
}

#[derive(Debug, Deserialize)]
struct RawDistribution {
    distribution_status: Option<String>,
    distribution_type: Option<String>,
}

/// Where the index of `index` (None: the public one) is cached.
fn index_cache_path(cache_dir: &Path, index: Option<&str>) -> (PathBuf, PathBuf) {
    let dir = index_cache_dir(cache_dir, index);
    (dir.join("index.yaml"), dir.join("index.timestamp"))
}

/// The distros of the rosdistro index, sorted by name. Fetches the index when
/// the cached copy is missing or older than 24 hours (or `refresh`); with
/// `offline` only the cached copy is used.
pub fn load_index(
    cache_dir: &Path,
    index: Option<&str>,
    refresh: bool,
    offline: bool,
) -> Result<Vec<DistroInfo>, DistroError> {
    let (path, ts) = index_cache_path(cache_dir, index);
    let fetch = !offline && (refresh || !path.exists() || is_stale(&ts));
    if fetch {
        let bytes = read_location(index.unwrap_or(DEFAULT_INDEX_URL))?;
        std::fs::create_dir_all(path.parent().unwrap_or(cache_dir))?;
        std::fs::write(&path, &bytes)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        std::fs::write(&ts, now.to_string())?;
    } else if !path.exists() {
        return Err(RosdistroError::OfflineNoCache("index".into()).into());
    }
    parse_index(&std::fs::read_to_string(&path)?)
}

/// The cached index entry of `distro`, without touching the network.
pub fn cached_info(cache_dir: &Path, index: Option<&str>, distro: &str) -> Option<DistroInfo> {
    load_index(cache_dir, index, false, true)
        .ok()?
        .into_iter()
        .find(|d| d.name == distro)
}

fn parse_index(text: &str) -> Result<Vec<DistroInfo>, DistroError> {
    let raw: RawIndex = serde_yaml::from_str(text).map_err(|e| DistroError::Parse {
        what: "rosdistro index".into(),
        message: e.to_string(),
    })?;
    Ok(raw
        .distributions
        .into_iter()
        .map(|(name, d)| DistroInfo {
            name,
            status: d.distribution_status.unwrap_or_else(|| "unknown".into()),
            kind: d.distribution_type.unwrap_or_else(|| "unknown".into()),
        })
        .collect())
}

// ── Local state ─────────────────────────────────────────────────────────────

/// The rosup data directory.
pub fn data_dir() -> Result<PathBuf, DistroError> {
    if let Some(dir) = std::env::var_os(DATA_DIR_ENV).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    dirs::data_dir()
        .map(|d| d.join("rosup"))
        .ok_or(DistroError::NoDataDir)
}

/// Where rosup installs `distro` from an archive.
pub fn managed_prefix(distro: &str) -> Result<PathBuf, DistroError> {
    Ok(data_dir()?.join("distros").join(distro))
}

/// The distros rosup installed from archives.
pub fn managed_distros() -> Vec<String> {
    let Ok(dir) = data_dir().map(|d| d.join("distros")) else {
        return Vec::new();
    };
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("setup.bash").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    out.sort();
    out
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Settings {
    default_distro: Option<String>,
}

fn settings_path() -> Result<PathBuf, DistroError> {
    Ok(data_dir()?.join("settings.toml"))
}

fn read_settings() -> Settings {
    settings_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or_default()
}

/// The default distro set with `rosup distro default`.
pub fn default_distro() -> Option<String> {
    read_settings().default_distro
}

pub fn set_default_distro(distro: &str) -> Result<(), DistroError> {
    let path = settings_path()?;
    let mut settings = read_settings();
    settings.default_distro = Some(distro.to_owned());
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let text = toml::to_string(&settings).map_err(|e| DistroError::Parse {
        what: "settings".into(),
        message: e.to_string(),
    })?;
    std::fs::write(path, text)?;
    Ok(())
}

/// How a distro is present on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallState {
    /// In the system location (`/opt/ros/<d>`, or `$ROSUP_DISTRO_ROOT/<d>`).
    System(PathBuf),
    /// Unpacked by `rosup distro install --archive`.
    Managed(PathBuf),
    NotInstalled,
}

pub fn install_state(distro: &str) -> InstallState {
    let system = crate::ros_env::system_distro_root().join(distro);
    if system.is_dir() {
        return InstallState::System(system);
    }
    match managed_prefix(distro) {
        Ok(p) if p.is_dir() => InstallState::Managed(p),
        _ => InstallState::NotInstalled,
    }
}

/// Remove a distro rosup installed from an archive.
pub fn remove(distro: &str) -> Result<PathBuf, DistroError> {
    let prefix = managed_prefix(distro)?;
    if !prefix.is_dir() {
        return Err(DistroError::NotManaged(distro.to_owned()));
    }
    std::fs::remove_dir_all(&prefix)?;
    if default_distro().as_deref() == Some(distro) {
        let path = settings_path()?;
        let mut settings = read_settings();
        settings.default_distro = None;
        let text = toml::to_string(&settings).unwrap_or_default();
        std::fs::write(path, text)?;
    }
    Ok(prefix)
}

// ── Host platform ───────────────────────────────────────────────────────────

/// The host as named by ROS release artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Platform {
    /// `/etc/os-release` `ID`, e.g. `ubuntu`.
    pub os: String,
    /// `VERSION_CODENAME`, e.g. `jammy`.
    pub codename: String,
    /// Debian architecture name, e.g. `amd64`.
    pub arch: String,
}

impl std::fmt::Display for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} {}", self.os, self.codename, self.arch)
    }
}

pub fn host_platform() -> Platform {
    if let Ok(v) = std::env::var(HOST_PLATFORM_ENV) {
        let mut parts = v.splitn(3, ':');
        return Platform {
            os: parts.next().unwrap_or_default().to_owned(),
            codename: parts.next().unwrap_or_default().to_owned(),
            arch: parts.next().unwrap_or_default().to_owned(),
        };
    }
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let field = |key: &str| {
        release
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .map(|v| v.trim_matches('"').to_owned())
            .unwrap_or_default()
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    Platform {
        os: field("ID"),
        codename: field("VERSION_CODENAME"),
        arch: arch.to_owned(),
    }
}

// ── apt install ─────────────────────────────────────────────────────────────

/// The apt package installing the base of `distro`.
pub fn apt_package(distro: &str) -> String {
    format!("ros-{distro}-ros-base")
}

/// Whether apt can install `package` (a candidate version exists).
pub fn apt_candidate(package: &str) -> Option<String> {
    let out = Command::new("apt-cache")
        .args(["policy", package])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let candidate = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("Candidate:"))?
        .trim()
        .to_owned();
    (candidate != "(none)" && !candidate.is_empty()).then_some(candidate)
}

/// `sudo apt-get install` the base packages of `distro`.
pub fn install_apt(distro: &str, yes: bool) -> Result<(), DistroError> {
    let package = apt_package(distro);
    if apt_candidate(&package).is_none() {
        return Err(DistroError::NotAvailable(format!(
            "{package} is not available from apt on this host ({}). Add the ROS 2 apt \
             repository (https://docs.ros.org/en/{distro}/Installation/Ubuntu-Install-Debs.html) \
             or install the binary archive with `rosup distro install {distro} --archive`",
            host_platform()
        )));
    }
    let mut cmd = Command::new("sudo");
    cmd.args(["apt-get", "install"]);
    if yes {
        cmd.arg("-y");
    }
    cmd.arg(&package);
    let status = cmd
        .status()
        .map_err(|e| DistroError::Spawn("sudo apt-get".into(), e))?;
    if !status.success() {
        return Err(DistroError::Command("apt-get install".into(), status));
    }
    Ok(())
}

// ── archive install ─────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
}

/// The newest binary archive of `distro` for `platform` among the
/// `ros2/ros2` GitHub releases (tags `release-<distro>-<date>`, assets
/// `ros2-<distro>-<date>-linux-<codename>-<arch>.tar.bz2`).
pub fn find_archive(distro: &str, platform: &Platform) -> Result<Asset, DistroError> {
    let url = std::env::var(RELEASES_URL_ENV).unwrap_or_else(|_| RELEASES_URL.to_owned());
    let bytes = read_location(&url)?;
    let releases: Vec<Release> =
        serde_json::from_slice(&bytes).map_err(|e| DistroError::Parse {
            what: "ros2/ros2 release list".into(),
            message: e.to_string(),
        })?;
    pick_archive(&releases, distro, platform)
}

fn pick_archive(
    releases: &[Release],
    distro: &str,
    platform: &Platform,
) -> Result<Asset, DistroError> {
    let tag_prefix = format!("release-{distro}-");
    let suffix = format!("-linux-{}-{}.tar.bz2", platform.codename, platform.arch);
    let mut candidates: Vec<(&str, &Asset)> = releases
        .iter()
        .filter(|r| r.tag_name.starts_with(&tag_prefix))
        .flat_map(|r| {
            r.assets
                .iter()
                .filter(|a| a.name.ends_with(&suffix))
                .map(move |a| (r.tag_name.as_str(), a))
        })
        .collect();
    // Tags end in a date (YYYYMMDD), so the lexically greatest is the newest.
    candidates.sort_by(|a, b| a.0.cmp(b.0));
    if let Some((_, asset)) = candidates.last() {
        return Ok((*asset).clone());
    }
    let available: Vec<String> = releases
        .iter()
        .filter(|r| r.tag_name.starts_with(&tag_prefix))
        .flat_map(|r| r.assets.iter())
        .filter_map(|a| {
            a.name
                .strip_suffix(".tar.bz2")
                .and_then(|n| n.split_once("-linux-").map(|(_, p)| p.to_owned()))
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    Err(DistroError::NotAvailable(if available.is_empty() {
        format!("no binary archive of {distro} is published in the ros2/ros2 releases")
    } else {
        format!(
            "no binary archive of {distro} for {}; archives exist for: {}",
            platform,
            available.join(", ")
        )
    }))
}

/// Download `asset` and unpack it into the managed prefix of `distro`.
/// Returns the prefix.
pub fn install_archive(distro: &str, asset: &Asset) -> Result<PathBuf, DistroError> {
    let prefix = managed_prefix(distro)?;
    let parent = prefix.parent().unwrap_or(Path::new(".")).to_owned();
    std::fs::create_dir_all(&parent)?;
    let work = tempfile::Builder::new()
        .prefix(&format!(".{distro}-"))
        .tempdir_in(&parent)?;
    let archive = work.path().join(&asset.name);
    download(&asset.browser_download_url, &archive)?;
    let unpack = work.path().join("unpack");
    std::fs::create_dir_all(&unpack)?;
    let status = Command::new("tar")
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(&unpack)
        .status()
        .map_err(|e| DistroError::Spawn("tar".into(), e))?;
    if !status.success() {
        return Err(DistroError::Command("tar".into(), status));
    }
    // The archive holds a single top directory (`ros2-linux/`).
    let entries: Vec<PathBuf> = std::fs::read_dir(&unpack)?
        .flatten()
        .map(|e| e.path())
        .collect();
    let root = match entries.as_slice() {
        [only] if only.is_dir() => only.clone(),
        _ => unpack,
    };
    if !root.join("setup.bash").is_file() {
        return Err(DistroError::NotAvailable(format!(
            "{} does not contain a ROS install (no setup.bash)",
            asset.name
        )));
    }
    if prefix.exists() {
        std::fs::remove_dir_all(&prefix)?;
    }
    std::fs::rename(&root, &prefix)?;
    Ok(prefix)
}

fn download(url: &str, dest: &Path) -> Result<(), DistroError> {
    if url.starts_with("http://") || url.starts_with("https://") {
        let mut response = reqwest::blocking::Client::builder()
            .user_agent("rosup")
            .timeout(None)
            .build()
            .map_err(RosdistroError::from)?
            .get(url)
            .send()
            .map_err(RosdistroError::from)?;
        if !response.status().is_success() {
            return Err(DistroError::NotAvailable(format!(
                "download of {url} failed (HTTP {})",
                response.status().as_u16()
            )));
        }
        let mut file = std::fs::File::create(dest)?;
        response.copy_to(&mut file).map_err(RosdistroError::from)?;
        return Ok(());
    }
    let path = url.strip_prefix("file://").unwrap_or(url);
    std::fs::copy(path, dest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::fixture;

    #[test]
    fn parses_index_status() {
        let distros = parse_index(&fixture("distro/index-v4.yaml")).unwrap();
        let names: Vec<_> = distros.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["foxy", "humble", "jazzy", "rolling"]);
        assert!(distros[0].is_eol());
        assert_eq!(distros[3].status, "rolling");
        assert_eq!(distros[1].kind, "ros2");
    }

    fn platform(codename: &str, arch: &str) -> Platform {
        Platform {
            os: "ubuntu".into(),
            codename: codename.into(),
            arch: arch.into(),
        }
    }

    #[test]
    fn picks_newest_matching_archive() {
        let releases: Vec<Release> =
            serde_json::from_str(&fixture("distro/releases.json")).unwrap();
        let asset = pick_archive(&releases, "humble", &platform("jammy", "amd64")).unwrap();
        assert_eq!(asset.name, "ros2-humble-20250721-linux-jammy-amd64.tar.bz2");
        let asset = pick_archive(&releases, "humble", &platform("jammy", "arm64")).unwrap();
        assert_eq!(asset.name, "ros2-humble-20240523-linux-jammy-arm64.tar.bz2");
    }

    #[test]
    fn missing_archive_lists_available_platforms() {
        let releases: Vec<Release> =
            serde_json::from_str(&fixture("distro/releases.json")).unwrap();
        let err = pick_archive(&releases, "humble", &platform("noble", "amd64"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("jammy-amd64"), "{err}");
        let err = pick_archive(&releases, "kilted", &platform("noble", "amd64"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("no binary archive of kilted"), "{err}");
    }
}
