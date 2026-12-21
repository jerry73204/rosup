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
