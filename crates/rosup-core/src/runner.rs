//! ROS node and launch file execution.
//!
//! The caller passes the project environment (`ros_env`: base distro,
//! overlays, `.rosup/install`, and `install/`, applied without a shell);
//! this module delegates to `ros2 run` or `ros2 launch` in it.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use thiserror::Error;
use tracing::warn;

use crate::overlay;

#[derive(Debug, Error)]
pub enum RunError {
    #[error("workspace not built — run `rosup build` first")]
    NotBuilt,
    #[error("ros2 {subcmd} exited with status {code}")]
    SubprocessFailed { subcmd: String, code: i32 },
    #[error("failed to run ros2: {0}")]
    Io(#[from] std::io::Error),
}

/// Run a ROS 2 node via `ros2 run`.
///
/// Inherits stdio so node output streams directly to the terminal.
/// The child receives SIGINT/SIGTERM from the terminal (same process group).
pub fn run(
    install: &Path,
    env: &HashMap<String, String>,
    package: &str,
    executable: &str,
    args: &[String],
) -> Result<(), RunError> {
    check_built(install)?;
    check_ros_sourced(env);
    hint_missing_package(install, env, package);
    hint_missing_executable(env, package, executable);

    let mut cmd = Command::new("ros2");
    cmd.arg("run").arg(package).arg(executable);
    cmd.args(args);
    cmd.envs(env);

    let status = cmd.status()?;
    if !status.success() {
        return Err(RunError::SubprocessFailed {
            subcmd: "run".to_owned(),
            code: exit_code(status),
        });
    }
    Ok(())
}

/// Launch a ROS 2 launch file via `ros2 launch`.
///
/// Inherits stdio so launch output streams directly to the terminal.
/// The child receives SIGINT/SIGTERM from the terminal (same process group).
pub fn launch(
    install: &Path,
    env: &HashMap<String, String>,
    package: &str,
    launch_file: &str,
    args: &[String],
) -> Result<(), RunError> {
    check_built(install)?;
    check_ros_sourced(env);
    hint_missing_package(install, env, package);

    let mut cmd = Command::new("ros2");
    cmd.arg("launch").arg(package).arg(launch_file);
    cmd.args(args);
    cmd.envs(env);

    let status = cmd.status()?;
    if !status.success() {
        return Err(RunError::SubprocessFailed {
            subcmd: "launch".to_owned(),
            code: exit_code(status),
        });
    }
    Ok(())
}

/// A child's exit status as a shell reports it: `128 + n` when signal `n`
/// ended it.
pub fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return 128 + signal;
    }
    status.code().unwrap_or(1)
}

/// The workspace install tree must exist.
fn check_built(install: &Path) -> Result<(), RunError> {
    if install.is_dir() {
        Ok(())
    } else {
        Err(RunError::NotBuilt)
    }
}

/// Whether `package` is in the ament index of `env`'s prefixes.
fn in_environment(env: &HashMap<String, String>, package: &str) -> bool {
    std::env::split_paths(&overlay::ament_prefix_path(env)).any(|prefix| {
        prefix
            .join("share/ament_index/resource_index/packages")
            .join(package)
            .exists()
    })
}

/// Before `ros2` says only "Package 'x' not found": say why, when rosup can
/// tell. A flat `install/<pkg>` next to the profile's tree was built
/// outside rosup (a project script calling colcon, as micro-ROS's
/// `build_agent.sh` does), which rosup's environment does not include.
fn hint_missing_package(install: &Path, env: &HashMap<String, String>, package: &str) {
    if in_environment(env, package) {
        return;
    }
    let flat = install
        .parent()
        .map(|root| root.join(package).join("share").join(package))
        .filter(|p| p.is_dir() && install.file_name().is_some_and(|n| n != "install"));
    match flat {
        Some(flat) => warn!(
            "package '{package}' is not in rosup's environment, but {} exists: it was \
             built outside rosup (colcon writes install/<pkg>; rosup uses {}). Build it \
             with `rosup build -p {package}`, or set `[build] profile-dirs = false` to \
             share colcon's layout",
            flat.parent()
                .and_then(Path::parent)
                .unwrap_or(&flat)
                .display(),
            install.display()
        ),
        None => warn!(
            "package '{package}' is not in rosup's environment: build it with \
             `rosup build -p {package}` (or add it as a dependency so `rosup resolve` \
             installs it)"
        ),
    }
}

/// Before `ros2 run` says only "No executable found": list what the
/// package has (`<prefix>/lib/<pkg>/`, where `ros2 run` looks).
fn hint_missing_executable(env: &HashMap<String, String>, package: &str, executable: &str) {
    let Some(prefix) = std::env::split_paths(&overlay::ament_prefix_path(env)).find(|p| {
        p.join("share/ament_index/resource_index/packages")
            .join(package)
            .exists()
    }) else {
        return;
    };
    let dir = prefix.join("lib").join(package);
    let mut found: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            use std::os::unix::fs::PermissionsExt;
            e.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    if found.is_empty() || found.iter().any(|f| f == executable) {
        return;
    }
    found.sort();
    warn!(
        "package '{package}' has no executable '{executable}'; it has: {}",
        found.join(", ")
    );
}

/// Warn if the base ROS environment does not appear to be sourced.
fn check_ros_sourced(env: &HashMap<String, String>) {
    let prefix = overlay::ament_prefix_path(env);
    if prefix.is_empty() {
        warn!(
            "AMENT_PREFIX_PATH is not set — no ROS environment.\n\
             Set `ros-distro` in rosup.toml (rosup then uses /opt/ros/<distro>)."
        );
    }
}
