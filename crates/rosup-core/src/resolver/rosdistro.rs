use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Age after which the cache is considered stale and should be refreshed.
const CACHE_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60); // 24 h

/// Distribution cache URL of the default (public) rosdistro index. Equal to
/// the `distribution_cache` entries of [`DEFAULT_INDEX_URL`], so the default
/// index itself never needs to be downloaded.
const CACHE_URL_TEMPLATE: &str = "https://repo.ros2.org/rosdistro_cache/{distro}-cache.yaml.gz";

/// The public rosdistro index (REP-153 format, version 4).
pub const DEFAULT_INDEX_URL: &str =
    "https://raw.githubusercontent.com/ros/rosdistro/master/index-v4.yaml";

#[derive(Debug, Error)]
pub enum RosdistroError {
    #[error("network error fetching rosdistro data: {0}")]
    Network(#[from] reqwest::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to decompress cache: {0}")]
    Decompress(std::io::Error),
    #[error("failed to parse rosdistro YAML: {0}")]
    Parse(#[from] serde_yaml::Error),
    #[error("distro \"{0}\" not found in rosdistro index (HTTP {1})")]
    DistroNotFound(String, u16),
    #[error("no cached rosdistro index for \"{0}\" and --offline forbids fetching it")]
    OfflineNoCache(String),
    #[error("failed to fetch rosdistro index {0} (HTTP {1})")]
    IndexFetch(String, u16),
    #[error("distro \"{distro}\" is not listed in rosdistro index {index}")]
    DistroNotInIndex { distro: String, index: String },
    #[error("distro \"{distro}\" in rosdistro index {index} has no distribution_cache")]
    NoDistributionCache { distro: String, index: String },
}

/// Source repository information for a ROS package.
#[derive(Debug, Clone)]
pub struct PackageSource {
    /// Repository name in rosdistro.
    pub repo: String,
    /// Git clone URL of the development repository (`source.url`).
    pub url: String,
    /// Development branch (`source.version`).
    pub branch: String,
    /// The release of this repository in the distro, if any.
    pub release: Option<ReleaseSource>,
}

/// The `release` section of a rosdistro repository entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseSource {
    /// Release (bloom "gbp") repository URL.
    pub url: String,
    /// Tag template, e.g. `release/humble/{package}/{version}`.
    pub tag_template: String,
    /// Released version including the Debian increment, e.g. `16.0.18-1`.
    pub version: String,
}

impl ReleaseSource {
    /// The release tag for `package`, or `None` when the template has
    /// placeholders other than `{package}` and `{version}`.
    pub fn tag_for(&self, package: &str) -> Option<String> {
        self.tag_for_version(package, &self.version)
    }

    /// The release tag for `package` at `version` (with its Debian
    /// increment, e.g. `16.0.18-1`).
    pub fn tag_for_version(&self, package: &str, version: &str) -> Option<String> {
        let tag = self
            .tag_template
            .replace("{package}", package)
            .replace("{version}", version);
        (!tag.contains('{')).then_some(tag)
    }
}

/// Which rosdistro index to use: `[resolve] index`, then the
/// `ROSDISTRO_INDEX_URL` environment variable. `None` means the default
/// public index.
pub fn configured_index(config_index: Option<&str>) -> Option<String> {
    config_index
        .map(str::to_owned)
        .or_else(|| std::env::var("ROSDISTRO_INDEX_URL").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s != DEFAULT_INDEX_URL)
}

/// In-memory rosdistro distribution cache.
///
/// Maps package names to their source repository information.
#[derive(Debug)]
pub struct DistroCache {
    /// package_name → PackageSource
    index: HashMap<String, PackageSource>,
    /// package_name → released `package.xml` (`release_package_xmls`).
    package_xmls: HashMap<String, String>,
}

impl DistroCache {
    /// Load from a pre-parsed index (used in tests).
    pub fn from_index(index: HashMap<String, PackageSource>) -> Self {
        Self {
            index,
            package_xmls: HashMap::new(),
        }
    }

    /// Build, run and export dependencies of the released version of `pkg`
    /// (its `package.xml` in the cache; test and doc dependencies left
    /// out), or `None` when the cache has no `package.xml` for it.
    pub fn release_deps(&self, pkg: &str) -> Option<Vec<String>> {
        package_deps(self.package_xmls.get(pkg)?)
    }

