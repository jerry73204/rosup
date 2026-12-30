//! Fallback for build types the native engine has no task for: the
//! package is built by `colcon build --packages-select <pkg>` with the
//! same environment, build base and install layout, so colcon's own
//! plugins handle it. Used only when colcon is on `PATH`.

use std::path::{Path, PathBuf};

use super::{BuildContext, BuildTask, TaskError, run_command};

#[derive(Debug)]
pub struct ColconFallbackTask {
    program: PathBuf,
    build_type: String,
}

impl ColconFallbackTask {
    /// The fallback task if a `colcon` executable is on `path_var` (else the
    /// process `PATH`).
    pub fn find(build_type: &str, path_var: Option<&str>) -> Option<Self> {
        let path_var = path_var
            .map(str::to_owned)
            .or_else(|| std::env::var("PATH").ok())?;
        std::env::split_paths(&path_var)
            .map(|dir| dir.join("colcon"))
            .find(|p| super::subprocess::is_executable(p))
            .map(|program| Self {
                program,
                build_type: build_type.to_owned(),
            })
    }

    /// colcon's `--install-base`: the parent of the package prefix in an
    /// isolated layout, the prefix itself when merged.
    fn layout(ctx: &BuildContext) -> (PathBuf, bool) {
        let merged = ctx.install_base.file_name() != Some(ctx.pkg_name.as_ref());
        let base = if merged {
            ctx.install_base.clone()
        } else {
            parent(&ctx.install_base)
        };
        (base, merged)
    }

    fn args(&self, ctx: &BuildContext, verb: &str) -> Vec<String> {
        let (install_base, merged) = Self::layout(ctx);
        let source_parent = parent(&ctx.source_path);
        let mut args = vec![
            "--log-base".to_owned(),
            ctx.build_base.join("colcon-log").display().to_string(),
            verb.to_owned(),
            "--base-paths".to_owned(),
            source_parent.display().to_string(),
            "--packages-select".to_owned(),
            ctx.pkg_name.clone(),
            "--build-base".to_owned(),
            parent(&ctx.build_base).display().to_string(),
            "--install-base".to_owned(),
            install_base.display().to_string(),
            "--event-handlers".to_owned(),
            "console_direct+".to_owned(),
        ];
        if merged {
            args.push("--merge-install".to_owned());
        }
        if verb == "test" {
            // colcon test exits 0 when tests fail, unless asked.
            args.push("--return-code-on-test-failure".to_owned());
        }
        if verb == "build" {
            if ctx.symlink_install {
                args.push("--symlink-install".to_owned());
            }
            if !ctx.cmake_args.is_empty() {
                args.push("--cmake-args".to_owned());
                args.extend(ctx.cmake_args.iter().cloned());
            }
        }
        if self.is_cargo() && !ctx.cargo_args.is_empty() {
            args.push("--cargo-args".to_owned());
            // A leading space keeps colcon from reading them as its own
            // options; it strips the space.
            args.extend(ctx.cargo_args.iter().map(|a| format!(" {a}")));
        }
        args
    }

    fn is_cargo(&self) -> bool {
        is_cargo(&self.build_type)
    }

    /// The program to run and the arguments before colcon's own. For a
    /// Rust package colcon runs inside [`CARGO_WRAPPER`], with colcon's
    /// own interpreter; otherwise (or when `colcon` is not a Python
    /// script) it runs directly.
    fn command(&self, ctx: &BuildContext) -> (String, Vec<String>) {
        let program = self.program.display().to_string();
        if self.is_cargo()
            && ctx.workspace_root.is_some()
            && let Some(mut python) = python_interpreter(&self.program)
        {
            let interpreter = python.remove(0);
            python.extend(["-c".to_owned(), CARGO_WRAPPER.to_owned(), program]);
            return (interpreter, python);
        }
        (program, Vec::new())
    }

    fn run(&self, ctx: &BuildContext, verb: &str) -> Result<(), TaskError> {
        std::fs::create_dir_all(&ctx.build_base).map_err(|e| TaskError::Io {
            cmd: format!("mkdir {}", ctx.build_base.display()),
            source: e,
        })?;
        let (program, mut args) = self.command(ctx);
        args.extend(self.args(ctx, verb));
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut env = ctx.env.clone();
        if let Some(root) = &ctx.workspace_root {
            env.insert(
                "ROSUP_WORKSPACE_ROOT".to_owned(),
                root.display().to_string(),
            );
        }
        run_command(&program, &refs, &ctx.build_base, &env)
    }
}

/// colcon-cargo-ros2 takes `<install>/<pkg>/../..` as the workspace root.
/// With `install/<profile>/<pkg>` that is `install/`, every crate looks
/// like it lies outside the workspace, and the `.cargo/config.toml` that
/// points cargo at the generated message crates is not written. This runs
/// colcon with the real root passed to the plugin; other versions of the
/// plugin, or none, are left alone.
const CARGO_WRAPPER: &str = r#"
import os, runpy, sys
sys.argv = sys.argv[1:]
sys.path = [p for p in sys.path if p]
try:
    from pathlib import Path
    from colcon_cargo_ros2.task.ament_cargo import build as plugin
    generate = plugin.generate_workspace_bindings
    root = Path(os.environ['ROSUP_WORKSPACE_ROOT'])
    plugin.generate_workspace_bindings = lambda _root, *a, **k: generate(root, *a, **k)
