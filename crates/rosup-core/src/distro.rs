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
/// Overrides the apt configuration directory scanned for a ROS 2 apt source
/// (default `/etc/apt`). Used by tests.
pub const APT_DIR_ENV: &str = "ROSUP_APT_DIR";
/// Overrides where `ros2-apt-source` packages are downloaded from (default
/// the GitHub releases of `ros-infrastructure/ros-apt-source`); a URL or a
/// directory holding `<version>/ros2-apt-source_<version>.<codename>_all.deb`.
pub const APT_SOURCE_URL_ENV: &str = "ROSUP_ROS_APT_SOURCE_URL";
/// Pins the `ros2-apt-source` version instead of asking GitHub for the latest
/// release. Used by tests.
pub const APT_SOURCE_VERSION_ENV: &str = "ROSUP_ROS_APT_SOURCE_VERSION";

const RELEASES_URL: &str = "https://api.github.com/repos/ros2/ros2/releases?per_page=100";
const APT_SOURCE_RELEASES: &str = "https://github.com/ros-infrastructure/ros-apt-source/releases";
/// The package that owns the ROS 2 apt source and its signing key.
pub const APT_SOURCE_PACKAGE: &str = "ros2-apt-source";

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
    /// Somewhere else: the project's `[resolve] distro-prefix`, or the
    /// distro sourced in this shell (a source build, conda, ...). `via`
    /// says how it was found.
    External {
        path: PathBuf,
        via: &'static str,
    },
    NotInstalled,
}

impl InstallState {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::System(p) | Self::Managed(p) | Self::External { path: p, .. } => Some(p),
            Self::NotInstalled => None,
        }
    }
}

/// Where `distro` is installed in the locations rosup manages or knows by
/// default: the system root, then the rosup data directory.
pub fn install_state(distro: &str) -> InstallState {
    let system = crate::ros_env::system_distro_root().join(distro);
    if system.is_dir() {
        return InstallState::System(system);
    }
    match managed_prefix(distro) {
        Ok(p) if p.is_dir() && !p.join(BUILDING_MARKER).exists() => InstallState::Managed(p),
        _ => InstallState::NotInstalled,
    }
}

/// Present in a managed prefix while `rosup distro install --source` builds
/// into it; such a prefix does not count as installed.
pub const BUILDING_MARKER: &str = ".rosup-building";

/// Like [`install_state`], but also finds a distro installed elsewhere: the
/// project's `[resolve] distro-prefix` (when `configured` names `distro`'s
/// prefix), and the distro sourced in this shell (`ROS_DISTRO`, with its
/// base prefix in `AMENT_PREFIX_PATH`).
pub fn find_install(distro: &str, configured: Option<&Path>) -> InstallState {
    if let Some(p) = configured.filter(|p| p.is_dir()) {
        return InstallState::External {
            path: p.to_owned(),
            via: "distro-prefix",
        };
    }
    match install_state(distro) {
        InstallState::NotInstalled => {}
        found => return found,
    }
    match sourced_prefix(distro) {
        Some(path) => InstallState::External {
            path,
            via: "sourced",
        },
        None => InstallState::NotInstalled,
    }
}

/// The base prefix of `distro` when it is the distro sourced in this shell:
/// the `AMENT_PREFIX_PATH` entry holding `ros_environment`, the package that
/// defines `ROS_DISTRO`.
fn sourced_prefix(distro: &str) -> Option<PathBuf> {
    if std::env::var("ROS_DISTRO").ok()?.as_str() != distro {
        return None;
    }
    let paths = std::env::var_os("AMENT_PREFIX_PATH")?;
    std::env::split_paths(&paths).find(|p| p.join("share/ros_environment/package.xml").is_file())
}

