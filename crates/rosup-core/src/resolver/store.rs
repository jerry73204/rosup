use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("cannot determine home directory")]
    NoHome,
    #[error("failed to create {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Global store: the shared user cache.
///
/// Root: `$ROSUP_CACHE_DIR`, else the platform cache dir + `rosup`
/// (`$XDG_CACHE_HOME/rosup` or `~/.cache/rosup` on Linux). Contains only data
/// that is safe to share between projects:
/// - `index/` — rosdistro index and distribution caches
/// - `git/`   — bare clones, `<url-hash>-<name>.git` (object store)
/// - `src/`   — detached checkouts, `<name>/<commit-sha>/`; a checkout is
///   never moved to another commit, so projects can share it
/// - `locks/` — lock files serialising work on one bare clone
#[derive(Debug, Clone)]
pub struct GlobalStore {
    pub root: PathBuf,
    /// rosdistro index cache (`index/`).
    pub cache: PathBuf,
    /// Bare clones (`git/`).
    pub git: PathBuf,
    /// Shared checkouts (`src/`).
    pub src: PathBuf,
    pub locks: PathBuf,
}

impl GlobalStore {
    /// Open the cache at its configured location, migrating the pre-cache
    /// `~/.rosup/{cache,src}` layout on first use.
    pub fn open() -> Result<Self, StoreError> {
        let store = Self::at(&Self::root_dir()?);
        if let Some(home) = dirs::home_dir() {
            store.migrate_legacy(&home.join(".rosup"));
        }
        Ok(store)
    }

    /// The configured cache root: `$ROSUP_CACHE_DIR`, else the platform
    /// cache dir + `rosup`.
    pub fn root_dir() -> Result<PathBuf, StoreError> {
        Ok(
            match std::env::var_os("ROSUP_CACHE_DIR").filter(|v| !v.is_empty()) {
                Some(dir) => PathBuf::from(dir),
                None => dirs::cache_dir().ok_or(StoreError::NoHome)?.join("rosup"),
            },
        )
    }

    /// A store rooted at `root` (no migration).
    pub fn at(root: &Path) -> Self {
        Self {
            cache: root.join("index"),
            git: root.join("git"),
            src: root.join("src"),
            locks: root.join("locks"),
            root: root.to_owned(),
        }
    }

    pub fn ensure(&self) -> Result<(), StoreError> {
        for dir in [&self.root, &self.cache, &self.git, &self.src, &self.locks] {
            create_dir(dir)?;
        }
        Ok(())
    }

    /// Path to the bare clone of `url`. `name` only makes the directory
    /// readable; the URL hash keeps forks with the same name apart.
    pub fn bare_clone(&self, url: &str, name: &str) -> PathBuf {
        bare_clone_path(&self.git, url, name)
    }

    /// Path to the shared checkout of `name` at `sha`.
    pub fn checkout(&self, name: &str, sha: &str) -> PathBuf {
        self.src.join(name).join(sha)
    }

