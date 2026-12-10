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

use std::ffi::CString;
use std::path::PathBuf;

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


class _Context:
    pass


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

/// A colcon build plugin run in-process.
pub struct ColconPluginTask {
    build_type: String,
}

fn driver(py: Python<'_>) -> PyResult<Bound<'_, PyModule>> {
    let code = CString::new(DRIVER).expect("driver has no NUL");
    PyModule::from_code(py, &code, c"rosup_colcon_bridge.py", c"rosup_colcon_bridge")
}

impl ColconPluginTask {
    /// The colcon plugin for `build_type`, if colcon and such a plugin are
    /// importable.
    pub fn find(build_type: &str) -> Result<Option<Self>, TaskError> {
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
        let rc = Python::attach(|py| -> PyResult<i32> {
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
}
