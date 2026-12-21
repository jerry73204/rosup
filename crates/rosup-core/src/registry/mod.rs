//! The registry metadata overlay (`docs/dev/design/registry-overlay.md`): yanks,
//! advisories, keywords, release tag records and the source mirror pattern
//! that sit next to the existing ROS services.
//!
//! An overlay is a directory tree:
//!
//! ```text
//! config.toml                          schema version, mirror pattern
//! derived/keywords/<distro>.toml       package → keywords, categories
//! derived/advisories/*.json            imported GHSA records (OSV)
//! recorded/tags/<distro>/<repo>.toml   release tag → first-seen commit
//! curated/yanks/<distro>/<pkg>.toml    yanked versions
//! curated/advisories/*.json            ROS advisories (OSV)
//! ```
//!
//! `fetch` obtains it (a git repository or a local directory); this module
//! reads it.

pub mod checks;
pub mod fetch;
pub mod osv;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::version::Version;

/// The overlay schema this rosup reads.
pub const SCHEMA: u32 = 1;

#[derive(Debug, Error)]
pub enum RegistryError {
    #[error("failed to read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse {path}: {detail}")]
    Parse { path: PathBuf, detail: String },
    #[error("registry overlay {path} has schema {found}; this rosup reads schema {SCHEMA}")]
    Schema { path: PathBuf, found: u32 },
    #[error("{0}")]
    Fetch(String),
}

/// `config.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct IndexConfig {
    pub schema: u32,
    /// When the scheduled job last wrote the overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated: Option<String>,
    /// Mirror URL pattern for release repositories outside `ros2-gbp`, with
    /// `{host}`, `{org}` and `{repo}` placeholders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<String>,
}

/// One yanked version (`curated/yanks/<distro>/<pkg>.toml`, `[[yank]]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Yank {
    pub version: String,
    pub reason: String,
    #[serde(default)]
    pub date: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct YankFile {
    #[serde(default)]
    yank: Vec<Yank>,
}

/// Keywords and categories of one package (`derived/keywords/<distro>.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeywordEntry {
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
}

/// A release tag's first-seen commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagEntry {
    pub commit: String,
    pub seen: String,
}

/// `recorded/tags/<distro>/<repo>.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagRecord {
    pub url: String,
    #[serde(default)]
    pub tags: BTreeMap<String, TagEntry>,
}

/// An overlay on disk.
#[derive(Debug, Clone)]
pub struct Registry {
    pub root: PathBuf,
    pub config: IndexConfig,
}

impl Registry {
    /// Open the overlay at `root`, checking its schema.
    pub fn open(root: &Path) -> Result<Self, RegistryError> {
        let path = root.join("config.toml");
        let config: IndexConfig = read_toml(&path)?;
        if config.schema != SCHEMA {
            return Err(RegistryError::Schema {
                path,
                found: config.schema,
            });
        }
        Ok(Self {
            root: root.to_owned(),
            config,
        })
    }

    /// The yank of `pkg` at `version` in `distro`, if any. Debian
    /// increments are ignored (`1.4.0-1` matches a yank of `1.4.0`).
    pub fn yank(&self, distro: &str, pkg: &str, version: &str) -> Option<Yank> {
        let path = self
            .root
            .join("curated/yanks")
            .join(distro)
            .join(format!("{pkg}.toml"));
        if !path.exists() {
            return None;
        }
        let file: YankFile = match read_toml(&path) {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!("{e}");
                return None;
            }
        };
        let wanted = Version::parse(version);
        file.yank
            .into_iter()
            .find(|y| Version::parse(&y.version) == wanted)
    }

    /// Keywords of every package of `distro`.
    pub fn keywords(&self, distro: &str) -> HashMap<String, KeywordEntry> {
        let path = self
            .root
            .join("derived/keywords")
            .join(format!("{distro}.toml"));
        if !path.exists() {
            return HashMap::new();
        }
        read_toml(&path).unwrap_or_else(|e| {
            tracing::warn!("{e}");
            HashMap::new()
        })
    }

    /// The tag record of release repository `repo` in `distro`.
    pub fn tag_record(&self, distro: &str, repo: &str) -> Option<TagRecord> {
        let path = tag_record_path(&self.root, distro, repo);
        if !path.exists() {
            return None;
        }
        read_toml(&path).map_err(|e| tracing::warn!("{e}")).ok()
    }

    /// Every advisory: curated ROS ones, then imported GHSA ones.
    pub fn advisories(&self) -> Vec<osv::Advisory> {
        let mut out = Vec::new();
        for dir in ["curated/advisories", "derived/advisories"] {
            let mut files: Vec<PathBuf> = std::fs::read_dir(self.root.join(dir))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "json"))
                .collect();
            files.sort();
            for path in files {
                match std::fs::read_to_string(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
                {
                    Ok(adv) => out.push(adv),
                    Err(e) => tracing::warn!("skipping {}: {e}", path.display()),
                }
            }
        }
        out
    }

    /// The mirror URL of a release repository, from the `mirror` pattern.
    /// `None` without a pattern, for `ros2-gbp` repositories, and for URLs
    /// that are not `https://<host>/<org>/<repo>`.
    pub fn mirror_url(&self, upstream: &str) -> Option<String> {
        let pattern = self.config.mirror.as_deref()?;
        mirror_url(pattern, upstream)
    }
}

