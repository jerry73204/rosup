//! Locating and fetching the registry overlay.
//!
//! The overlay comes from `[resolve] registry-overlay` (a git URL, a local
//! path, or `false`), else `ROSUP_REGISTRY_OVERLAY`, else
//! [`DEFAULT_LOCATION`]. A git overlay is shallow-cloned into
//! `<cache>/registry-overlay/<hash>` and refreshed after 24 hours; a local
//! directory is read in place.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use super::{Registry, RegistryError};

/// The public overlay, maintained by the `rosup-index` GitHub
/// organisation (its mirrors are in `rosup-mirror`).
pub const DEFAULT_LOCATION: Option<&str> = Some("https://github.com/rosup-index/index.git");

const STAMP: &str = ".rosup-fetched";

/// `[resolve] registry-overlay`: a location, or `false` to disable
/// (`true` means the default).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum OverlaySetting {
    Enabled(bool),
    Location(String),
}

/// Where the overlay comes from, or `None` when disabled or unset.
pub fn location(setting: Option<&OverlaySetting>) -> Option<String> {
    match setting {
        Some(OverlaySetting::Enabled(false)) => None,
        Some(OverlaySetting::Location(loc)) => Some(loc.clone()),
        Some(OverlaySetting::Enabled(true)) | None => {
            from_env(std::env::var("ROSUP_REGISTRY_OVERLAY").ok().as_deref())
        }
    }
}

/// `ROSUP_REGISTRY_OVERLAY`: unset or empty means the default; `false`,
/// `0` or `off` disables the overlay.
fn from_env(value: Option<&str>) -> Option<String> {
    match value.filter(|v| !v.is_empty()) {
        Some("false" | "0" | "off") => None,
        Some(v) => Some(v.to_owned()),
        None => DEFAULT_LOCATION.map(str::to_owned),
    }
}

/// Open the overlay at `location`. Relative paths are taken from
/// `base_dir` (the project root). `offline` uses a cached copy only.
pub fn load(
    location: &str,
    base_dir: &Path,
    cache_root: &Path,
    offline: bool,
) -> Result<Registry, RegistryError> {
    let local = location.strip_prefix("file://").unwrap_or(location);
    let local_path = if Path::new(local).is_absolute() {
        PathBuf::from(local)
    } else {
        base_dir.join(local)
    };
    if local_path.join("config.toml").is_file() && !local_path.join(".git").exists() {
        return Registry::open(&local_path);
    }

    let dir = cache_root
        .join("registry-overlay")
        .join(crate::resolver::store::url_hash(location));
    let have_copy = dir.join("config.toml").is_file();
    if have_copy && (offline || !stale(&dir)) {
        return Registry::open(&dir);
    }
    if offline {
        return Err(RegistryError::Fetch(format!(
            "registry overlay {location} is not cached and rosup is offline"
        )));
    }
    let result = if have_copy {
        git(
            &dir,
            &["fetch", "--quiet", "--depth", "1", "origin", "HEAD"],
        )
        .and_then(|()| git(&dir, &["reset", "--quiet", "--hard", "FETCH_HEAD"]))
    } else {
        if let Some(parent) = dir.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let dest = dir.display().to_string();
        git(
            cache_root,
            &["clone", "--quiet", "--depth", "1", location, &dest],
        )
    };
    match result {
        Ok(()) => {
            let _ = std::fs::write(dir.join(STAMP), "");
            Registry::open(&dir)
        }
        Err(e) if have_copy => {
            tracing::warn!(
                "could not refresh registry overlay {location} ({e}); using the cached copy"
            );
            Registry::open(&dir)
        }
        Err(e) => Err(RegistryError::Fetch(format!(
            "could not fetch registry overlay {location}: {e}"
        ))),
    }
}

fn stale(dir: &Path) -> bool {
    std::fs::metadata(dir.join(STAMP))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_none_or(|age| age > std::time::Duration::from_secs(24 * 60 * 60))
}

fn git(cwd: &Path, args: &[&str]) -> Result<(), String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::fixture_path;

    #[test]
    fn setting_forms() {
        let s: std::collections::HashMap<String, OverlaySetting> =
            toml::from_str("a = false\nb = \"https://x/y.git\"\nc = true\n").unwrap();
        assert_eq!(location(Some(&s["a"])), None);
        assert_eq!(location(Some(&s["b"])).as_deref(), Some("https://x/y.git"));
    }

    #[test]
    fn environment_disables_or_replaces_the_default() {
        assert_eq!(from_env(Some("false")), None);
        assert_eq!(from_env(Some("off")), None);
        assert_eq!(
            from_env(Some("/srv/overlay")).as_deref(),
            Some("/srv/overlay")
        );
        assert_eq!(from_env(Some("")).as_deref(), DEFAULT_LOCATION);
        assert_eq!(from_env(None).as_deref(), DEFAULT_LOCATION);
    }

    #[test]
    fn local_directory_is_read_in_place() {
        let fixture = fixture_path("registry_overlay");
        let tmp = tempfile::TempDir::new().unwrap();
        let r = load(fixture.to_str().unwrap(), tmp.path(), tmp.path(), true).unwrap();
        assert_eq!(r.root, fixture);
        assert!(!tmp.path().join("registry-overlay").exists());
    }

    #[test]
    fn offline_without_copy_is_an_error() {
        let tmp = tempfile::TempDir::new().unwrap();
        let err = load(
            "https://example.invalid/o.git",
            tmp.path(),
            tmp.path(),
            true,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("offline"), "{err}");
    }

    #[test]
    fn git_overlay_is_cloned_and_reused() {
        let tmp = tempfile::TempDir::new().unwrap();
        let src = tmp.path().join("src");
        crate::test_helpers::copy_fixture_dir("registry_overlay", &src);
        let run = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&src)
                    .env("GIT_AUTHOR_NAME", "t")
                    .env("GIT_AUTHOR_EMAIL", "t@t")
                    .env("GIT_COMMITTER_NAME", "t")
                    .env("GIT_COMMITTER_EMAIL", "t@t")
                    .status()
                    .unwrap()
                    .success()
            );
        };
        run(&["init", "-q"]);
        run(&["add", "."]);
        run(&["commit", "-qm", "overlay"]);
        let url = format!("file://{}", src.display());
        let cache = tmp.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let r = load(&url, tmp.path(), &cache, false).unwrap();
        assert!(r.root.starts_with(cache.join("registry-overlay")));
        assert!(r.yank("humble", "foo_driver", "1.4.0").is_some());
        // Fresh copy: offline works.
        assert!(load(&url, tmp.path(), &cache, true).is_ok());
    }
}