except (ImportError, AttributeError):
    pass
runpy.run_path(sys.argv[0], run_name='__main__')
"#;

/// Whether a build type is built by cargo (`ament_cargo`, `cargo`).
pub fn is_cargo(build_type: &str) -> bool {
    build_type.contains("cargo")
}

/// The interpreter of a Python script, from its `#!` line.
fn python_interpreter(script: &Path) -> Option<Vec<String>> {
    use std::io::{BufRead, BufReader};
    let mut line = Vec::new();
    BufReader::new(std::fs::File::open(script).ok()?)
        .read_until(b'\n', &mut line)
        .ok()?;
    let line = String::from_utf8(line).ok()?;
    let command = line.strip_prefix("#!")?;
    command
        .contains("python")
        .then(|| command.split_whitespace().map(str::to_owned).collect())
}

fn parent(p: &Path) -> PathBuf {
    p.parent()
        .map_or_else(|| p.to_path_buf(), Path::to_path_buf)
}

impl BuildTask for ColconFallbackTask {
    fn build(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        self.run(ctx, "build")?;
        // colcon exits 0 when it found no package of that name (for
        // example because no installed plugin identifies the build type),
        // so check that the package was actually installed.
        if !ctx.install_base.join("share").join(&ctx.pkg_name).exists() {
            let plugin = if self.is_cargo() {
                " (for ament_cargo: `pip install colcon-cargo-ros2`, or colcon-cargo and \
                 colcon-ros-cargo with `cargo install cargo-ament-build`)"
            } else {
                ""
            };
            return Err(TaskError::Other(format!(
                "colcon fallback for build type `{}` did not install `{}`; \
                 is the colcon extension for this build type installed?{plugin}",
                self.build_type, ctx.pkg_name
            )));
        }
        Ok(())
    }

    fn test(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        self.run(ctx, "test")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn ctx(root: &Path, install_base: PathBuf) -> BuildContext {
        BuildContext {
            pkg_name: "demo".into(),
            source_path: root.join("src/demo"),
            build_base: root.join("build/demo"),
            install_base,
            symlink_install: true,
            cmake_args: vec!["-DX=1".into()],
            cargo_args: vec![],
            workspace_root: None,
            parallel_jobs: None,
            dep_install_paths: vec![],
            env: HashMap::new(),
            python_version: None,
            runtime_deps: vec![],
        }
    }

    fn task() -> ColconFallbackTask {
        ColconFallbackTask {
            program: "colcon".into(),
            build_type: "zig".into(),
        }
    }

    #[test]
    fn isolated_layout_args() {
        let root = Path::new("/ws");
        let args = task().args(&ctx(root, root.join("install/demo")), "build");
        let joined = args.join(" ");
        assert!(joined.contains("build --base-paths /ws/src --packages-select demo"));
        assert!(joined.contains("--build-base /ws/build --install-base /ws/install"));
        assert!(!joined.contains("--merge-install"));
        assert!(joined.contains("--symlink-install --cmake-args -DX=1"));
        assert_eq!(args[0], "--log-base");
    }

    #[test]
    fn merged_layout_args() {
        let root = Path::new("/ws");
        let args = task().args(&ctx(root, root.join("install")), "test");
        let joined = args.join(" ");
        assert!(joined.contains("--install-base /ws/install"));
        assert!(joined.contains("--merge-install"));
        assert!(!joined.contains("--cmake-args"), "test takes no cmake args");
    }

    #[test]
    fn cargo_packages_get_cargo_args_and_the_workspace_root() {
        let tmp = tempfile::TempDir::new().unwrap();
        let colcon = tmp.path().join("colcon");
        std::fs::write(&colcon, "#!/usr/bin/python3 -s\nimport colcon\n").unwrap();
        let mut ctx = ctx(tmp.path(), tmp.path().join("install/release/demo"));
        ctx.cargo_args = vec!["--release".into()];
        ctx.workspace_root = Some(tmp.path().to_path_buf());
        let mut task = ColconFallbackTask {
            program: colcon.clone(),
            build_type: "ament_cargo".into(),
        };
        let args = task.args(&ctx, "build");
        assert_eq!(args[args.len() - 2..], ["--cargo-args", " --release"]);
        let (program, before) = task.command(&ctx);
        assert_eq!(program, "/usr/bin/python3");
        assert_eq!(before[..2], ["-s", "-c"]);
        assert_eq!(before.last(), Some(&colcon.display().to_string()));

        // Other build types run colcon as it is.
        task.build_type = "zig".into();
        assert!(
            !task
                .args(&ctx, "build")
                .contains(&"--cargo-args".to_owned())
        );
        assert_eq!(task.command(&ctx).0, colcon.display().to_string());
    }

    #[test]
    fn found_only_when_colcon_on_path() {
        let tmp = tempfile::TempDir::new().unwrap();
        assert!(ColconFallbackTask::find("zig", Some(&tmp.path().display().to_string())).is_none());
        let exe = tmp.path().join("colcon");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t = ColconFallbackTask::find("zig", Some(&tmp.path().display().to_string())).unwrap();
        assert_eq!(t.program, exe);
    }
}