    /// Load the cache from disk (or download it if missing/stale), using the
    /// index from `ROSDISTRO_INDEX_URL` or the default public index.
    pub fn load(
        cache_dir: &Path,
        distro: &str,
        force_refresh: bool,
    ) -> Result<Self, RosdistroError> {
        let index = configured_index(None);
        Self::load_with(cache_dir, distro, index.as_deref(), force_refresh, false)
    }

    /// Load the distribution cache of `distro`.
    ///
    /// - `index`: a custom rosdistro `index.yaml` (URL, `file://` URL, or
    ///   path); `None` uses the default public index. Each custom index gets
    ///   its own cache subdirectory.
    /// - `offline`: never touch the network — a stale cache is used as-is and
    ///   a missing cache is an error.
    pub fn load_with(
        cache_dir: &Path,
        distro: &str,
        index: Option<&str>,
        force_refresh: bool,
        offline: bool,
    ) -> Result<Self, RosdistroError> {
        let dir = index_cache_dir(cache_dir, index);
        let cache_path = dir.join(format!("{distro}-cache.yaml"));
        let ts_path = dir.join(format!("{distro}-cache.timestamp"));

        let needs_refresh = if offline {
            if !cache_path.exists() {
                return Err(RosdistroError::OfflineNoCache(distro.to_owned()));
            }
            false
        } else {
            force_refresh || !cache_path.exists() || is_stale(&ts_path)
        };

        if needs_refresh {
            tracing::info!("fetching rosdistro cache for {distro}");
            std::fs::create_dir_all(&dir)?;
            if let Some(index) = index {
                std::fs::write(dir.join("index.url"), index)?;
            }
            let location = cache_location(distro, index)?;
            fetch_and_store(distro, &location, &cache_path, &ts_path)?;
        }

        let content = std::fs::read_to_string(&cache_path)?;
        let mut raw: RawDistroCache = serde_yaml::from_str(&content)?;
        let package_xmls = std::mem::take(&mut raw.release_package_xmls);
        Ok(Self {
            index: build_index(raw),
            package_xmls,
        })
    }

    /// Parse a distribution cache file (`<distro>-cache.yaml`).
    pub fn from_file(path: &Path) -> Result<Self, RosdistroError> {
        let content = std::fs::read_to_string(path)?;
        let mut raw: RawDistroCache = serde_yaml::from_str(&content)?;
        let package_xmls = std::mem::take(&mut raw.release_package_xmls);
        Ok(Self {
            index: build_index(raw),
            package_xmls,
        })
    }

    /// The released `package.xml` of `pkg`, if the cache has it.
    pub fn package_xml(&self, pkg: &str) -> Option<&str> {
        self.package_xmls.get(pkg).map(String::as_str)
    }

    /// Every released repository: name, release, and its packages (sorted
    /// by repository name).
    pub fn release_repos(&self) -> Vec<(String, ReleaseSource, Vec<String>)> {
        let mut repos: std::collections::BTreeMap<String, (ReleaseSource, Vec<String>)> =
            std::collections::BTreeMap::new();
        for (pkg, src) in &self.index {
            if let Some(rel) = &src.release {
                repos
                    .entry(src.repo.clone())
                    .or_insert_with(|| (rel.clone(), Vec::new()))
                    .1
                    .push(pkg.clone());
            }
        }
        repos
            .into_iter()
            .map(|(name, (rel, mut pkgs))| {
                pkgs.sort();
                (name, rel, pkgs)
            })
            .collect()
    }

