//! Build task for `ament_python` packages, following colcon-ros:
//!
//! 1. `python3 setup.py egg_info --egg-base <build> build --build-base
//!    <build>/build install --record <build>/install.log
//!    --single-version-externally-managed`, run in the source directory with
//!    a `sitecustomize.py` that points `sys.prefix` at the install prefix
//!    (colcon's `prefix_override`). The package lands in
//!    `lib/python3.X/site-packages`, scripts where `setup.cfg` puts them
//!    (`lib/<pkg>` for `ros2 run`).
//! 2. The ament index marker and `share/<pkg>/package.xml`, if `setup.py`
//!    does not install them.
//! 3. The colcon layer (`post_install`) with an extra `ament_prefix_path`
//!    hook.
//!
//! Symlink installs (`setup.py develop` plus colcon's `symlink_data`
//! command) are not replicated: the package is always fully installed, as
//! colcon does when setuptools lacks `develop --editable`. The engine's
//! fingerprint rebuilds it when a source file changes.

use std::path::Path;

use tracing::info;

use super::{BuildContext, BuildTask, TaskError, run_command};
use crate::build::{ament_index, post_install};

pub struct AmentPythonBuildTask;

impl BuildTask for AmentPythonBuildTask {
    fn build(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        for dir in [&ctx.build_base, &ctx.install_base] {
            std::fs::create_dir_all(dir).map_err(|source| TaskError::Io {
                cmd: format!("mkdir {}", dir.display()),
                source,
            })?;
        }

        info!("{}: setup.py install", ctx.pkg_name);
        let env = self.setup_py_env(ctx)?;
        self.setup_py_install(ctx, &env)?;

        self.install_package_xml(ctx)?;
        ament_index::write_package_marker(&ctx.install_base, &ctx.pkg_name)
            .map_err(|e| TaskError::Other(e.to_string()))?;

        post_install::post_install(
            &ctx.install_base,
            &ctx.pkg_name,
            &ctx.runtime_deps,
            &[post_install::ExtraHook {
                name: "ament_prefix_path".into(),
                variable: "AMENT_PREFIX_PATH".into(),
                suffix: String::new(),
            }],
        )
        .map_err(|e| TaskError::Other(e.to_string()))
    }

    fn test(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        // ament_python packages use pytest, run from the source directory
        // against the installed package. Exit code 5 means pytest collected
        // no tests; colcon counts that as a pass, and so does rosup. As in
        // colcon-core, the JUnit result goes to `<build>/pytest.xml` (read
        // by `rosup test`'s counts and `colcon test-result`) and pytest's
        // cache into the build directory, not the source tree.
        let junit = format!(
            "--junit-xml={}",
            ctx.build_base.join("pytest.xml").display()
        );
        let prefix = format!("--junit-prefix={}", ctx.pkg_name);
        let cache = format!(
            "cache_dir={}",
            ctx.build_base.join(".pytest_cache").display()
        );
        match run_command(
            "python3",
            &["-m", "pytest", "--tb=short", &junit, &prefix, "-o", &cache],
            &ctx.source_path,
            &ctx.env,
        ) {
            Err(TaskError::CommandFailed { code: 5, .. }) => Ok(()),
            other => other,
        }
    }
}

impl AmentPythonBuildTask {
    fn python_version(ctx: &BuildContext) -> &str {
        ctx.python_version.as_deref().unwrap_or("3")
    }

    /// `PYTHONPATH` with the prefix override and the install's
    /// site-packages first.
    fn setup_py_env(
        &self,
        ctx: &BuildContext,
    ) -> Result<std::collections::HashMap<String, String>, TaskError> {
        let override_dir = ctx.build_base.join("prefix_override");
        std::fs::create_dir_all(&override_dir).map_err(|source| TaskError::Io {
            cmd: "mkdir prefix_override".into(),
            source,
        })?;
        let current_prefix = python_sys_prefix(&ctx.env).unwrap_or_else(|| "/usr".to_owned());
        std::fs::write(
            override_dir.join("sitecustomize.py"),
            format!(
                "import sys\nif sys.prefix == {cur:?}:\n    sys.real_prefix = sys.prefix\n    \
                 sys.prefix = sys.exec_prefix = {site:?}\n",
                cur = current_prefix,
                site = ctx.install_base.display().to_string(),
            ),
        )
        .map_err(|source| TaskError::Io {
            cmd: "write sitecustomize.py".into(),
            source,
        })?;
        let site = ctx.install_base.join(format!(
            "lib/python{}/site-packages",
            Self::python_version(ctx)
        ));
        std::fs::create_dir_all(&site).map_err(|source| TaskError::Io {
            cmd: format!("mkdir {}", site.display()),
            source,
        })?;
        let mut env = ctx.env.clone();
        let old = env.get("PYTHONPATH").cloned().unwrap_or_default();
        env.insert(
            "PYTHONPATH".into(),
            format!("{}:{}:{old}", override_dir.display(), site.display()),
        );
        Ok(env)
    }

    fn setup_py_install(
        &self,
        ctx: &BuildContext,
        env: &std::collections::HashMap<String, String>,
    ) -> Result<(), TaskError> {
        let egg_base = relative(&ctx.build_base, &ctx.source_path);
        let build_dir = ctx.build_base.join("build").display().to_string();
        let record = ctx.build_base.join("install.log").display().to_string();
        let mut args: Vec<String> = vec![
            "setup.py".into(),
            "egg_info".into(),
            "--egg-base".into(),
            egg_base,
            "build".into(),
            "--build-base".into(),
            build_dir,
            "install".into(),
            "--record".into(),
            record,
        ];
        if let Some(scripts) = install_scripts(&ctx.source_path) {
            args.push("--install-scripts".into());
            args.push(scripts);
        }
        args.push("--single-version-externally-managed".into());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run_command("python3", &refs, &ctx.source_path, env)
    }