/// Remove a distro rosup installed from an archive.
pub fn remove(distro: &str) -> Result<PathBuf, DistroError> {
    let prefix = managed_prefix(distro)?;
    if !prefix.is_dir() {
        return Err(DistroError::NotManaged(distro.to_owned()));
    }
    std::fs::remove_dir_all(&prefix)?;
    // The sources and build tree of `--source`.
    let work = crate::distro_source::work_dir(distro)?;
    if work.is_dir() {
        std::fs::remove_dir_all(&work)?;
    }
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
    /// Ubuntu or a derivative (`ID_LIKE` names `ubuntu`); `codename` is then
    /// the Ubuntu release (`UBUNTU_CODENAME`) the host is built on.
    pub ubuntu: bool,
    /// The package-manager family: Debian-like hosts use apt, RHEL-like
    /// hosts dnf.
    pub family: Family,
    /// `VERSION_ID` up to the first dot, e.g. `9` on RHEL 9, `12` on
    /// Debian 12.
    pub version: String,
}

/// The package-manager family of a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Debian, Ubuntu and their derivatives: apt.
    Debian,
    /// RHEL, AlmaLinux, Rocky, CentOS Stream, Fedora: dnf.
    Rhel,
    Other,
}

impl Family {
    /// The family of an `/etc/os-release` `ID` and `ID_LIKE` list.
    pub fn detect(id: &str, id_like: &str) -> Self {
        let names = std::iter::once(id).chain(id_like.split_whitespace());
        let mut family = Self::Other;
        for name in names {
            match name {
                "debian" | "ubuntu" => return Self::Debian,
                "rhel" | "fedora" | "centos" | "almalinux" | "rocky" => family = Self::Rhel,
                _ => {}
            }
        }
        family
    }
}

impl Platform {
    /// `<os>-<codename or major version>-<arch>`, e.g. `ubuntu-noble-amd64`,
    /// `almalinux-9-amd64`: the key of a platform's section in `rosup.lock`.
    pub fn id(&self) -> String {
        let release = if self.codename.is_empty() {
            &self.version
        } else {
            &self.codename
        };
        let os = if self.os.is_empty() {
            "unknown"
        } else {
            &self.os
        };
        if release.is_empty() {
            format!("{os}-{}", self.arch)
        } else {
            format!("{os}-{release}-{}", self.arch)
        }
    }
}

impl std::fmt::Display for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} {}", self.os, self.codename, self.arch)
    }
}