    /// Take an exclusive lock for work on the bare clone of `url` (clone,
    /// fetch, worktree add). Released when the returned file is dropped.
    pub fn lock(&self, url: &str) -> Result<std::fs::File, StoreError> {
        create_dir(&self.locks)?;
        let path = self.locks.join(format!("{}.lock", url_hash(url)));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| StoreError::Io {
                path: path.clone(),
                source: e,
            })?;
        file.lock()
            .map_err(|e| StoreError::Io { path, source: e })?;
        Ok(file)
    }

    /// Move the old `~/.rosup/cache` (rosdistro) and `~/.rosup/src/*.git`
    /// (bare clones) into this store. Best effort: anything that cannot be
    /// moved stays where it is and is simply not used any more.
    pub fn migrate_legacy(&self, legacy: &Path) {
        if self.root.starts_with(legacy) || !legacy.is_dir() {
            return;
        }
        let old_cache = legacy.join("cache");
        if old_cache.is_dir()
            && !self.cache.exists()
            && create_dir(&self.root).is_ok()
            && std::fs::rename(&old_cache, &self.cache).is_ok()
        {
            tracing::info!("moved rosdistro cache to {}", self.cache.display());
        }
        let old_src = legacy.join("src");
        if let Ok(entries) = std::fs::read_dir(&old_src) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| n.strip_suffix(".git"))
                    .map(str::to_owned)
                else {
                    continue;
                };
                let Some(url) = git_remote_url(&path) else {
                    continue;
                };
                let dest = self.bare_clone(&url, &name);
                if !dest.exists()
                    && create_dir(&self.git).is_ok()
                    && std::fs::rename(&path, &dest).is_ok()
                {
                    tracing::info!("moved bare clone {name} to {}", dest.display());
                }
            }
        }
        // Remove the legacy directories if nothing is left in them.
        let _ = std::fs::remove_dir(&old_src);
        let _ = std::fs::remove_dir(legacy);
    }
}

/// `<git_dir>/<url-hash>-<name>.git`.
pub fn bare_clone_path(git_dir: &Path, url: &str, name: &str) -> PathBuf {
    git_dir.join(format!("{}-{name}.git", url_hash(url)))
}

/// First 12 hex digits of the SHA-256 of a normalised URL (trailing `/` and
/// `.git` ignored, so both spellings share one clone).
fn url_hash(url: &str) -> String {
    use sha2::{Digest, Sha256};
    let normalized = url.trim_end_matches('/').trim_end_matches(".git");
    Sha256::digest(normalized.as_bytes())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn git_remote_url(bare: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["config", "--get", "remote.origin.url"])
        .current_dir(bare)
        .output()
        .ok()?;
    let url = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !url.is_empty()).then_some(url)
}

/// Remove a symlink, file, or directory tree; missing paths are fine.
fn remove_path(path: &Path) -> Result<(), StoreError> {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    let result = if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    result.map_err(|e| StoreError::Io {
        path: path.to_owned(),
        source: e,
    })
}

fn create_dir(dir: &Path) -> Result<(), StoreError> {
    std::fs::create_dir_all(dir).map_err(|e| StoreError::Io {
        path: dir.to_owned(),
        source: e,
    })
}

/// Per-project store at `<project_root>/.rosup/`.
///
/// Analogous to Cargo's `target/` — owned by one project, git-ignored.
/// - `src/`     — one symlink per source dep into the shared checkouts of
///   the [`GlobalStore`] (no sources live in the project)
/// - `refs/`    — URL and ref each link was resolved from
/// - `build/`   — colcon build artifacts for the dep layer
/// - `install/` — colcon install prefix for the dep layer
#[derive(Debug, Clone)]
pub struct ProjectStore {
    pub root: PathBuf,
    pub src: PathBuf,
    pub build: PathBuf,
    pub install: PathBuf,
    /// One file per worktree recording which URL and ref it holds.
    pub refs: PathBuf,
}

impl ProjectStore {
    pub fn open(project_root: &Path) -> Self {
        let root = project_root.join(".rosup");
        Self {
            src: root.join("src"),
            build: root.join("build"),
            install: root.join("install"),
            refs: root.join("refs"),
            root,
        }
    }

    pub fn ensure(&self) -> Result<(), StoreError> {
        for dir in [&self.root, &self.src, &self.build, &self.install] {
            std::fs::create_dir_all(dir).map_err(|e| StoreError::Io {
                path: dir.clone(),
                source: e,
            })?;
        }
        Ok(())
    }

    /// Path to the worktree for a given repository name.
    pub fn worktree(&self, repo_name: &str) -> PathBuf {
        self.src.join(repo_name)
    }

    /// The `(url, ref)` recorded for a worktree, if any.
    pub fn read_ref(&self, worktree_name: &str) -> Option<(String, String)> {
        let text = std::fs::read_to_string(self.refs.join(worktree_name)).ok()?;
        let mut lines = text.lines();
        Some((lines.next()?.to_owned(), lines.next()?.to_owned()))
    }

