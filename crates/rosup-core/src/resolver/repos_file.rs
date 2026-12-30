//! Parser for vcstool `.repos` files.
//!
//! The `.repos` format is YAML with the structure:
//!
//! ```yaml
//! repositories:
//!   path/to/repo:
//!     type: git
//!     url: https://github.com/org/repo.git
//!     version: 1.5.0     # tag, branch, or commit SHA
//! ```
//!
//! Each repo may contain multiple ROS packages; `repos_scan` finds them.

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ReposFileError {
    #[error("failed to read .repos file {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse .repos file {path}: {source}")]
    Parse {
        path: String,
        #[source]
        source: serde_yaml::Error,
    },
}

/// A single repository entry from a .repos file.
#[derive(Debug, Clone)]
pub struct RepoEntry {
    /// Relative path where the repo would be cloned (e.g. "core/autoware_core").
    pub path: String,
    /// Git clone URL.
    pub url: String,
    /// Version: tag, branch, or commit SHA.
    pub version: String,
}

/// Parsed contents of a .repos file.
#[derive(Debug)]
pub struct ReposFile {
    /// Source name (from rosup.toml `[[resolve.sources]]`).
    pub name: String,
    /// All repository entries.
    pub repos: Vec<RepoEntry>,
}

// ── YAML deserialization ─────────────────────────────────────────────────────

#[derive(Deserialize)]
struct RawReposFile {
    #[serde(default, deserialize_with = "repositories_or_empty")]
    repositories: HashMap<String, RawRepoEntry>,
}

/// `repositories:` as a map, or empty: `[]`, `{}` or nothing, which vcs
/// accepts (the UR driver's `-not-released.humble.repos` is `[]`).
fn repositories_or_empty<'de, D>(d: D) -> Result<HashMap<String, RawRepoEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    match serde_yaml::Value::deserialize(d)? {
        serde_yaml::Value::Null => Ok(HashMap::new()),
        serde_yaml::Value::Sequence(s) if s.is_empty() => Ok(HashMap::new()),
        v @ serde_yaml::Value::Mapping(_) => serde_yaml::from_value(v).map_err(D::Error::custom),
        _ => Err(D::Error::custom(
            "`repositories` must be a map of path to {type, url, version}",
        )),
    }
}

#[derive(Deserialize)]
struct RawRepoEntry {
    #[serde(rename = "type")]
    _type: Option<String>,
    url: String,
    version: String,
}

impl ReposFile {
    /// Parse a .repos file from a path.
    pub fn parse(path: &Path, name: &str) -> Result<Self, ReposFileError> {
        let content = std::fs::read_to_string(path).map_err(|e| ReposFileError::Io {
            path: path.display().to_string(),
            source: e,
        })?;
        Self::parse_str(&content, name, path)
    }

    /// Parse a .repos file from a string.
    pub fn parse_str(yaml: &str, name: &str, path: &Path) -> Result<Self, ReposFileError> {
        let raw: RawReposFile = serde_yaml::from_str(yaml).map_err(|e| ReposFileError::Parse {
            path: path.display().to_string(),
            source: e,
        })?;

        let mut repos: Vec<RepoEntry> = raw
            .repositories
            .into_iter()
            .map(|(path, entry)| RepoEntry {
                path,
                url: entry.url,
                version: entry.version,
            })
            .collect();
        repos.sort_by(|a, b| a.path.cmp(&b.path));

        Ok(Self {
            name: name.to_owned(),
            repos,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const SAMPLE_REPOS: &str = r#"
repositories:
  core/autoware_msgs:
    type: git
    url: https://github.com/autowarefoundation/autoware_msgs.git
    version: 1.11.0
  core/autoware_core:
    type: git
    url: https://github.com/autowarefoundation/autoware_core.git
    version: 1.5.0
  universe/autoware_universe:
    type: git
    url: https://github.com/autowarefoundation/autoware_universe.git
    version: 0.48.0
  universe/external/muSSP:
    type: git
    url: https://github.com/tier4/muSSP.git
    version: c79e98fd5e658f4f90c06d93472faa977bc873b9
"#;

    #[test]
    fn parse_repos_file() {
        let file = ReposFile::parse_str(SAMPLE_REPOS, "autoware", &PathBuf::from("autoware.repos"))
            .unwrap();
        assert_eq!(file.name, "autoware");
        assert_eq!(file.repos.len(), 4);
    }

    #[test]
    fn an_empty_repos_file_is_accepted() {
        for yaml in [
            "repositories: []\n",
            "repositories: {}\n",
            "repositories:\n",
            "{}\n",
        ] {
            let file = ReposFile::parse_str(yaml, "x", &PathBuf::from("x.repos")).unwrap();
            assert!(file.repos.is_empty(), "{yaml}");
        }
        assert!(ReposFile::parse_str("repositories: [1]\n", "x", &PathBuf::from("x")).is_err());
    }

    #[test]
    fn repos_sorted_by_path() {
        let file =
            ReposFile::parse_str(SAMPLE_REPOS, "test", &PathBuf::from("test.repos")).unwrap();
        let paths: Vec<&str> = file.repos.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "core/autoware_core",
                "core/autoware_msgs",
                "universe/autoware_universe",
                "universe/external/muSSP",
            ]
        );
    }

    #[test]
    fn version_can_be_tag_branch_or_sha() {
        let file =
            ReposFile::parse_str(SAMPLE_REPOS, "test", &PathBuf::from("test.repos")).unwrap();
        let versions: Vec<&str> = file.repos.iter().map(|r| r.version.as_str()).collect();
        assert!(versions.contains(&"1.5.0")); // tag
        assert!(versions.contains(&"0.48.0")); // tag
        assert!(versions.contains(&"c79e98fd5e658f4f90c06d93472faa977bc873b9")); // SHA
    }
}
