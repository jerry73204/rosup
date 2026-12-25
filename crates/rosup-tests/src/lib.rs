//! Shared test infrastructure for rosup integration tests.

pub mod project;
pub mod shims;

use std::path::Path;
use tempfile::TempDir;

pub use project::{PackageProject, WorkspaceProject, install_humble_cache};
pub use shims::shim_dir;

// ── ShimInvocation ────────────────────────────────────────────────────────────

/// A recorded invocation from a shim binary.
#[derive(Debug, serde::Deserialize)]
pub struct ShimInvocation {
    pub tool: String,
    pub args: Vec<String>,
    /// Selected environment variables (see `shims/src/log.rs`).
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    /// Working directory of the call, when the shim records it.
    #[serde(default)]
    pub cwd: Option<std::path::PathBuf>,
}

/// Read all shim invocations from `log_dir`, sorted by filename (time order).
pub fn shim_log(log_dir: &Path) -> Vec<ShimInvocation> {
    let mut entries: Vec<_> = std::fs::read_dir(log_dir)
        .expect("read_dir shim log")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    entries.sort_by_key(|e| e.file_name());

    entries
        .iter()
        .filter_map(|e| {
            let content = std::fs::read_to_string(e.path()).ok()?;
            serde_json::from_str(&content).ok()
        })
        .collect()
}

/// Return invocations for a specific tool.
pub fn invocations_for<'a>(log: &'a [ShimInvocation], tool: &str) -> Vec<&'a ShimInvocation> {
    log.iter().filter(|i| i.tool == tool).collect()
}

/// Assert that an invocation's args contain all of `expected` as a subsequence.
pub fn assert_args_contain(inv: &ShimInvocation, expected: &[&str]) {
    let args: Vec<&str> = inv.args.iter().map(String::as_str).collect();
    for &exp in expected {
        assert!(args.contains(&exp), "expected arg {:?} in {:?}", exp, args);
    }
}

/// Copy a directory tree.
pub fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let to = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), &to).unwrap();
        }
    }
}

/// Recorded runs of the `rosup-task-echo` build plugin: (verb, request).
pub fn echo_task_runs(log_dir: &Path) -> Vec<(String, serde_json::Value)> {
    let mut entries: Vec<_> = std::fs::read_dir(log_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("rosup-task-echo-")
        })
        .collect();
    entries.sort_by_key(|e| e.file_name());
    entries
        .iter()
        .map(|e| {
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap();
            (
                v["args"][0].as_str().unwrap_or("").to_owned(),
                v["request"].clone(),
            )
        })
        .collect()
}

// ── Fake distros ──

/// Distros that get a fake base prefix in every [`TestEnv`].
pub const FAKE_DISTROS: [&str; 3] = ["humble", "jazzy", "rolling"];

/// Write a minimal merged ament prefix for `distro` at `prefix`: one
/// package (`ros_environment`) whose `package.dsv` sets `ROS_DISTRO` and
/// adds the prefix to `AMENT_PREFIX_PATH`.
pub fn write_fake_distro(prefix: &Path, distro: &str) {
    let index = prefix.join("share/ament_index/resource_index/packages");
    std::fs::create_dir_all(&index).unwrap();
    std::fs::write(index.join("ros_environment"), "").unwrap();
    let share = prefix.join("share/ros_environment");
    std::fs::create_dir_all(&share).unwrap();
    std::fs::write(
        share.join("package.dsv"),
        format!(
            "set;ROS_DISTRO;{distro}\nset;ROS_VERSION;2\n\
             prepend-non-duplicate;AMENT_PREFIX_PATH;\n"
        ),
    )
    .unwrap();
}

// ── TestEnv ───────────────────────────────────────────────────────────────────

/// Bundles a project dir, a fake HOME, and a shim log dir for one test.
pub struct TestEnv {
    pub home: TempDir,
    pub log: TempDir,
}

impl TestEnv {
    pub fn new() -> Self {
        let env = Self {
            home: TempDir::new().expect("home tempdir"),
            log: TempDir::new().expect("log tempdir"),
        };
        for distro in FAKE_DISTROS {
            write_fake_distro(&env.distro_root().join(distro), distro);
        }
        env
    }

    /// `ROSUP_DISTRO_ROOT` of this test: fake `/opt/ros`.
    pub fn distro_root(&self) -> std::path::PathBuf {
        self.home.path().join("opt-ros")
    }

    /// Populate fake HOME with the humble rosdistro cache.
    pub fn with_cache(self) -> Self {
        install_humble_cache(self.home.path());
        self
    }