    fn install_package_xml(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        let src = ctx.source_path.join("package.xml");
        let dst_dir = ctx.install_base.join("share").join(&ctx.pkg_name);
        let dst = dst_dir.join("package.xml");
        if !src.exists() || dst.exists() {
            return Ok(());
        }
        std::fs::create_dir_all(&dst_dir).map_err(|source| TaskError::Io {
            cmd: "mkdir share/<name>".into(),
            source,
        })?;
        std::fs::copy(&src, &dst).map_err(|source| TaskError::Io {
            cmd: format!("copy package.xml to {}", dst.display()),
            source,
        })?;
        Ok(())
    }
}

/// `sys.prefix` of `python3` in `env`.
fn python_sys_prefix(env: &std::collections::HashMap<String, String>) -> Option<String> {
    let out = std::process::Command::new("python3")
        .args(["-c", "import sys; print(sys.prefix)"])
        .env_clear()
        .envs(env)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// `[install] install-scripts` / `install_scripts` from `setup.cfg`.
fn install_scripts(source: &Path) -> Option<String> {
    let text = std::fs::read_to_string(source.join("setup.cfg")).ok()?;
    let mut in_install = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_install = line == "[install]";
            continue;
        }
        if !in_install {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && matches!(key.trim(), "install-scripts" | "install_scripts")
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

/// `path` relative to `base` (both absolute), like `os.path.relpath`.
fn relative(path: &Path, base: &Path) -> String {
    let p: Vec<_> = path.components().collect();
    let b: Vec<_> = base.components().collect();
    let common = p.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut out = std::path::PathBuf::new();
    for _ in common..b.len() {
        out.push("..");
    }
    for c in &p[common..] {
        out.push(c);
    }
    out.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::Path;
    use tempfile::TempDir;

    fn make_minimal_python_package(dir: &Path) {
        // Minimal setup.py
        std::fs::write(
            dir.join("setup.py"),
            "from setuptools import setup\n\
             setup(\n\
                 name='test_py_pkg',\n\
                 version='0.0.0',\n\
                 packages=['test_py_pkg'],\n\
             )\n",
        )
        .unwrap();

        // Python module
        let pkg_dir = dir.join("test_py_pkg");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::write(pkg_dir.join("__init__.py"), "# test package\n").unwrap();

        // package.xml
        std::fs::write(
            dir.join("package.xml"),
            "<?xml version=\"1.0\"?>\n\
             <package format=\"3\">\n\
               <name>test_py_pkg</name>\n\
               <version>0.0.0</version>\n\
               <description>test</description>\n\
               <maintainer email=\"a@b.c\">a</maintainer>\n\
               <license>MIT</license>\n\
               <buildtool_depend>ament_python</buildtool_depend>\n\
               <export>\n\
                 <build_type>ament_python</build_type>\n\
               </export>\n\
             </package>\n",
        )
        .unwrap();
    }

    fn make_context(source: &Path, install: &Path) -> BuildContext {
        let mut env = HashMap::new();
        env.insert("PATH".into(), std::env::var("PATH").unwrap_or_default());
        if Path::new("/opt/ros/humble").exists() {
            env.insert("AMENT_PREFIX_PATH".into(), "/opt/ros/humble".into());
        }
        BuildContext {
            pkg_name: "test_py_pkg".into(),
            source_path: source.to_owned(),
            build_base: source.join("build"),
            install_base: install.to_owned(),
            symlink_install: false,
            cmake_args: vec![],
            cargo_args: vec![],
            workspace_root: None,
            parallel_jobs: None,
            dep_install_paths: vec![],
            env,
            python_version: Some("3.10".into()),
            runtime_deps: vec![],
        }
    }

    /// Integration test: build a minimal ament_python package.
    /// Requires pip/python3 to be installed.
    #[test]
    fn relative_paths() {
        assert_eq!(
            relative(Path::new("/w/build/p"), Path::new("/w/src/p")),
            "../../build/p"
        );
        assert_eq!(
            relative(Path::new("/w/src/p/b"), Path::new("/w/src/p")),
            "b"
        );
    }

    #[test]
    fn reads_install_scripts_from_setup_cfg() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(
            tmp.path().join("setup.cfg"),
            "[develop]\nscript_dir=$base/lib/x\n[install]\ninstall_scripts=$base/lib/x\n",
        )
        .unwrap();
        assert_eq!(install_scripts(tmp.path()).as_deref(), Some("$base/lib/x"));
    }

    #[test]
    #[ignore = "requires python3 with setuptools; run with `just test-ros`"]
    fn build_minimal_ament_python_package() {
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("src");
        let install = tmp.path().join("install");
        std::fs::create_dir_all(&source).unwrap();

        make_minimal_python_package(&source);
        let ctx = make_context(&source, &install);

        let task = AmentPythonBuildTask;
        task.build(&ctx).unwrap();

        // Verify install layout
        assert!(
            install
                .join("share/ament_index/resource_index/packages/test_py_pkg")
                .exists(),
            "ament index marker"
        );
        assert!(
            install.join("share/test_py_pkg/package.xml").exists(),
            "package.xml installed"
        );
        assert!(
            install
                .join("lib/python3.10/site-packages/test_py_pkg/__init__.py")
                .exists(),
            "colcon layout"
        );
        let dsv =
            std::fs::read_to_string(install.join("share/test_py_pkg/hook/pythonpath.dsv")).unwrap();
        assert_eq!(
            dsv,
            "prepend-non-duplicate;PYTHONPATH;lib/python3.10/site-packages\n"
        );
    }
}
