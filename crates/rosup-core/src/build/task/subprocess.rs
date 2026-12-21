//! Subprocess build plugins (Phase 3.4).
//!
//! A package whose build type has no built-in task is built by an
//! executable `rosup-task-<build_type>` found on `PATH`. rosup runs it as
//!
//! ```text
//! rosup-task-<build_type> build     # or: test
//! ```
//!
//! with a JSON [`TaskRequest`] on stdin and the package's build
//! environment. Output goes straight to the terminal. Exit code 0 means
//! success. After a successful `build`, rosup writes the colcon layer
//! (`share/<pkg>/package.dsv`, hooks, `colcon-core/packages`) itself, as
//! it does for built-in tasks. The protocol is documented in
//! `docs/dev/design/task-plugins.md`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use super::{BuildContext, BuildTask, TaskError};
use crate::build::post_install;

/// Version of the request format.
pub const PROTOCOL_VERSION: u32 = 1;

/// The request a plugin reads from stdin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRequest {
    pub protocol: u32,
    /// `build` or `test`.
    pub verb: String,
    pub package: String,
    pub build_type: String,
    pub source_path: PathBuf,
    pub build_base: PathBuf,
    pub install_base: PathBuf,
    pub symlink_install: bool,
    pub cmake_args: Vec<String>,
    /// Compiler jobs within the package.
    pub jobs: Option<usize>,
    /// Install prefixes of the package's workspace dependencies.
    pub dependency_prefixes: Vec<PathBuf>,
    pub runtime_dependencies: Vec<String>,
}

/// A build task backed by an external executable.
pub struct SubprocessTask {
    pub program: PathBuf,
    pub build_type: String,
}

impl SubprocessTask {
    /// The plugin for `build_type` on `PATH`, if any.
    pub fn find(build_type: &str, path_var: Option<&str>) -> Option<Self> {
        let exe = format!("rosup-task-{build_type}");
        let path_var = path_var
            .map(str::to_owned)
            .or_else(|| std::env::var("PATH").ok())?;
        std::env::split_paths(&path_var)
            .map(|dir| dir.join(&exe))
            .find(|p| is_executable(p))
            .map(|program| Self {
                program,
                build_type: build_type.to_owned(),
            })
    }

    fn request(&self, ctx: &BuildContext, verb: &str) -> TaskRequest {
        TaskRequest {
            protocol: PROTOCOL_VERSION,
            verb: verb.to_owned(),
            package: ctx.pkg_name.clone(),
            build_type: self.build_type.clone(),
            source_path: ctx.source_path.clone(),
            build_base: ctx.build_base.clone(),
            install_base: ctx.install_base.clone(),
            symlink_install: ctx.symlink_install,
            cmake_args: ctx.cmake_args.clone(),
            jobs: ctx.parallel_jobs,
            dependency_prefixes: ctx.dep_install_paths.clone(),
            runtime_dependencies: ctx.runtime_deps.clone(),
        }
    }

    fn run(&self, ctx: &BuildContext, verb: &str) -> Result<(), TaskError> {
        let cmd_name = format!("{} {verb}", self.program.display());
        let body = serde_json::to_vec(&self.request(ctx, verb))
            .map_err(|e| TaskError::Other(e.to_string()))?;
        let mut child = Command::new(&self.program)
            .arg(verb)
            .current_dir(&ctx.source_path)
            .envs(&ctx.env)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|source| TaskError::Io {
                cmd: cmd_name.clone(),
                source,
            })?;
        if let Some(mut stdin) = child.stdin.take() {
            // A plugin that does not read stdin closes the pipe; that is
            // fine, its exit code decides.
            let _ = stdin.write_all(&body);
        }
        let status = child.wait().map_err(|source| TaskError::Io {
            cmd: cmd_name.clone(),
            source,
        })?;
        if status.success() {
            Ok(())
        } else {
            Err(TaskError::CommandFailed {
                cmd: cmd_name,
                code: status.code().unwrap_or(1),
            })
        }
    }
}

impl BuildTask for SubprocessTask {
    fn build(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        for dir in [&ctx.build_base, &ctx.install_base] {
            std::fs::create_dir_all(dir).map_err(|source| TaskError::Io {
                cmd: format!("mkdir {}", dir.display()),
                source,
            })?;
        }
        self.run(ctx, "build")?;
        post_install::post_install(&ctx.install_base, &ctx.pkg_name, &ctx.runtime_deps, &[])
            .map_err(|e| TaskError::Other(e.to_string()))
    }

    fn test(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        self.run(ctx, "test")
    }
}

pub(crate) fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    fn ctx(tmp: &Path) -> BuildContext {
        BuildContext {
            pkg_name: "demo".into(),
            source_path: tmp.join("src"),
            build_base: tmp.join("build/demo"),
            install_base: tmp.join("install/demo"),
            symlink_install: false,
            cmake_args: vec!["-DX=1".into()],
            parallel_jobs: Some(2),
            dep_install_paths: vec![],
            env: HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
            python_version: None,
            runtime_deps: vec!["other".into()],
        }
    }

    fn plugin(dir: &Path, script: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("rosup-task-demo");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn finds_plugin_on_path() {
        let tmp = tempfile::TempDir::new().unwrap();
        let bin = tmp.path().join("bin");
        plugin(&bin, "#!/bin/sh\n");
        let path = format!("/nonexistent:{}", bin.display());
        let task = SubprocessTask::find("demo", Some(&path)).unwrap();
        assert_eq!(task.program, bin.join("rosup-task-demo"));
        assert!(SubprocessTask::find("other", Some(&path)).is_none());
    }

    #[test]
    fn build_sends_request_and_writes_colcon_layer() {
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        let out = tmp.path().join("request.json");
        let program = plugin(
            &tmp.path().join("bin"),
            &format!(
                "#!/bin/sh\necho \"$1\" > {0}.verb\ncat > {0}\n",
                out.display()
            ),
        );
        let task = SubprocessTask {
            program,
            build_type: "demo".into(),
        };
        let c = ctx(tmp.path());
        task.build(&c).unwrap();

        let req: TaskRequest = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        assert_eq!(req, task.request(&c, "build"));
        assert_eq!(
            std::fs::read_to_string(format!("{}.verb", out.display())).unwrap(),
            "build\n"
        );
        assert!(c.install_base.join("share/demo/package.dsv").exists());
        assert_eq!(
            std::fs::read_to_string(c.install_base.join("share/colcon-core/packages/demo"))
                .unwrap(),
            "other"
        );
    }

    #[test]
    fn failing_plugin_is_an_error() {
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        let program = plugin(&tmp.path().join("bin"), "#!/bin/sh\nexit 7\n");
        let task = SubprocessTask {
            program,
            build_type: "demo".into(),
        };
        let err = task.test(&ctx(tmp.path())).unwrap_err();
        assert!(matches!(err, TaskError::CommandFailed { code: 7, .. }));
    }
}