    /// Build a `rosup` Command pointing at `project_dir` with shims on PATH
    /// and HOME/SHIM_LOG_DIR configured.
    pub fn cmd(&self, project_dir: &Path) -> assert_cmd::Command {
        let shims = shim_dir();
        let original_path = std::env::var("PATH").unwrap_or_default();
        let new_path = format!("{}:{original_path}", shims.display());

        let mut cmd = assert_cmd::Command::new(shims::rosup_bin());
        cmd.current_dir(project_dir)
            .env("PATH", &new_path)
            .env("HOME", self.home.path())
            .env("ROSUP_CACHE_DIR", self.cache_dir())
            .env("ROSUP_DISTRO_ROOT", self.distro_root())
            .env("SHIM_LOG_DIR", self.log.path())
            .env("ROSUP_DATA_DIR", self.data_dir())
            .env(
                "ROSUP_ROSDEP_SYSTEM_SOURCES",
                self.home.path().join("rosdep-sources.list.d"),
            )
            // A jammy host with no ROS apt repository and no network for
            // ros2-apt-source: tests put the package under
            // `apt_source_dir()` and source files under `apt_dir()`.
            .env("ROSUP_HOST_PLATFORM", "ubuntu:jammy:amd64")
            .env("ROSUP_APT_DIR", self.apt_dir())
            .env("ROSUP_ROS_APT_SOURCE_URL", self.apt_source_dir())
            .env("ROSUP_ROS_APT_SOURCE_VERSION", "1.1.0")
            // No `git ls-remote` of ros/rosdistro: no sync tag unless a
            // test sets one.
            .env("ROSUP_ROSDISTRO_SYNC", "")
            // Packages the fake git puts in `.repos` and git repositories.
            .env(
                "FAKE_GIT_REPOS",
                project::core_fixture("fake_git/repos.json"),
            )
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("ROSDISTRO_INDEX_URL")
            .env_remove("AMENT_PREFIX_PATH")
            .env_remove("ROS_DISTRO")
            // Most fixtures are ament_cmake packages checked through the
            // colcon shim; native-engine tests pass `--native` (or remove
            // this to get the real default).
            .env("ROSUP_BUILD_ENGINE", "colcon")
            // No network: the public overlay is off unless a test points
            // this at a fixture overlay.
            .env("ROSUP_REGISTRY_OVERLAY", "false");
        cmd
    }

    /// The fake `/etc/apt` of this test (`ROSUP_APT_DIR`).
    pub fn apt_dir(&self) -> std::path::PathBuf {
        self.home.path().join("etc-apt")
    }

    /// Where this test serves `ros2-apt-source` packages from
    /// (`<dir>/1.1.0/ros2-apt-source_1.1.0.<codename>_all.deb`).
    pub fn apt_source_dir(&self) -> std::path::PathBuf {
        self.home.path().join("ros-apt-source")
    }

    /// The rosup data directory of this test (`ROSUP_DATA_DIR`).
    pub fn data_dir(&self) -> std::path::PathBuf {
        self.home.path().join("rosup-data")
    }

    /// Invocations of one shim.
    pub fn calls(&self, tool: &str) -> Vec<ShimInvocation> {
        self.log().into_iter().filter(|i| i.tool == tool).collect()
    }

    /// The shared rosup cache of this test (`ROSUP_CACHE_DIR`).
    pub fn cache_dir(&self) -> std::path::PathBuf {
        project::cache_dir(self.home.path())
    }

    pub fn log(&self) -> Vec<ShimInvocation> {
        shim_log(self.log.path())
    }

    pub fn colcon_calls(&self) -> Vec<ShimInvocation> {
        self.log()
            .into_iter()
            .filter(|i| i.tool == "colcon")
            .collect()
    }

    pub fn git_calls(&self) -> Vec<ShimInvocation> {
        self.log().into_iter().filter(|i| i.tool == "git").collect()
    }

    pub fn rosdep_calls(&self) -> Vec<ShimInvocation> {
        self.log()
            .into_iter()
            .filter(|i| i.tool == "rosdep")
            .collect()
    }

    pub fn sudo_calls(&self) -> Vec<ShimInvocation> {
        self.log()
            .into_iter()
            .filter(|i| i.tool == "sudo")
            .collect()
    }

    pub fn dpkg_query_calls(&self) -> Vec<ShimInvocation> {
        self.log()
            .into_iter()
            .filter(|i| i.tool == "dpkg-query")
            .collect()
    }

    pub fn ros2_calls(&self) -> Vec<ShimInvocation> {
        self.log()
            .into_iter()
            .filter(|i| i.tool == "ros2")
            .collect()
    }
}

impl Default for TestEnv {
    fn default() -> Self {
        Self::new()
    }
}
