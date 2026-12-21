//! Build colcon build plugins through an embedded Python interpreter
//! (Phase 3.3, cargo feature `pyo3`; design `pyo3-plugin-bridge.md`).
//!
//! For a build type `<t>` without a built-in task or `rosup-task-<t>`
//! executable, rosup looks for the colcon task registered as `ros.<t>` or
//! `<t>` in the entry point group `colcon_core.task.build` (and
//! `colcon_core.task.test` for tests), e.g. `ros.ament_cargo` from
//! colcon-cargo-ros2. It then builds colcon's own objects — a
//! `PackageDescriptor`, an `argparse.Namespace` with the task's argument
//! defaults, and a `TaskContext` — and runs `asyncio.run(task.build())`.
//!
//! The colcon task writes its own colcon layer (hooks, `package.dsv`,
//! `colcon-core/packages`), so rosup's post-install step is not run.
//! Output events (`StdoutLine`, `StderrLine`) go to the terminal.
//!
//! Before the first task, colcon's package identification and augmentation
//! extensions run over every workspace package ([`set_workspace`]), as
//! colcon does after discovery: plugins such as colcon-cargo-ros2 collect
//! workspace-wide state there. Plugin tasks run one at a time: each one
//! replaces `os.environ`, and plugins expect colcon's single event loop,
//! where a task's synchronous steps never interleave with another's.

use std::ffi::CString;
use std::path::PathBuf;
use std::sync::{Mutex, Once};

use pyo3::prelude::*;
use serde::Serialize;

use super::{BuildContext, BuildTask, TaskError};

/// The Python side: entry point lookup and task invocation.
const DRIVER: &str = r#"
import argparse
import asyncio
import os
import sys
from collections import OrderedDict
from importlib.metadata import entry_points


def _group(name):
    eps = entry_points()
    if hasattr(eps, 'select'):
        return list(eps.select(group=name))
    return list(eps.get(name, []))


def find(build_type, verb):
    """The entry point name serving build_type for verb, or None."""
    names = {ep.name: ep for ep in _group('colcon_core.task.' + verb)}
    for name in ('ros.' + build_type, build_type):
        if name in names:
            return name
    return None


def augment(paths_json):
    """Identify and augment the workspace packages, as colcon does."""
    import json
    from colcon_core.package_augmentation import (
        augment_packages, get_package_augmentation_extensions)
    from colcon_core.package_discovery import PackageDiscoveryExtensionPoint
    from colcon_core.package_identification import (
        get_package_identification_extensions, identify)

    extensions = get_package_identification_extensions()
    descs = set()
    for path in json.loads(paths_json):
        desc = identify(extensions, path)
        if desc and getattr(desc, 'type', None):
            descs.add(desc)
    # Extensions that are also discovery extensions (colcon-package-selection's
    # `ignore`) act on discovery arguments; rosup selects packages itself.
    extensions = OrderedDict(
        (name, ext)
        for name, ext in get_package_augmentation_extensions().items()
        if not isinstance(ext, PackageDiscoveryExtensionPoint))
    augment_packages(descs, augmentation_extensions=extensions)


def run(build_type, verb, request, env):
    import json
    from colcon_core.package_descriptor import PackageDescriptor
    from colcon_core.task import TaskContext

    req = json.loads(request)
    os.environ.clear()
    os.environ.update(json.loads(env))

    name = find(build_type, verb)
    if name is None:
        print(f'no colcon {verb} task for build type {build_type}', file=sys.stderr)
        return 1
    ep = {ep.name: ep for ep in _group('colcon_core.task.' + verb)}[name]
    task = ep.load()()
    if hasattr(task, 'TASK_NAME') is False:
        task.TASK_NAME = name

    parser = argparse.ArgumentParser(add_help=False)
    if hasattr(task, 'add_arguments'):
        try:
            task.add_arguments(parser=parser)
        except argparse.ArgumentError:
            pass
    args, _ = parser.parse_known_args([])
    args.path = req['source_path']
    args.build_base = req['build_base']
    args.install_base = req['install_base']
    args.symlink_install = req['symlink_install']
    args.merge_install = req['merge_install']
    args.test_result_base = None
    if hasattr(args, 'cmake_args'):
        args.cmake_args = (args.cmake_args or []) + req['cmake_args']
    else:
        args.cmake_args = req['cmake_args']
    for attr, default in (
        ('ament_cmake_args', None), ('catkin_cmake_args', None),
        ('cmake_target', None), ('cmake_target_skip_unavailable', False),
        ('cmake_clean_cache', False), ('cmake_clean_first', False),
        ('cmake_force_configure', False), ('retest_until_fail', 0),
        ('retest_until_pass', 0), ('ctest_args', None), ('pytest_args', None),
        ('pytest_with_coverage', False), ('python_testing', None),
    ):
        if not hasattr(args, attr):
            setattr(args, attr, default)

    pkg = PackageDescriptor(req['source_path'])
    pkg.name = req['package']
    pkg.type = name
    pkg.dependencies = {
        'build': set(req['build_dependencies']),
        'run': set(req['runtime_dependencies']),
        'test': set(),
    }
    deps = OrderedDict(req['dependency_prefixes'])

    context = TaskContext(pkg=pkg, args=args, dependencies=deps)

    def put_event_into_queue(event):
        line = getattr(event, 'line', None)
        if line is None:
            return
        if isinstance(line, bytes):
            line = line.decode(errors='replace')
        stream = sys.stderr if type(event).__name__ == 'StderrLine' else sys.stdout
        stream.write(line)
        stream.flush()

    context.put_event_into_queue = put_event_into_queue
    task.set_context(context=context)

    method = getattr(task, verb)
    result = method()
    if asyncio.iscoroutine(result):
        result = asyncio.run(result)
    return int(result or 0)
