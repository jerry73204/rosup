//! Build task trait and built-in implementations.
//!
//! Every package type (ament_cmake, ament_python, cmake, etc.) implements
//! the `BuildTask` trait. Built-in tasks are compiled into rosup; external
//! tasks are loaded via subprocess or PyO3.

pub mod ament_cmake;
pub mod ament_python;
pub mod colcon_fallback;
pub mod output;
#[cfg(feature = "pyo3")]
pub mod pyo3_bridge;
pub mod subprocess;

use std::collections::HashMap;
use std::path::PathBuf;

use thiserror::Error;

#[cfg(feature = "pyo3")]
const PLUGIN_HINT: &str = ", no colcon plugin for it, and no `colcon` on PATH to fall back to";
#[cfg(not(feature = "pyo3"))]
const PLUGIN_HINT: &str = " and no `colcon` on PATH to fall back to";

#[derive(Debug, Error)]
pub enum TaskError {
    #[error("command `{cmd}` failed with exit code {code}")]
    CommandFailed { cmd: String, code: i32 },
    #[error("failed to run `{cmd}`: {source}")]
    Io {
        cmd: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{0}")]
    Other(String),
    #[error(
        "no build task for build type `{0}`: not built in, no `rosup-task-{0}` on PATH{PLUGIN_HINT}"
    )]
    Unsupported(String),
}

/// Context passed to a build task.
#[derive(Debug)]
pub struct BuildContext {
    /// Package name.
    pub pkg_name: String,
    /// Absolute path to the package source directory.
    pub source_path: PathBuf,
    /// Per-package build directory (e.g. `build/<name>`).
    pub build_base: PathBuf,
    /// Per-package install directory (e.g. `install/<name>`).
    pub install_base: PathBuf,
    /// Use symlinks instead of copies where possible.
    pub symlink_install: bool,
    /// Additional CMake arguments.
    pub cmake_args: Vec<String>,
    /// Arguments for cargo (Rust packages only; empty for others).
    pub cargo_args: Vec<String>,
    /// Root of the workspace the package belongs to.
    pub workspace_root: Option<PathBuf>,
    /// Maximum parallel jobs (for `cmake --build --parallel`).
    pub parallel_jobs: Option<usize>,
    /// Install paths of resolved dependencies, keyed by dep name.
    /// Used to build CMAKE_PREFIX_PATH.
    pub dep_install_paths: Vec<PathBuf>,
    /// Environment variables to pass to subprocesses.
    pub env: HashMap<String, String>,
    /// Python version for PYTHONPATH hooks (e.g. "3.10"). None for non-Python packages.
    pub python_version: Option<String>,
    /// Runtime dependency names (for colcon-core/packages file).
    pub runtime_deps: Vec<String>,
}

/// The task for a build type: built-in (`ament_cmake`, `cmake`,
/// `ament_python`), else a `rosup-task-<type>` executable on `path_var`,
/// else (with the `pyo3` feature) the colcon plugin of that type, else
/// `colcon build --packages-select` of the package when colcon is on
/// `path_var` (`colcon_fallback`).
pub fn for_build_type(
    build_type: &str,
    path_var: Option<&str>,
) -> Result<Box<dyn BuildTask>, TaskError> {
    match build_type {
        "ament_cmake" | "cmake" => return Ok(Box::new(ament_cmake::AmentCmakeBuildTask)),
        "ament_python" => return Ok(Box::new(ament_python::AmentPythonBuildTask)),
        _ => {}
    }
    if let Some(task) = subprocess::SubprocessTask::find(build_type, path_var) {
        return Ok(Box::new(task));
    }
    #[cfg(feature = "pyo3")]
    if let Some(task) = pyo3_bridge::ColconPluginTask::find(build_type)? {
        return Ok(Box::new(task));
    }
    if let Some(task) = colcon_fallback::ColconFallbackTask::find(build_type, path_var) {
        return Ok(Box::new(task));
    }
    Err(TaskError::Unsupported(build_type.to_owned()))
}

/// Trait for build tasks. Each package type implements this.
pub trait BuildTask: Send + Sync {
    /// Build and install the package.
    fn build(&self, ctx: &BuildContext) -> Result<(), TaskError>;

    /// Run the package's tests.
    fn test(&self, ctx: &BuildContext) -> Result<(), TaskError>;
}

/// Run a command and return an error on non-zero exit. Its output goes to
/// the package log when one is active ([`output::with_log`]).
pub fn run_command(
    program: &str,
    args: &[&str],
    cwd: &std::path::Path,
    env: &HashMap<String, String>,
) -> Result<(), TaskError> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).current_dir(cwd);
    if !env.is_empty() {
        cmd.envs(env);
    }
    let label = format!("{program} {}", args.join(" "));
    let status = output::status(&mut cmd, &label, None).map_err(|e| TaskError::Io {
        cmd: label.clone(),
        source: e,
    })?;
    if !status.success() {
        return Err(TaskError::CommandFailed {
            cmd: label,
            code: status.code().unwrap_or(1),
        });
    }
    Ok(())
}

/// The variables that say which prefixes a package builds against.
const DEP_ENV_VARS: [&str; 3] = [
    "AMENT_PREFIX_PATH",
    "CMAKE_PREFIX_PATH",
    "COLCON_PREFIX_PATH",
];

/// The dependency environment of a build, one `NAME=value` line per
/// variable of [`DEP_ENV_VARS`]: overlays, the distro prefix and the source
/// dependency prefixes. When it changes, results configured against the old
/// prefixes are stale even if the arguments are not.
pub fn dep_env_key(env: &std::collections::HashMap<String, String>) -> String {
    DEP_ENV_VARS
        .iter()
        .map(|k| format!("{k}={}", env.get(*k).map(String::as_str).unwrap_or("")))
        .collect::<Vec<_>>()
        .join("\n")
}