    /// Look up the source information for a package name.
    pub fn lookup(&self, pkg_name: &str) -> Option<&PackageSource> {
        self.index.get(pkg_name)
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// All package names in the cache.
    pub fn all_packages(&self) -> Vec<String> {
        self.index.keys().cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Search for packages whose names contain `query` (case-insensitive).
    ///
    /// Returns up to `limit` results sorted alphabetically by package name.
    pub fn search(&self, query: &str, limit: usize) -> Vec<(&str, &PackageSource)> {
        self.search_with(query, &std::collections::HashSet::new(), limit)
    }

    /// `search`, also returning the packages in `also` (for example those
    /// whose registry-overlay keywords match).
    pub fn search_with(
        &self,
        query: &str,
        also: &std::collections::HashSet<String>,
        limit: usize,
    ) -> Vec<(&str, &PackageSource)> {
        let query_lower = query.to_lowercase();
        let mut results: Vec<(&str, &PackageSource)> = self
            .index
            .iter()
            .filter(|(name, _)| name.to_lowercase().contains(&query_lower) || also.contains(*name))
            .map(|(name, src)| (name.as_str(), src))
            .collect();
        results.sort_by_key(|(name, _)| *name);
        if limit > 0 {
            results.truncate(limit);
        }
        results
    }
}

// ── index and cache fetch ─────────────────────────────────────────────────────

/// Cache directory for an index: `cache_dir` itself for the default index,
/// `cache_dir/index-<hash>/` for a custom one.
pub(crate) fn index_cache_dir(cache_dir: &Path, index: Option<&str>) -> PathBuf {
    match index {
        None => cache_dir.to_owned(),
        Some(index) => {
            let digest = Sha256::digest(index.as_bytes());
            let short: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
            cache_dir.join(format!("index-{short}"))
        }
    }
}

/// Where the distribution cache of `distro` lives: the default URL, or the
/// `distribution_cache` entry of the custom index (relative entries are
/// resolved against the index location).
fn cache_location(distro: &str, index: Option<&str>) -> Result<String, RosdistroError> {
    let Some(index) = index else {
        return Ok(CACHE_URL_TEMPLATE.replace("{distro}", distro));
    };
    let bytes = read_location(index).map_err(|e| match e {
        RosdistroError::DistroNotFound(_, code) => RosdistroError::IndexFetch(index.into(), code),
        other => other,
    })?;
    let raw: RawIndex = serde_yaml::from_slice(&bytes)?;
    let entry = raw
        .distributions
        .get(distro)
        .ok_or_else(|| RosdistroError::DistroNotInIndex {
            distro: distro.to_owned(),
            index: index.to_owned(),
        })?;
    let cache =
        entry
            .distribution_cache
            .as_deref()
            .ok_or_else(|| RosdistroError::NoDistributionCache {
                distro: distro.to_owned(),
                index: index.to_owned(),
            })?;
    Ok(resolve_relative(index, cache))
}

/// Resolve `target` against the location of `base` unless it is absolute
/// (a URL with a scheme or an absolute path).
fn resolve_relative(base: &str, target: &str) -> String {
    if target.contains("://") || Path::new(target).is_absolute() {
        return target.to_owned();
    }
    match base.rfind('/') {
        Some(i) => format!("{}/{target}", &base[..i]),
        None => target.to_owned(),
    }
}

/// Read a URL (`http(s)://`), `file://` URL, or local path.
/// Overrides [`latest_sync_tag`] (tests): the tag to report.
pub const SYNC_TAG_ENV: &str = "ROSUP_ROSDISTRO_SYNC";

/// The newest sync tag of `distro` in `ros/rosdistro` (`<distro>/<date>`;
/// the same name as the sync's apt snapshot), from `git ls-remote` (no API
/// rate limit). `None` when it cannot be read.
pub fn latest_sync_tag(distro: &str) -> Option<String> {
    if let Ok(tag) = std::env::var(SYNC_TAG_ENV) {
        return (!tag.is_empty()).then_some(tag);
    }
    let out = std::process::Command::new("git")
        .args([
            "ls-remote",
            "--tags",
            "https://github.com/ros/rosdistro.git",
            &format!("refs/tags/{distro}/*"),
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .filter_map(|r| r.strip_prefix("refs/tags/"))
        .filter(|t| !t.ends_with("^{}"))
        .map(str::to_owned)
        .max()
}

pub(crate) fn read_location(location: &str) -> Result<Vec<u8>, RosdistroError> {
    if location.starts_with("http://") || location.starts_with("https://") {
        let response = reqwest::blocking::get(location)?;
        let status = response.status();
        if !status.is_success() {
            return Err(RosdistroError::DistroNotFound(
                location.to_owned(),
                status.as_u16(),
            ));
        }
        return Ok(response.bytes()?.to_vec());
    }
    let path = location.strip_prefix("file://").unwrap_or(location);
    Ok(std::fs::read(path)?)
}

fn fetch_and_store(
    distro: &str,
    location: &str,
    cache_path: &Path,
    ts_path: &Path,
) -> Result<(), RosdistroError> {
    let bytes = read_location(location).map_err(|e| match e {
        RosdistroError::DistroNotFound(_, code) => {
            RosdistroError::DistroNotFound(distro.to_owned(), code)
        }
        other => other,
    })?;

    let yaml = if location.ends_with(".gz") {
        let mut decoder = GzDecoder::new(bytes.as_slice());
        let mut yaml = String::new();
        decoder
            .read_to_string(&mut yaml)
            .map_err(RosdistroError::Decompress)?;
        yaml
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };

    std::fs::write(cache_path, &yaml)?;

    // Write current timestamp (seconds since epoch).
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    std::fs::write(ts_path, ts.to_string())?;

    tracing::info!("rosdistro cache saved to {}", cache_path.display());
    Ok(())
}

pub(crate) fn is_stale(ts_path: &Path) -> bool {
    let Ok(content) = std::fs::read_to_string(ts_path) else {
        return true;
    };
    let Ok(ts) = content.trim().parse::<u64>() else {
        return true;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    now.saturating_sub(ts) > CACHE_MAX_AGE.as_secs()
}

// ── YAML serde types ──────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct RawIndex {
    #[serde(default)]
    distributions: HashMap<String, RawIndexDistribution>,
}

#[derive(Debug, Deserialize)]
struct RawIndexDistribution {
    distribution_cache: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawDistroCache {
    distribution_file: Vec<RawDistroFile>,
    #[serde(default)]
    release_package_xmls: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct RawDistroFile {
    repositories: HashMap<String, RawRepo>,
}

#[derive(Debug, Deserialize)]
struct RawRepo {
    source: Option<RawSource>,
    release: Option<RawRelease>,
}

#[derive(Debug, Deserialize)]
struct RawSource {
    #[serde(rename = "type")]
    kind: Option<String>,
    url: String,
    version: String,
}

#[derive(Debug, Deserialize)]
struct RawRelease {
    packages: Option<Vec<String>>,
    url: Option<String>,
    version: Option<String>,
    tags: Option<RawReleaseTags>,
}

#[derive(Debug, Deserialize)]
struct RawReleaseTags {
    release: Option<String>,
}

// ── index building ────────────────────────────────────────────────────────────

fn build_index(raw: RawDistroCache) -> HashMap<String, PackageSource> {
    let mut index = HashMap::new();
    let Some(distro_file) = raw.distribution_file.into_iter().next() else {
        return index;
    };

    for (repo_name, repo) in distro_file.repositories {
        let Some(src) = repo.source else { continue };
        // Only git repos are supported for source pull.
        if src.kind.as_deref() != Some("git") && src.kind.is_some() {
            continue;
        }

        let release = repo.release.as_ref().and_then(|r| {
            Some(ReleaseSource {
                url: r.url.clone()?,
                tag_template: r.tags.as_ref()?.release.clone()?,
                version: r.version.clone()?,
            })
        });

        // Enumerate packages from release.packages; fall back to repo_name.
        let package_names: Vec<String> = repo
            .release
            .and_then(|r| r.packages)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec![repo_name.clone()]);

        for pkg in package_names {
            let entry = PackageSource {
                repo: repo_name.clone(),
                url: src.url.clone(),
                branch: src.version.clone(),
                release: release.clone(),
            };
            index.insert(pkg, entry);
        }
    }

    index
}

// ── tests ─────────────────────────────────────────────────────────────────────

/// The dependencies a package needs to build and run (build, buildtool,
/// export and exec, no test dependencies), from its `package.xml` text,
/// conditions evaluated.
pub fn package_deps(xml: &str) -> Option<Vec<String>> {
    let m = crate::package_xml::parse_str(xml, Path::new("package.xml")).ok()?;

    let d = &m.deps;
    let mut out: Vec<String> = d
        .depend
        .iter()
        .chain(&d.build_depend)
        .chain(&d.build_export_depend)
        .chain(&d.buildtool_depend)
        .chain(&d.buildtool_export_depend)
        .chain(&d.exec_depend)
        .map(|x| x.name.clone())
        .collect();
    out.sort();
    out.dedup();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::fixture_path;

    fn load_fixture() -> DistroCache {
        let content =
            std::fs::read_to_string(fixture_path("rosdistro/humble-cache-sample.yaml")).unwrap();
        let mut raw: RawDistroCache = serde_yaml::from_str(&content).unwrap();
        let package_xmls = std::mem::take(&mut raw.release_package_xmls);
        DistroCache {
            index: build_index(raw),
            package_xmls,
        }
    }

    #[test]
    fn parses_release_section() {
        let cache = load_fixture();
        let rel = cache
            .lookup("rclcpp_action")
            .unwrap()
            .release
            .clone()
            .unwrap();
        assert_eq!(rel.url, "https://github.com/ros2-gbp/rclcpp-release.git");
        assert_eq!(rel.version, "16.0.18-1");
        assert_eq!(
            rel.tag_for("rclcpp_action").as_deref(),
            Some("release/humble/rclcpp_action/16.0.18-1")
        );
    }

    #[test]
    fn release_deps_from_package_xmls() {
        let cache = load_fixture();
        assert_eq!(cache.release_deps("rclcpp_action").unwrap(), vec!["rclcpp"]);
        assert!(cache.release_deps("std_msgs").unwrap().is_empty());
        assert!(cache.release_deps("solo_pkg").is_none());
        let rel = cache.lookup("std_msgs").unwrap().release.as_ref().unwrap();
        assert_eq!(
            rel.tag_for_version("std_msgs", "4.2.3-1").unwrap(),
            "release/humble/std_msgs/4.2.3-1"
        );
    }

    #[test]
    fn release_tag_without_package_placeholder() {
        let cache = load_fixture();
        let rel = cache.lookup("solo_pkg").unwrap().release.clone().unwrap();
        assert_eq!(
            rel.tag_for("solo_pkg").as_deref(),
            Some("release/humble/1.0.0-1")
        );
    }

    #[test]
    fn release_tag_with_unknown_placeholder_is_rejected() {
        let rel = ReleaseSource {
            url: "u".into(),
            tag_template: "release/{distro}/{package}".into(),
            version: "1.0.0-1".into(),
        };
        assert_eq!(rel.tag_for("p"), None);
    }

    #[test]
    fn repo_without_release_has_no_release_source() {
        let cache = load_fixture();
        let src = cache.lookup("dev_only_pkg").unwrap();
        assert!(src.release.is_none());
        assert_eq!(src.branch, "rolling");
    }

    #[test]
    fn configured_index_prefers_config_and_ignores_default() {
        assert_eq!(
            configured_index(Some("https://example.com/index.yaml")).as_deref(),
            Some("https://example.com/index.yaml")
        );
        assert_eq!(configured_index(Some(DEFAULT_INDEX_URL)), None);
        assert_eq!(configured_index(Some("  ")), None);
    }

    #[test]
    fn relative_cache_location_resolved_against_index() {
        assert_eq!(
            resolve_relative("https://x.org/rosdistro/index.yaml", "humble-cache.yaml.gz"),
            "https://x.org/rosdistro/humble-cache.yaml.gz"
        );
        assert_eq!(
            resolve_relative("/srv/rosdistro/index.yaml", "humble/cache.yaml"),
            "/srv/rosdistro/humble/cache.yaml"
        );
        assert_eq!(
            resolve_relative("/srv/index.yaml", "https://cdn.org/c.yaml.gz"),
            "https://cdn.org/c.yaml.gz"
        );
        assert_eq!(
            resolve_relative("https://x.org/index.yaml", "/abs/c.yaml"),
            "/abs/c.yaml"
        );
    }

    #[test]
    fn loads_cache_through_private_index() {
        let tmp = tempfile::TempDir::new().unwrap();
        let index = fixture_path("rosdistro/private-index/index.yaml");
        let index = index.to_str().unwrap();

        let cache = DistroCache::load_with(tmp.path(), "humble", Some(index), false, false)
            .expect("load via private index");
        let src = cache.lookup("private_pkg").unwrap();
        assert_eq!(src.release.as_ref().unwrap().version, "2.1.0-3");

        // Cached under a per-index directory, not the default cache files.
        assert!(!tmp.path().join("humble-cache.yaml").exists());
        let dir = index_cache_dir(tmp.path(), Some(index));
        assert!(dir.join("humble-cache.yaml").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("index.url")).unwrap(),
            index
        );

        // A second, offline load reuses it.
        DistroCache::load_with(tmp.path(), "humble", Some(index), false, true).unwrap();
    }

    #[test]
    fn private_index_errors() {
        let tmp = tempfile::TempDir::new().unwrap();
        let index = fixture_path("rosdistro/private-index/index.yaml");
        let index = index.to_str().unwrap();

        let err =
            DistroCache::load_with(tmp.path(), "jazzy", Some(index), false, false).unwrap_err();
        assert!(
            matches!(err, RosdistroError::DistroNotInIndex { .. }),
            "{err}"
        );

        let err =
            DistroCache::load_with(tmp.path(), "noetic", Some(index), false, false).unwrap_err();
        assert!(
            matches!(err, RosdistroError::NoDistributionCache { .. }),
            "{err}"
        );

        let err =
            DistroCache::load_with(tmp.path(), "humble", Some(index), false, true).unwrap_err();
        assert!(matches!(err, RosdistroError::OfflineNoCache(_)), "{err}");
    }

    #[test]
    fn indexes_single_package_repo() {
        let cache = load_fixture();
        let src = cache.lookup("solo_pkg").unwrap();
        assert_eq!(src.url, "https://github.com/example/solo_pkg.git");
        assert_eq!(src.branch, "main");
        assert_eq!(src.repo, "solo_pkg");
    }

    #[test]
    fn indexes_multi_package_repo() {
        let cache = load_fixture();
        for pkg in &["sensor_msgs", "std_msgs", "geometry_msgs"] {
            let src = cache.lookup(pkg).unwrap();
            assert_eq!(src.url, "https://github.com/ros2/common_interfaces.git");
            assert_eq!(src.repo, "common_interfaces");
        }
    }

    #[test]
    fn rclcpp_repo_includes_sub_packages() {
        let cache = load_fixture();
        let rclcpp = cache.lookup("rclcpp").unwrap();
        assert!(rclcpp.url.contains("rclcpp"));
        let action = cache.lookup("rclcpp_action").unwrap();
        assert_eq!(action.url, rclcpp.url);
    }

    #[test]
    fn unknown_package_returns_none() {
        let cache = load_fixture();
        assert!(cache.lookup("totally_unknown_pkg").is_none());
    }

    #[test]
    fn skips_non_git_repos() {
        let cache = load_fixture();
        // The fixture includes a non-git entry that should be skipped.
        assert!(cache.lookup("svn_pkg").is_none());
    }

    #[test]
    fn search_returns_matches() {
        let cache = load_fixture();
        let results = cache.search("rclcpp", 10);
        let names: Vec<&str> = results.iter().map(|(n, _)| *n).collect();
        assert!(names.contains(&"rclcpp"));
        assert!(names.contains(&"rclcpp_action"));
        assert!(names.contains(&"rclcpp_components"));
        assert!(names.contains(&"rclcpp_lifecycle"));
    }

    #[test]
    fn search_is_case_insensitive() {
        let cache = load_fixture();
        let lower = cache.search("rclcpp", 10);
        let upper = cache.search("RCLCPP", 10);
        assert_eq!(lower.len(), upper.len());
    }

    #[test]
    fn search_respects_limit() {
        let cache = load_fixture();
        let results = cache.search("rclcpp", 2);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn search_no_matches() {
        let cache = load_fixture();
        let results = cache.search("totally_unknown_xyz", 10);
        assert!(results.is_empty());
    }

    #[test]
    fn search_results_sorted() {
        let cache = load_fixture();
        let results = cache.search("rclcpp", 10);
        let names: Vec<&str> = results.iter().map(|(n, _)| *n).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }
}