pub fn host_platform() -> Platform {
    if let Ok(v) = std::env::var(HOST_PLATFORM_ENV) {
        // `<os>:<codename>:<arch>[:<version>]`
        let mut parts = v.splitn(4, ':');
        let os = parts.next().unwrap_or_default().to_owned();
        return Platform {
            ubuntu: os == "ubuntu",
            family: Family::detect(&os, ""),
            os,
            codename: parts.next().unwrap_or_default().to_owned(),
            arch: parts.next().unwrap_or_default().to_owned(),
            version: parts.next().unwrap_or_default().to_owned(),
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
    let os = field("ID");
    let id_like = field("ID_LIKE");
    let ubuntu = os == "ubuntu" || id_like.split_whitespace().any(|l| l == "ubuntu");
    let family = Family::detect(&os, &id_like);
    let version = field("VERSION_ID")
        .split('.')
        .next()
        .unwrap_or_default()
        .to_owned();
    let ubuntu_codename = field("UBUNTU_CODENAME");
    Platform {
        os,
        codename: if ubuntu && !ubuntu_codename.is_empty() {
            ubuntu_codename
        } else {
            field("VERSION_CODENAME")
        },
        arch: arch.to_owned(),
        ubuntu,
        family,
        version,
    }
}

/// The error for a host rosup cannot install ROS on: everything but Ubuntu
/// and its derivatives.
pub fn unsupported_host(distro: &str, platform: &Platform) -> DistroError {
    DistroError::NotAvailable(format!(
        "rosup installs ROS 2 binaries on Ubuntu and RHEL/Fedora, and this host is \
         {platform}. Build {distro} \
         from source with `rosup distro install {distro} --source`, or install it the \
         way your platform supports (https://docs.ros.org/en/{distro}/Installation.html) \
         and point projects at it with `distro-prefix = \"<prefix>\"` under [resolve] \
         in rosup.toml"
    ))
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

/// How the ROS 2 apt repository is configured on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AptRepo {
    /// By the `ros2-apt-source` package, which keeps the signing key current.
    AptSource,
    /// By a hand-written source file (the setup used before mid-2025). Its
    /// signing key expired on 2025-06-01, so apt ignores the repository.
    Legacy(PathBuf),
    Missing,
}

fn apt_dir() -> PathBuf {
    std::env::var_os(APT_DIR_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/etc/apt"))
}

pub fn apt_repo() -> AptRepo {
    let installed = Command::new("dpkg-query")
        .args(["-W", "-f=${Status}", APT_SOURCE_PACKAGE])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("install ok installed"));
    if installed {
        return AptRepo::AptSource;
    }
    let dir = apt_dir();
    let mut files = vec![dir.join("sources.list")];
    if let Ok(entries) = std::fs::read_dir(dir.join("sources.list.d")) {
        let mut more: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        more.sort();
        files.extend(more);
    }
    files
        .into_iter()
        .find(|f| {
            std::fs::read_to_string(f).is_ok_and(|text| {
                text.lines()
                    .map(str::trim)
                    .any(|l| !l.starts_with('#') && l.contains("packages.ros.org/ros2"))
            })
        })
        .map_or(AptRepo::Missing, AptRepo::Legacy)
}

/// The `ros2-apt-source` package of the latest release for `codename`.
pub fn apt_source_deb(codename: &str) -> Result<String, DistroError> {
    let version = match std::env::var(APT_SOURCE_VERSION_ENV) {
        Ok(v) => v,
        Err(_) => latest_apt_source_version()?,
    };
    let base = std::env::var(APT_SOURCE_URL_ENV)
        .unwrap_or_else(|_| format!("{APT_SOURCE_RELEASES}/download"));
    Ok(format!(
        "{base}/{version}/{APT_SOURCE_PACKAGE}_{version}.{codename}_all.deb"
    ))
}

/// The tag `releases/latest` redirects to (no GitHub API call, so no API
/// rate limit).
fn latest_apt_source_version() -> Result<String, DistroError> {
    let response = reqwest::blocking::Client::builder()
        .user_agent("rosup")
        .build()
        .map_err(RosdistroError::from)?
        .head(format!("{APT_SOURCE_RELEASES}/latest"))
        .send()
        .map_err(RosdistroError::from)?;
    let url = response.url().as_str();
    url.rsplit_once("/tag/")
        .map(|(_, tag)| tag.to_owned())
        .filter(|tag| !tag.is_empty())
        .ok_or_else(|| {
            DistroError::NotAvailable(format!(
                "cannot find the latest {APT_SOURCE_PACKAGE} release ({url})"
            ))
        })
}

fn sudo(args: &[&str], what: &str) -> Result<(), DistroError> {
    let status = Command::new("sudo")
        .args(args)
        .status()
        .map_err(|e| DistroError::Spawn("sudo".into(), e))?;
    if !status.success() {
        return Err(DistroError::Command(what.into(), status));
    }
    Ok(())
}

/// Add the ROS 2 apt repository: install the `ros2-apt-source` package of
/// `platform`, then `apt-get update`. The package carries the signing key
/// and updates it with the rest of the system, so a key rotation needs no
/// change in rosup.
pub fn setup_apt_repo(platform: &Platform) -> Result<(), DistroError> {
    let url = apt_source_deb(&platform.codename)?;
    let work = tempfile::Builder::new()
        .prefix("rosup-apt-source-")
        .tempdir()?;
    let deb = work.path().join(format!("{APT_SOURCE_PACKAGE}.deb"));
    download(&url, &deb).map_err(|e| {
        DistroError::NotAvailable(format!(
            "the ROS 2 apt repository has no {APT_SOURCE_PACKAGE} for Ubuntu {} ({e}); \
             see https://www.ros.org/reps/rep-2000.html for the supported releases",
            platform.codename
        ))
    })?;
    let deb = deb.to_string_lossy();
    sudo(&["dpkg", "-i", &deb], "dpkg -i")?;
    apt_update()
}

pub fn apt_update() -> Result<(), DistroError> {
    sudo(&["apt-get", "update"], "apt-get update")
}

// ── dnf (RHEL, Fedora) ──────────────────────────────────────────────────────

/// The package that owns the ROS 2 RPM repository and its signing key.
pub const RPM_RELEASE_PACKAGE: &str = "ros2-release";

/// Whether an RPM package is installed (`rpm -q`).
pub fn rpm_installed(package: &str) -> bool {
    crate::resolver::rosdep::is_system_package_installed("dnf", package).unwrap_or(false)
}

/// Whether dnf can install `package` from a configured repository.
pub fn dnf_available(package: &str) -> bool {
    Command::new("dnf")
        .args(["-q", "repoquery", "--available", package])
        .output()
        .is_ok_and(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
}

/// What adding the ROS RPM repository takes on `platform`, as the commands
/// rosup runs (all with sudo). RHEL-likes need EPEL and CRB first, as the
/// ROS RHEL guide says; Fedora needs neither.
pub fn rpm_repo_steps(platform: &Platform) -> Result<Vec<Vec<String>>, DistroError> {
    let fedora = platform.os == "fedora";
    let version = match std::env::var(APT_SOURCE_VERSION_ENV) {
        Ok(v) => v,
        Err(_) => latest_apt_source_version()?,
    };
    let base = std::env::var(APT_SOURCE_URL_ENV)
        .unwrap_or_else(|_| format!("{APT_SOURCE_RELEASES}/download"));
    let rpm = format!(
        "{base}/{version}/{RPM_RELEASE_PACKAGE}-{version}-1.{}.noarch.rpm",
        if fedora { "fc" } else { "el" }
    );
    let words = |w: &[&str]| w.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let mut steps = Vec::new();
    if !fedora {
        steps.push(words(&[
            "dnf",
            "install",
            "-y",
            "epel-release",
            "dnf-plugins-core",
        ]));
        steps.push(words(&["dnf", "config-manager", "--set-enabled", "crb"]));
    }
    steps.push(words(&["dnf", "install", "-y", &rpm]));
    // `-y` also imports the repository key; without it dnf declines the
    // import and reports a bad signature.
    steps.push(words(&["dnf", "makecache", "-y"]));
    Ok(steps)
}

/// Run `steps` (from [`rpm_repo_steps`]) with sudo.
pub fn setup_rpm_repo(steps: &[Vec<String>]) -> Result<(), DistroError> {
    for step in steps {
        let args: Vec<&str> = step.iter().map(String::as_str).collect();
        sudo(&args, &step[..2.min(step.len())].join(" "))?;
    }
    Ok(())
}

/// `sudo dnf install` `packages`.
pub fn install_dnf(packages: &[String], yes: bool) -> Result<(), DistroError> {
    let mut args = vec!["dnf", "install"];
    if yes {
        args.push("-y");
    }
    args.extend(packages.iter().map(String::as_str));
    sudo(&args, "dnf install")
}

/// The steps that replace a pre-2025 ROS apt source with `ros2-apt-source`.
pub fn legacy_repo_help(file: &Path) -> String {
    format!(
        "the ROS 2 apt repository is configured by {} with the signing key that \
         expired on 2025-06-01, so apt ignores it. Replace it with the \
         {APT_SOURCE_PACKAGE} package, which keeps the key current:\n  \
         sudo rm {}\n  \
         rosup distro install <distro>",
        file.display(),
        file.display()
    )
}

/// What `rosup distro install` (apt) has to do before it can install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AptPlan {
    /// `ros-<d>-ros-base` has a candidate: install it.
    Ready,
    /// The repository comes from `ros2-apt-source`, but the package lists may
    /// be stale: `apt-get update`, then look again.
    Update,
    /// Add the repository with `ros2-apt-source`.
    AddRepo,
}

/// Decide how to get `ros-<d>-ros-base` installable, or why it cannot be.
pub fn plan_apt(distro: &str, platform: &Platform) -> Result<AptPlan, DistroError> {
    if apt_candidate(&apt_package(distro)).is_some() {
        return Ok(AptPlan::Ready);
    }
    if !platform.ubuntu {
        return Err(unsupported_host(distro, platform));
    }
    match apt_repo() {
        AptRepo::AptSource => Ok(AptPlan::Update),
        AptRepo::Legacy(file) => Err(DistroError::NotAvailable(legacy_repo_help(&file))),
        AptRepo::Missing => Ok(AptPlan::AddRepo),
    }
}

/// The error when the repository is set up and still has no
/// `ros-<d>-ros-base` for this host.
pub fn not_built_for(distro: &str, platform: &Platform) -> DistroError {
    DistroError::NotAvailable(format!(
        "{} is not built for Ubuntu {} {}; see https://www.ros.org/reps/rep-2000.html \
         for the platforms of {distro}. Build it from source with `rosup distro install \
         {distro} --source`, or try `rosup distro install {distro} --archive`",
        apt_package(distro),
        platform.codename,
        platform.arch
    ))
}

/// The ROS package with the development tools rosup uses: colcon, rosdep,
/// vcstool, bloom, and (through `ros-build-essential`) compilers, cmake
/// and git.
pub const DEV_TOOLS_PACKAGE: &str = "ros-dev-tools";

/// Whether a Debian package is installed (`dpkg-query`).
pub fn dpkg_installed(package: &str) -> bool {
    crate::resolver::rosdep::is_system_package_installed("apt", package).unwrap_or(false)
}

/// Whether `program` is an executable on `PATH`.
pub fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let path = dir.join(program);
            path.is_file()
                && std::fs::metadata(&path).is_ok_and(|m| {
                    std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0
                })
        })
    })
}

