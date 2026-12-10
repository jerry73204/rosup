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

/// Global store at `~/.rosup/`.
///
/// Shared across all projects. Contains only data that is safe to share:
/// - `cache/` — rosdistro YAML files (download cache)
/// - `src/`   — bare git clones (object store cache)
#[derive(Debug, Clone)]
pub struct GlobalStore {
    pub root: PathBuf,
    pub cache: PathBuf,
    pub src: PathBuf,
}

impl GlobalStore {
    pub fn open() -> Result<Self, StoreError> {
        let home = dirs::home_dir().ok_or(StoreError::NoHome)?;
        let root = home.join(".rosup");
        Ok(Self {
            cache: root.join("cache"),
            src: root.join("src"),
            root,
        })
    }

    pub fn ensure(&self) -> Result<(), StoreError> {
        for dir in [&self.root, &self.cache, &self.src] {
            std::fs::create_dir_all(dir).map_err(|e| StoreError::Io {
                path: dir.clone(),
                source: e,
            })?;
        }
        Ok(())
    }

    /// Path to the bare clone for a given repository name.
    pub fn bare_clone(&self, repo_name: &str) -> PathBuf {
        self.src.join(format!("{repo_name}.git"))
    }
}

/// Per-project store at `<project_root>/.rosup/`.
///
/// Analogous to Cargo's `target/` — owned by one project, git-ignored.
/// - `src/`     — git worktrees backed by `~/.rosup/src/*.git`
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

    /// Record the URL and ref a worktree was checked out from.
    pub fn write_ref(
        &self,
        worktree_name: &str,
        url: &str,
        target: &str,
    ) -> Result<(), StoreError> {
        std::fs::create_dir_all(&self.refs).map_err(|e| StoreError::Io {
            path: self.refs.clone(),
            source: e,
        })?;
        let path = self.refs.join(worktree_name);
        std::fs::write(&path, format!("{url}\n{target}\n"))
            .map_err(|e| StoreError::Io { path, source: e })
    }

    /// Remove a worktree directory and its recorded ref.
    pub fn remove_worktree(&self, worktree_name: &str) -> Result<(), StoreError> {
        let dir = self.worktree(worktree_name);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| StoreError::Io {
                path: dir.clone(),
                source: e,
            })?;
        }
        let _ = std::fs::remove_file(self.refs.join(worktree_name));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn global_store_paths() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join(".rosup");
        let store = GlobalStore {
            cache: root.join("cache"),
            src: root.join("src"),
            root: root.clone(),
        };
        assert_eq!(store.bare_clone("rclcpp"), root.join("src/rclcpp.git"));
        assert_eq!(
            store.bare_clone("common_interfaces"),
            root.join("src/common_interfaces.git")
        );
    }

    #[test]
    fn global_store_ensure_creates_dirs() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join(".rosup");
        let store = GlobalStore {
            cache: root.join("cache"),
            src: root.join("src"),
            root,
        };
        store.ensure().unwrap();
        assert!(store.cache.is_dir());
        assert!(store.src.is_dir());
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
            )
            .unwrap();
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
    fn project_store_ensure_creates_dirs() {
        let tmp = TempDir::new().unwrap();
        let store = ProjectStore::open(tmp.path());
        store.ensure().unwrap();
        assert!(store.src.is_dir());
        assert!(store.build.is_dir());
        assert!(store.install.is_dir());
    }
}