"#;

#[derive(Serialize)]
struct Request<'a> {
    package: &'a str,
    source_path: &'a PathBuf,
    build_base: &'a PathBuf,
    install_base: &'a PathBuf,
    symlink_install: bool,
    merge_install: bool,
    cmake_args: &'a [String],
    build_dependencies: Vec<&'a str>,
    runtime_dependencies: &'a [String],
    /// (name, prefix) of workspace dependencies, in order.
    dependency_prefixes: Vec<(String, String)>,
}

/// Workspace package directories, and whether they have been augmented.
static WORKSPACE: Mutex<(Vec<PathBuf>, bool)> = Mutex::new((Vec::new(), true));

/// Serializes plugin tasks (see the module documentation).
static RUN: Mutex<()> = Mutex::new(());

/// Record the workspace's package directories; colcon's identification
/// and augmentation run over them before the next plugin task.
pub fn set_workspace(dirs: Vec<PathBuf>) {
    let mut ws = WORKSPACE.lock().unwrap_or_else(|e| e.into_inner());
    if ws.0 != dirs {
        *ws = (dirs, false);
    }
}

/// Run colcon's augmentation over the recorded workspace, once.
fn augment_workspace(py: Python<'_>) -> PyResult<()> {
    let mut ws = WORKSPACE.lock().unwrap_or_else(|e| e.into_inner());
    if ws.1 {
        return Ok(());
    }
    let paths: Vec<String> = ws.0.iter().map(|p| p.display().to_string()).collect();
    let paths = serde_json::to_string(&paths).unwrap_or_else(|_| "[]".into());
    driver(py)?.call_method1("augment", (paths,))?;
    ws.1 = true;
    Ok(())
}

/// A colcon build plugin run in-process.
pub struct ColconPluginTask {
    build_type: String,
}

/// Pre-initialize the interpreter with Python's own (not the embedding)
/// configuration, as the `python3` command does: under a C or POSIX locale
/// it then runs in UTF-8 mode, so plugins reading UTF-8 files do not fail
/// with `UnicodeDecodeError` when rosup runs with a bare environment.
fn preinitialize() {
    static PREINIT: Once = Once::new();
    PREINIT.call_once(|| {
        // SAFETY: called once, before pyo3 initializes the interpreter
        // (skipped if something else already did); PyPreConfig is filled
        // in by CPython before it is read.
        unsafe {
            if pyo3::ffi::Py_IsInitialized() != 0 {
                return;
            }
            let mut pre = std::mem::MaybeUninit::<pyo3::ffi::PyPreConfig>::uninit();
            pyo3::ffi::PyPreConfig_InitPythonConfig(pre.as_mut_ptr());
            let pre = pre.assume_init();
            let _ = pyo3::ffi::Py_PreInitialize(&pre);
        }
    });
}