    /// The commit a link points at, as recorded by [`ProjectStore::write_ref`].
    pub fn read_commit(&self, worktree_name: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.refs.join(worktree_name)).ok()?;
        text.lines()
            .nth(2)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
    }

    /// Record the URL, ref, and resolved commit a link was checked out from.
    pub fn write_ref(
        &self,
        worktree_name: &str,
        url: &str,
        target: &str,
        commit: &str,
    ) -> Result<(), StoreError> {
        std::fs::create_dir_all(&self.refs).map_err(|e| StoreError::Io {
            path: self.refs.clone(),
            source: e,
        })?;
        let path = self.refs.join(worktree_name);
        std::fs::write(&path, format!("{url}\n{target}\n{commit}\n"))
            .map_err(|e| StoreError::Io { path, source: e })
    }

    /// Remove a dep link (or a legacy worktree directory) and its recorded
    /// ref. Shared checkouts in the cache are left alone.
    pub fn remove_worktree(&self, worktree_name: &str) -> Result<(), StoreError> {
        remove_path(&self.worktree(worktree_name))?;
        let _ = std::fs::remove_file(self.refs.join(worktree_name));
        Ok(())
    }

    /// Point `.rosup/src/<name>` at a shared checkout, replacing whatever was
    /// there (an older link or a legacy in-project worktree).
    pub fn link(&self, name: &str, checkout: &Path) -> Result<(), StoreError> {
        create_dir(&self.src)?;
        let link = self.worktree(name);
        remove_path(&link)?;
        std::os::unix::fs::symlink(checkout, &link).map_err(|e| StoreError::Io {
            path: link.clone(),
            source: e,
        })
    }

    /// Whether `.rosup/src/<name>` is a link to an existing shared checkout.
    /// Legacy in-project worktrees (real directories) do not count.
    pub fn is_linked(&self, name: &str) -> bool {
        let link = self.worktree(name);
        std::fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) && link.exists()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn global_store_layout() {
        let tmp = TempDir::new().unwrap();
        let store = GlobalStore::at(tmp.path());
        assert_eq!(store.cache, tmp.path().join("index"));
        assert_eq!(
            store.checkout("rclcpp", "abc"),
            tmp.path().join("src/rclcpp/abc")
        );
        let bare = store.bare_clone("https://github.com/ros2/rclcpp.git", "rclcpp");
        assert!(bare.starts_with(tmp.path().join("git")));
        assert!(
            bare.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .ends_with("-rclcpp.git")
        );
    }

    #[test]
    fn bare_clone_keyed_by_url() {
        let store = GlobalStore::at(Path::new("/c"));
        let a = store.bare_clone("https://github.com/ros2/rclcpp.git", "rclcpp");
        // `.git` suffix and trailing slash do not matter …
        assert_eq!(
            a,
            store.bare_clone("https://github.com/ros2/rclcpp/", "rclcpp")
        );
        // … but a fork with the same name gets its own clone.
        assert_ne!(
            a,
            store.bare_clone("https://github.com/fork/rclcpp.git", "rclcpp")
        );
    }

    #[test]
    fn global_store_ensure_creates_dirs() {
        let tmp = TempDir::new().unwrap();
        let store = GlobalStore::at(&tmp.path().join("rosup"));
        store.ensure().unwrap();
        for dir in [&store.cache, &store.git, &store.src, &store.locks] {
            assert!(dir.is_dir());
        }
    }

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let tmp = TempDir::new().unwrap();
        let store = GlobalStore::at(tmp.path());
        let held = store.lock("https://x/a.git").unwrap();
        let path = store
            .locks
            .join(format!("{}.lock", url_hash("https://x/a.git")));
        let other = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        assert!(
            other.try_lock().is_err(),
            "second lock must fail while held"
        );
        drop(held);
        assert!(other.try_lock().is_ok());
    }

    #[test]
    fn migrates_legacy_layout() {
        let tmp = TempDir::new().unwrap();
        let legacy = tmp.path().join("home/.rosup");
        std::fs::create_dir_all(legacy.join("cache")).unwrap();
        std::fs::write(legacy.join("cache/humble-cache.yaml"), "x").unwrap();
        let bare = legacy.join("src/demo.git");
        let ok = std::process::Command::new("git")
            .args(["init", "--quiet", "--bare"])
            .arg(&bare)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        std::process::Command::new("git")
            .args(["remote", "add", "origin", "https://example.com/demo.git"])
            .current_dir(&bare)
            .status()
            .unwrap();

        let store = GlobalStore::at(&tmp.path().join("cache/rosup"));
        store.migrate_legacy(&legacy);

        assert!(store.cache.join("humble-cache.yaml").exists());
        assert!(
            store
                .bare_clone("https://example.com/demo.git", "demo")
                .join("HEAD")
                .exists()
        );
        assert!(!legacy.exists(), "emptied legacy dir is removed");
    }

    #[test]
    fn project_store_paths() {
        let tmp = TempDir::new().unwrap();
        let store = ProjectStore::open(tmp.path());
        assert_eq!(store.root, tmp.path().join(".rosup"));
        assert_eq!(store.src, tmp.path().join(".rosup/src"));
        assert_eq!(store.build, tmp.path().join(".rosup/build"));
        assert_eq!(store.install, tmp.path().join(".rosup/install"));
        assert_eq!(
            store.worktree("rclcpp"),
            tmp.path().join(".rosup/src/rclcpp")
        );
    }

    #[test]
    fn project_store_ref_roundtrip_and_remove() {
        let tmp = TempDir::new().unwrap();
        let store = ProjectStore::open(tmp.path());
        assert_eq!(store.read_ref("rclcpp"), None);

        store
            .write_ref(
                "rclcpp",
                "https://x/rclcpp-release.git",
                "release/humble/rclcpp/1-1",
                "abc123",
            )
            .unwrap();
        assert_eq!(store.read_commit("rclcpp").as_deref(), Some("abc123"));
        assert_eq!(
            store.read_ref("rclcpp"),
            Some((
                "https://x/rclcpp-release.git".to_owned(),
                "release/humble/rclcpp/1-1".to_owned()
            ))
        );

        std::fs::create_dir_all(store.worktree("rclcpp")).unwrap();
        store.remove_worktree("rclcpp").unwrap();
        assert!(!store.worktree("rclcpp").exists());
        assert_eq!(store.read_ref("rclcpp"), None);
    }

    #[test]
    fn link_replaces_legacy_dir_and_remove_keeps_checkout() {
        let tmp = TempDir::new().unwrap();
        let store = ProjectStore::open(&tmp.path().join("proj"));
        let checkout = tmp.path().join("cache/src/rclcpp/abc");
        std::fs::create_dir_all(&checkout).unwrap();

        // A legacy in-project worktree is not a link.
        std::fs::create_dir_all(store.worktree("rclcpp")).unwrap();
        assert!(!store.is_linked("rclcpp"));

        store.link("rclcpp", &checkout).unwrap();
        assert!(store.is_linked("rclcpp"));
        assert_eq!(
            std::fs::read_link(store.worktree("rclcpp")).unwrap(),
            checkout
        );

        store.remove_worktree("rclcpp").unwrap();
        assert!(!store.is_linked("rclcpp"));
        assert!(checkout.exists(), "shared checkout survives");
    }

    #[test]
    fn project_store_ensure_creates_dirs() {
        let tmp = TempDir::new().unwrap();
        let store = ProjectStore::open(tmp.path());
        store.ensure().unwrap();
        assert!(store.src.is_dir());
        assert!(store.build.is_dir());
        assert!(store.install.is_dir());
    }
}