/// colcon and rosdep are available: both are on `PATH` (installed with
/// pip or another way), or `ros-dev-tools` is installed (deb or RPM).
pub fn dev_tools_present() -> bool {
    (on_path("colcon") && on_path("rosdep"))
        || dpkg_installed(DEV_TOOLS_PACKAGE)
        || rpm_installed(DEV_TOOLS_PACKAGE)
}

/// `sudo rosdep init` has been run: the system source lists exist.
pub fn rosdep_initialised() -> bool {
    let dir = std::env::var_os(crate::resolver::rosdep_sources::SYSTEM_SOURCES_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(crate::resolver::rosdep_sources::SYSTEM_SOURCES_DIR));
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// `rosdep update` has been run for this user: its cache exists
/// (`$ROS_HOME/rosdep/sources.cache`, default `~/.ros`).
pub fn rosdep_updated() -> bool {
    let ros_home = std::env::var_os("ROS_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".ros")));
    ros_home.is_some_and(|h| h.join("rosdep/sources.cache").exists())
}

/// `rosdep update` has fetched the rules of `distro`. A plain `rosdep
/// update` leaves out end-of-life distros, so their ROS package keys do not
/// resolve until it runs with `--include-eol-distros`. Reads the cache
/// index, whose lines end with the distro of each distribution file.
pub fn rosdep_covers(distro: &str) -> bool {
    let ros_home = std::env::var_os("ROS_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".ros")));
    ros_home
        .and_then(|h| std::fs::read_to_string(h.join("rosdep/sources.cache/index")).ok())
        .is_some_and(|text| index_covers(&text, distro))
}

/// Whether a rosdep cache index lists a distribution file of `distro`.
fn index_covers(index: &str, distro: &str) -> bool {
    index
        .lines()
        .any(|l| !l.starts_with('#') && l.split_whitespace().nth(2) == Some(distro))
}

/// `sudo rosdep init`.
pub fn rosdep_init() -> Result<(), DistroError> {
    sudo(&["rosdep", "init"], "rosdep init")
}

/// `rosdep update`, as the current user; with `include_eol`, also for
/// end-of-life distros.
pub fn rosdep_update(include_eol: bool) -> Result<(), DistroError> {
    let mut cmd = Command::new("rosdep");
    cmd.arg("update");
    if include_eol {
        cmd.arg("--include-eol-distros");
    }
    let status = cmd
        .status()
        .map_err(|e| DistroError::Spawn("rosdep".into(), e))?;
    if !status.success() {
        return Err(DistroError::Command("rosdep update".into(), status));
    }
    Ok(())
}

/// `sudo apt-get install` `packages` (the base of a distro, the tools).
pub fn install_apt(packages: &[String], yes: bool) -> Result<(), DistroError> {
    let mut cmd = crate::resolver::rosdep::apt_get_install(yes);
    cmd.args(packages);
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
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
}

/// The newest binary archive of `distro` for `platform` among the
/// `ros2/ros2` GitHub releases (tags `release-<distro>-<date>`). Asset names
/// come in two styles: `ros2-<distro>-<date>-linux-<codename>-<arch>.tar.bz2`
/// (Debian architecture names, up to Kilted) and
/// `ros2-<distro>-<date>-ubuntu<version>-<arch>.tar.bz2` (kernel
/// architecture names, from Lyrical on).
pub fn find_archive(distro: &str, platform: &Platform) -> Result<Asset, DistroError> {
    pick_archive(&ros2_releases()?, distro, platform)
}

/// The `ros2/ros2` GitHub releases (newest first).
fn ros2_releases() -> Result<Vec<Release>, DistroError> {
    let url = std::env::var(RELEASES_URL_ENV).unwrap_or_else(|_| RELEASES_URL.to_owned());
    let bytes = if url.starts_with("http://") || url.starts_with("https://") {
        github_api_get(&url)?
    } else {
        read_location(&url)?
    };
    serde_json::from_slice(&bytes).map_err(|e| DistroError::Parse {
        what: "ros2/ros2 release list".into(),
        message: e.to_string(),
    })
}

/// The tag of the newest final `ros2/ros2` release of `distro`
/// (`release-<distro>-<YYYYMMDD>`), if it has any.
pub fn latest_release_tag(distro: &str) -> Result<Option<String>, DistroError> {
    Ok(newest_final_tag(&ros2_releases()?, distro))
}

fn newest_final_tag(releases: &[Release], distro: &str) -> Option<String> {
    let prefix = format!("release-{distro}-");
    releases
        .iter()
        .filter(|r| {
            !r.prerelease
                && r.tag_name
                    .strip_prefix(&prefix)
                    .is_some_and(|d| d.starts_with(|c: char| c.is_ascii_digit()))
        })
        .map(|r| r.tag_name.clone())
        .max()
}

/// GET a GitHub API document. GitHub refuses requests without a User-Agent,
/// and allows 60 unauthenticated requests an hour; `GITHUB_TOKEN` or
/// `GH_TOKEN` raises that limit when set.
fn github_api_get(url: &str) -> Result<Vec<u8>, DistroError> {
    let mut request = reqwest::blocking::Client::builder()
        .user_agent("rosup")
        .build()
        .map_err(RosdistroError::from)?
        .get(url)
        .header("Accept", "application/vnd.github+json");
    let token = ["GITHUB_TOKEN", "GH_TOKEN"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|t| !t.is_empty()));
    if let Some(token) = &token {
        request = request.bearer_auth(token);
    }
    let response = request.send().map_err(RosdistroError::from)?;
    let status = response.status().as_u16();
    if status == 200 {
        return Ok(response.bytes().map_err(RosdistroError::from)?.to_vec());
    }
    let limited = response
        .headers()
        .get("x-ratelimit-remaining")
        .is_some_and(|v| v == "0");
    Err(DistroError::NotAvailable(if limited || status == 429 {
        format!(
            "GitHub's API rate limit is used up, so the ros2/ros2 release list \
                 cannot be read now (HTTP {status}). Retry later{}",
            if token.is_none() {
                ", or set GITHUB_TOKEN to a GitHub token for a higher limit"
            } else {
                ""
            }
        )
    } else {
        format!("failed to read the ros2/ros2 release list from {url} (HTTP {status})")
    }))
}

/// The platform and Debian architecture an archive is for, from its name
/// without `ros2-<distro>-` and `.tar.bz2`: the last two `-` fields, e.g.
/// `jammy`/`amd64` or `ubuntu2604`/`x86_64` (normalised to
/// `resolute`/`amd64`).
fn archive_platform(stem: &str) -> Option<(String, String)> {
    let (rest, arch) = stem.rsplit_once('-')?;
    let plat = rest.rsplit_once('-').map_or(rest, |(_, p)| p);
    let arch = match arch {
        "x86_64" | "AMD64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    let plat = match plat.strip_prefix("ubuntu") {
        Some(version) => ubuntu_codename(version).unwrap_or(plat),
        None => plat,
    };
    Some((plat.to_owned(), arch.to_owned()))
}

/// Codenames of the Ubuntu releases ROS 2 archives are built for, by
/// version without the dot.
fn ubuntu_codename(version: &str) -> Option<&'static str> {
    Some(match version {
        "2004" => "focal",
        "2204" => "jammy",
        "2404" => "noble",
        "2604" => "resolute",
        _ => return None,
    })
}

fn pick_archive(
    releases: &[Release],
    distro: &str,
    platform: &Platform,
) -> Result<Asset, DistroError> {
    let tag_prefix = format!("release-{distro}-");
    let name_prefix = format!("ros2-{distro}-");
    // Final releases only: a tag is `release-<distro>-<YYYYMMDD>[-n]`; betas
    // (`release-<distro>-beta-…`) and other prereleases are skipped.
    let finals = releases.iter().filter_map(|r| {
        let date = r.tag_name.strip_prefix(&tag_prefix)?;
        (!r.prerelease && date.starts_with(|c: char| c.is_ascii_digit())).then_some((date, r))
    });
    let mut candidates: Vec<(&str, &Asset)> = Vec::new();
    let mut available = std::collections::BTreeSet::new();
    for (date, release) in finals {
        for asset in &release.assets {
            let Some((plat, arch)) = asset
                .name
                .strip_prefix(&name_prefix)
                .and_then(|n| n.strip_suffix(".tar.bz2"))
                .and_then(archive_platform)
            else {
                continue;
            };
            if plat == platform.codename && arch == platform.arch {
                candidates.push((date, asset));
            }
            available.insert(format!("{plat}-{arch}"));
        }
    }
    // Dates are YYYYMMDD, so the lexically greatest is the newest.
    candidates.sort_by(|a, b| a.0.cmp(b.0));
    if let Some((_, asset)) = candidates.last() {
        return Ok((*asset).clone());
    }
    Err(DistroError::NotAvailable(if available.is_empty() {
        format!("no binary archive of {distro} is published in the ros2/ros2 releases")
    } else {
        format!(
            "no binary archive of {distro} for {}; archives exist for: {}",
            platform,
            available.into_iter().collect::<Vec<_>>().join(", ")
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
    fn rosdep_index_lists_only_the_distros_it_fetched() {
        // A plain `rosdep update` skipped the end-of-life foxy.
        let index = fixture("rosdep/sources-cache-index");
        assert!(index_covers(&index, "humble"));
        assert!(index_covers(&index, "jazzy"));
        assert!(!index_covers(&index, "foxy"));
        assert!(!index_covers(&index, "osx-homebrew"));
    }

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
            ubuntu: true,
            family: Family::Debian,
            version: String::new(),
        }
    }

    fn releases() -> Vec<Release> {
        // A trimmed copy of the real ros2/ros2 release list (December 2026).
        serde_json::from_str(&fixture("distro/releases.json")).unwrap()
    }

    #[test]
    fn picks_newest_final_archive() {
        let releases = releases();
        let pick = |d: &str, c: &str, a: &str| pick_archive(&releases, d, &platform(c, a));
        assert_eq!(
            pick("humble", "jammy", "amd64").unwrap().name,
            "ros2-humble-20260914-linux-jammy-amd64.tar.bz2"
        );
        // Not release-jazzy-beta-20240430, whose tag sorts after the dates.
        assert_eq!(
            pick("jazzy", "noble", "arm64").unwrap().name,
            "ros2-jazzy-20260618-linux-noble-arm64.tar.bz2"
        );
    }

    #[test]
    fn newest_final_release_tag() {
        let releases = releases();
        assert_eq!(
            newest_final_tag(&releases, "jazzy").as_deref(),
            Some("release-jazzy-20260618")
        );
        assert_eq!(
            newest_final_tag(&releases, "lyrical").as_deref(),
            Some("release-lyrical-20260807")
        );
        assert_eq!(newest_final_tag(&releases, "rolling"), None);
    }

    #[test]
    fn reads_the_lyrical_archive_names() {
        let releases = releases();
        let pick = |a: &str| pick_archive(&releases, "lyrical", &platform("resolute", a));
        assert_eq!(
            pick("amd64").unwrap().name,
            "ros2-lyrical-2026-08-07-ubuntu2604-x86_64.tar.bz2"
        );
        assert_eq!(
            pick("arm64").unwrap().name,
            "ros2-lyrical-2026-08-07-ubuntu2604-aarch64.tar.bz2"
        );
    }

    #[test]
    fn detects_the_package_manager_family() {
        assert_eq!(Family::detect("ubuntu", "debian"), Family::Debian);
        assert_eq!(Family::detect("linuxmint", "ubuntu debian"), Family::Debian);
        assert_eq!(Family::detect("debian", ""), Family::Debian);
        assert_eq!(Family::detect("raspbian", "debian"), Family::Debian);
        assert_eq!(
            Family::detect("almalinux", "rhel centos fedora"),
            Family::Rhel
        );
        assert_eq!(Family::detect("rocky", "rhel centos fedora"), Family::Rhel);
        assert_eq!(Family::detect("fedora", ""), Family::Rhel);
        assert_eq!(Family::detect("arch", ""), Family::Other);
    }

    #[test]
    fn normalises_archive_platforms() {
        let p = |s: &str| archive_platform(s).unwrap();
        assert_eq!(
            p("20260914-linux-jammy-amd64"),
            ("jammy".into(), "amd64".into())
        );
        assert_eq!(
            p("2026-08-07-ubuntu2604-x86_64"),
            ("resolute".into(), "amd64".into())
        );
        assert_eq!(
            p("2026-08-07-rhel10-x86_64"),
            ("rhel10".into(), "amd64".into())
        );
        assert_eq!(
            p("2026-04-30-resolute-aarch64"),
            ("resolute".into(), "arm64".into())
        );
    }

    #[test]
    fn missing_archive_lists_available_platforms() {
        let releases = releases();
        let err = pick_archive(&releases, "humble", &platform("noble", "amd64"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("jammy-amd64, jammy-arm64"), "{err}");
        let err = pick_archive(&releases, "lyrical", &platform("noble", "amd64"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("resolute-amd64"), "{err}");
        let err = pick_archive(&releases, "iron", &platform("jammy", "amd64"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("no binary archive of iron"), "{err}");
    }
}