fn driver(py: Python<'_>) -> PyResult<Bound<'_, PyModule>> {
    let code = CString::new(DRIVER).expect("driver has no NUL");
    PyModule::from_code(py, &code, c"rosup_colcon_bridge.py", c"rosup_colcon_bridge")
}

impl ColconPluginTask {
    /// The colcon plugin for `build_type`, if colcon and such a plugin are
    /// importable.
    pub fn find(build_type: &str) -> Result<Option<Self>, TaskError> {
        preinitialize();
        Python::attach(|py| -> PyResult<Option<Self>> {
            let found = driver(py)?.call_method1("find", (build_type, "build"))?;
            Ok((!found.is_none()).then(|| Self {
                build_type: build_type.to_owned(),
            }))
        })
        .map_err(|e| TaskError::Other(format!("colcon plugin lookup failed: {e}")))
    }

    fn run(&self, ctx: &BuildContext, verb: &str) -> Result<(), TaskError> {
        let merge_install = !ctx.install_base.ends_with(&ctx.pkg_name);
        let request = Request {
            package: &ctx.pkg_name,
            source_path: &ctx.source_path,
            build_base: &ctx.build_base,
            install_base: &ctx.install_base,
            symlink_install: ctx.symlink_install,
            merge_install,
            cmake_args: &ctx.cmake_args,
            build_dependencies: ctx
                .dep_install_paths
                .iter()
                .filter_map(|p| p.file_name().and_then(|n| n.to_str()))
                .collect(),
            runtime_dependencies: &ctx.runtime_deps,
            dependency_prefixes: ctx
                .dep_install_paths
                .iter()
                .map(|p| {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    (name, p.display().to_string())
                })
                .collect(),
        };
        let request =
            serde_json::to_string(&request).map_err(|e| TaskError::Other(e.to_string()))?;
        let env = serde_json::to_string(&ctx.env).map_err(|e| TaskError::Other(e.to_string()))?;
        let cmd = format!("colcon {verb} task for {}", self.build_type);
        let _serial = RUN.lock().unwrap_or_else(|e| e.into_inner());
        preinitialize();
        let rc = Python::attach(|py| -> PyResult<i32> {
            augment_workspace(py)?;
            driver(py)?
                .call_method1("run", (&self.build_type, verb, request, env))?
                .extract()
        })
        .map_err(|e| TaskError::Other(format!("{cmd} raised: {e}")))?;
        if rc == 0 {
            Ok(())
        } else {
            Err(TaskError::CommandFailed { cmd, code: rc })
        }
    }
}

impl BuildTask for ColconPluginTask {
    fn build(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        self.run(ctx, "build")
    }

    fn test(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        self.run(ctx, "test")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires colcon with colcon-ros; run with `just test-pyo3`"]
    fn finds_registered_colcon_plugins() {
        assert!(ColconPluginTask::find("ament_cmake").unwrap().is_some());
        assert!(ColconPluginTask::find("no_such_type").unwrap().is_none());
    }

    fn mock_context(tmp: &std::path::Path, name: &str) -> BuildContext {
        let dep = tmp.join("install/dep_a");
        std::fs::create_dir_all(&dep).unwrap();
        BuildContext {
            pkg_name: name.to_owned(),
            source_path: tmp.join("src").join(name),
            build_base: tmp.join("build").join(name),
            install_base: tmp.join("install").join(name),
            symlink_install: false,
            cmake_args: Vec::new(),
            cargo_args: vec![],
            workspace_root: None,
            parallel_jobs: None,
            dep_install_paths: vec![dep],
            env: std::env::vars().collect(),
            python_version: None,
            runtime_deps: Vec::new(),
        }
    }

    /// The interpreter reads and writes files as UTF-8 even under the C
    /// locale (run with `LC_ALL=C` to exercise it).
    #[test]
    #[ignore = "requires libpython; run with `just test-pyo3`"]
    fn pyo3_bridge_interpreter_uses_utf8() {
        preinitialize();
        let encoding: String = Python::attach(|py| {
            py.import("locale")
                .unwrap()
                .call_method1("getpreferredencoding", (false,))
                .unwrap()
                .extract()
                .unwrap()
        });
        assert_eq!(encoding.to_lowercase().replace('-', ""), "utf8");
    }

    /// A mock colcon plugin (fixture `colcon_mock_plugin`) is found through
    /// its entry point and run with rosup's context.
    #[test]
    #[ignore = "requires colcon-core; run with `just test-pyo3`"]
    fn runs_a_mock_colcon_plugin() {
        let plugin = crate::test_helpers::fixture_path("colcon_mock_plugin");
        preinitialize();
        Python::attach(|py| {
            py.import("sys")
                .unwrap()
                .getattr("path")
                .unwrap()
                .call_method1("insert", (0, plugin.display().to_string()))
                .unwrap();
        });
        let task = ColconPluginTask::find("mock")
            .unwrap()
            .expect("mock plugin found");

        // colcon's identification and augmentation see the whole workspace.
        let ws = crate::test_helpers::fixture_path("workspaces/list_ws/src");
        set_workspace(vec![ws.join("cpp_pkg"), ws.join("py_pkg")]);

        let tmp = tempfile::TempDir::new().unwrap();
        let ctx = mock_context(tmp.path(), "mock_pkg");
        std::fs::create_dir_all(&ctx.source_path).unwrap();
        task.build(&ctx).unwrap();
        let share = ctx.install_base.join("share/mock_pkg");
        assert_eq!(
            std::fs::read_to_string(share.join("mock_built")).unwrap(),
            "dep_a"
        );
        assert_eq!(
            std::fs::read_to_string(share.join("mock_workspace")).unwrap(),
            "cpp_pkg,py_pkg"
        );

        let ctx = mock_context(tmp.path(), "mock_fail");
        std::fs::create_dir_all(&ctx.source_path).unwrap();
        assert!(matches!(
            task.build(&ctx),
            Err(TaskError::CommandFailed { code: 3, .. })
        ));
    }
}