/// `recorded/tags/<distro>/<repo>.toml` under `root`.
pub fn tag_record_path(root: &Path, distro: &str, repo: &str) -> PathBuf {
    root.join("recorded/tags")
        .join(distro)
        .join(format!("{repo}.toml"))
}

/// `(host, org, repo)` of `https://<host>/<org>/<repo>[.git]`.
pub fn split_repo_url(url: &str) -> Option<(String, String, String)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = rest.split('/');
    let host = parts.next()?.to_lowercase();
    let org = parts.next()?.to_owned();
    let repo = parts.next()?.to_owned();
    if parts.next().is_some() || org.is_empty() || repo.is_empty() {
        return None;
    }
    Some((host, org, repo))
}

/// Whether a release repository lives in the `ros2-gbp` organisation.
pub fn is_ros2_gbp(url: &str) -> bool {
    split_repo_url(url)
        .is_some_and(|(host, org, _)| host == "github.com" && org.eq_ignore_ascii_case("ros2-gbp"))
}

/// Expand a mirror pattern for `upstream` (see `Registry::mirror_url`).
pub fn mirror_url(pattern: &str, upstream: &str) -> Option<String> {
    if is_ros2_gbp(upstream) {
        return None;
    }
    let (host, org, repo) = split_repo_url(upstream)?;
    Some(
        pattern
            .replace("{host}", &host)
            .replace("{org}", &org)
            .replace("{repo}", &repo),
    )
}

/// Name of a mirror repository: `<host>--<org>--<repo>`.
pub fn mirror_name(upstream: &str) -> Option<String> {
    let (host, org, repo) = split_repo_url(upstream)?;
    Some(format!("{host}--{org}--{repo}"))
}

pub(crate) fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, RegistryError> {
    let text = std::fs::read_to_string(path).map_err(|source| RegistryError::Read {
        path: path.to_owned(),
        source,
    })?;
    toml::from_str(&text).map_err(|e| RegistryError::Parse {
        path: path.to_owned(),
        detail: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::fixture_path;

    fn overlay() -> Registry {
        Registry::open(&fixture_path("registry_overlay")).unwrap()
    }

    #[test]
    fn reads_config() {
        let r = overlay();
        assert_eq!(r.config.schema, 1);
        assert!(r.config.mirror.as_deref().unwrap().contains("{repo}"));
    }

    #[test]
    fn unknown_schema_is_an_error() {
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::write(tmp.path().join("config.toml"), "schema = 7\n").unwrap();
        let err = Registry::open(tmp.path()).unwrap_err().to_string();
        assert!(err.contains("schema 7"), "{err}");
    }

    #[test]
    fn yanks_match_ignoring_debian_increment() {
        let r = overlay();
        let y = r.yank("humble", "foo_driver", "1.4.0-1").unwrap();
        assert!(y.reason.contains("calibration"));
        assert!(r.yank("humble", "foo_driver", "1.4.1-1").is_none());
        assert!(r.yank("jazzy", "foo_driver", "1.4.0-1").is_none());
        assert!(r.yank("humble", "other", "1.4.0").is_none());
    }

    #[test]
    fn keywords_and_tags() {
        let r = overlay();
        let k = r.keywords("humble");
        assert_eq!(k["foo_driver"].keywords, vec!["lidar", "driver"]);
        assert!(r.keywords("nodistro").is_empty());
        let t = r.tag_record("humble", "foo_driver").unwrap();
        assert_eq!(
            t.tags["release/humble/foo_driver/1.4.1-1"].commit,
            "1111111111111111111111111111111111111111"
        );
    }

    #[test]
    fn advisories_from_both_dirs() {
        let ids: Vec<String> = overlay().advisories().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, vec!["ROS-2026-0001", "GHSA-xxxx-yyyy-zzzz"]);
    }

    #[test]
    fn mirror_urls() {
        let p = "https://github.com/rosup-mirror/{host}--{org}--{repo}.git";
        assert_eq!(
            mirror_url(p, "https://github.com/acme/foo-release.git").as_deref(),
            Some("https://github.com/rosup-mirror/github.com--acme--foo-release.git")
        );
        assert_eq!(
            mirror_url(p, "https://github.com/ros2-gbp/rclcpp-release.git"),
            None
        );
        assert_eq!(mirror_url(p, "git@github.com:acme/x.git"), None);
        assert_eq!(
            mirror_name("https://bitbucket.org/acme/x-release").as_deref(),
            Some("bitbucket.org--acme--x-release")
        );
    }
}
