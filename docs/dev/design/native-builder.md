# Native Builder Architecture

A Rust-native build engine replacing colcon delegation, with DSV-based
environment setup, incremental builds via fingerprinting, and colcon
plugin compatibility.

This document is the authoritative design for the native build engine.
`colcon-rewrite.md` is the original proposal and `pyo3-plugin-bridge.md` is
the feasibility study for the Python bridge; where they differ from this
document, this document wins.

## Status

The building blocks of the native engine live in
`crates/rosup-core/src/build/` and are implemented and unit-tested:
topological ordering (`topo.rs`), package selection (`selection.rs`), the
`ament_cmake` and `ament_python` build tasks (`task/`), the colcon
post-install hook layer (`post_install.rs`), the top-level install scripts
including colcon's `_local_setup_util_sh.py` (`install_scripts.rs`), the DSV
parser and environment builder (`dsv.rs`), fingerprinting
(`fingerprint.rs`), and the parallel executor (`executor.rs`).

They run `rosup build` / `rosup test` by default since Phase 3.8
(`--colcon`, `[build] engine = "colcon"` or `ROSUP_BUILD_ENGINE=colcon`
choose colcon). A build type with no native task falls back to colcon
for that package (`task/colcon_fallback.rs`). Colcon plugins run
through the PyO3 bridge (`task/pyo3_bridge.rs`, cargo feature `pyo3`) or a
`rosup-task-<type>` executable. The compatibility suite
(`docs/dev/phases/7-testing.md` 7.3) passes, and the workspace smoke tests
(7.4) record the comparison on Autoware and two Rust + CUDA workspaces.

The `ament_cmake` task also builds plain `cmake` packages. As colcon-ros
does, it adds every `AMENT_PREFIX_PATH` entry to `CMAKE_PREFIX_PATH`,
leaves `BUILD_TESTING` to the package default, and reconfigures when the
cache or build file is missing or the arguments changed.

---

## Overview

```
rosup build --native
  │
  ├─ 1. Discover packages    (colcon_scan)
  ├─ 2. Parse deps & topo    (BuildGraph, topo.rs)
  ├─ 3. Apply selection      (apply_selection, selection.rs)
  ├─ 4. For each ready package (Executor, executor.rs):
  │     ├─ 4a. Fingerprint check → report Cached if unchanged (fingerprint.rs)
  │     ├─ 4b. Build env from deps' DSV files (dsv.rs)
  │     ├─ 4c. Resolve and run the build task (see §3):
  │     │      built-in → subprocess → PyO3 → error
  │     │      (built-in tasks run post_install() themselves: hook/ dir,
  │     │       package.dsv, colcon-core/packages, ament index extras)
  │     └─ 4d. Save fingerprint
  └─ 5. Generate top-level install scripts once (install_scripts.rs)
```

---

## 1. DSV Parser and Environment Builder

### DSV format

Each `.dsv` file contains semicolon-separated entries:

```
action;VARIABLE;suffix
```

### All DSV actions (from colcon source)

| Action                            | Meaning                                                             |
|-----------------------------------|---------------------------------------------------------------------|
| `prepend-non-duplicate`           | Prepend `<prefix>/<suffix>` to `$VAR` (skip if already present)     |
| `prepend-non-duplicate-if-exists` | Same, but only if the path exists on disk                           |
| `append-non-duplicate`            | Append instead of prepend                                           |
| `set`                             | Set `$VAR = <suffix>` (override)                                    |
| `set-if-unset`                    | Set `$VAR = <suffix>` only if not already set                       |
| `source`                          | Source a shell script (used in shell-level DSV, not in env builder) |

### Rust implementation

```rust
/// A parsed DSV entry.
pub struct DsvEntry {
    pub action: DsvAction,
    pub variable: String,
    pub suffix: String,  // empty = the prefix itself
}

pub enum DsvAction {
    PrependNonDuplicate,
    PrependNonDuplicateIfExists,
    AppendNonDuplicate,
    Set,
    SetIfUnset,
    Source,  // skipped in env builder (shell-only)
}

/// Build the environment for a package by reading its deps' DSV files.
///
/// For each dep (in topological order), reads `local_setup.dsv` and
/// `package.dsv`, then applies each entry to the env HashMap.
pub fn build_package_env(
    dep_install_paths: &[(String, PathBuf)],
    base_env: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut env = base_env.clone();

    for (dep_name, install_path) in dep_install_paths {
        // Read local_setup.dsv (ament hooks: AMENT_PREFIX_PATH, PATH, LD_LIBRARY_PATH)
        let local_dsv = install_path.join("share").join(dep_name).join("local_setup.dsv");
        apply_dsv_file(&local_dsv, install_path, &mut env);

        // Read package.dsv (colcon hooks: CMAKE_PREFIX_PATH, PKG_CONFIG_PATH)
        let pkg_dsv = install_path.join("share").join(dep_name).join("package.dsv");
        apply_dsv_file(&pkg_dsv, install_path, &mut env);
    }

    env
}

fn apply_dsv_file(
    dsv_path: &Path,
    prefix: &Path,
    env: &mut HashMap<String, String>,
) {
    // Read and parse each line
    // For `source` entries: read the referenced .dsv file recursively
    // For other entries: apply the action to env
}
```

This replaces the 25-second bash subprocess with a ~1ms Rust operation.

---

## 2. Incremental Builds via Fingerprinting

### What to fingerprint per package

| Input                             | How to hash                                    | Why                                     |
|-----------------------------------|------------------------------------------------|-----------------------------------------|
| `package.xml`                     | SHA-256 of content                             | Dep changes trigger rebuild             |
| `CMakeLists.txt`                  | SHA-256 of content                             | Build config changes                    |
| Source files (`src/`, `include/`) | SHA-256 over each file's mtime+size (sorted by path) | Faster than full content hash     |
| `rosup.toml` build config         | SHA-256 of `cmake_args` and `symlink_install`  | Config changes trigger rebuild          |
| Dependency fingerprints           | SHA-256 of `(dep name, dep summary hash)` pairs, sorted by name; workspace members only | Dep rebuild triggers downstream rebuild |

A missing file (for example `CMakeLists.txt` in an `ament_python` package)
hashes to the empty string.

### Fingerprint file

Stored at `<build_base>/.rosup_fingerprint`, i.e.
`build/<pkg>/.rosup_fingerprint`. The values are bare lowercase hex SHA-256
digests, with no algorithm prefix and no timestamp. This is exactly what
`serialize_fingerprint()` in `fingerprint.rs` writes:

```toml
[fingerprint]
package_xml = "5d41402abc4b2a76..."
cmake_lists = "9f86d081884c7d65..."
source_hash = "2c26b46b68ffc68f..."
build_config = "fcde2b2edba56bf4..."
dep_hash = "e3b0c44298fc1c14..."
```

(Each value is a full 64-character digest; they are shortened here.)

A file that is missing, unparsable, or lacks any of the five keys is treated
as "no previous fingerprint".

### Build decision

```rust
pub fn should_rebuild(inputs: &FingerprintInputs<'_>, build_base: &Path) -> bool {
    let new_fp = Fingerprint::compute(inputs);
    match Fingerprint::load(build_base) {
        None => true,                 // never built, or unreadable file
        Some(old_fp) => old_fp != new_fp,
    }
}
```

`Fingerprint::summary_hash()` collapses a package's fingerprint into one hash;
downstream packages feed it into their `dep_hash`, so a rebuilt dependency
invalidates its dependents. The fingerprint is saved only after a successful
build.

### Interaction with cmake's own caching

cmake has its own incremental build via `CMakeCache.txt` and dependency
tracking. Our fingerprint is a **coarser gate**: if the fingerprint
hasn't changed, we skip the entire cmake invocation (configure + build +
install). If it has changed, we run cmake which then uses its own fine-
grained tracking to do minimal work.

```
rosup fingerprint unchanged → skip entirely (0ms)
rosup fingerprint changed → run cmake → cmake skips unchanged targets (~0.1s)
```

This two-level approach gives us the best of both worlds.

---

## 3. Plugin System for 3rd Party Build Types

### Task resolution order

This is the single task-resolution order for the native engine.
`colcon-rewrite.md` and `pyo3-plugin-bridge.md` defer to it. When rosup
encounters a package whose `<build_type>` is `T`:

1. **Built-in task** compiled into rosup: `ament_cmake` (`ros.ament_cmake`)
   or `ament_python` (`ros.ament_python`).
2. **Subprocess plugin**: an executable named `rosup-task-<T>` on `$PATH`
   (phase 3.4).
3. **PyO3 bridge**: an installed colcon Python plugin registered for `T`
   under the `colcon_core.task.build` entry point group, available only when
   rosup is compiled with the `pyo3` cargo feature (phase 3.3).
4. **Error**: "unsupported build type: T". The user can fall back to
   `rosup build --colcon` for the whole workspace.

There is no per-package colcon fallback inside the native engine: mixing a
per-package `colcon build --packages-select` into a native build would
reintroduce the per-package colcon start-up cost this engine exists to
remove.

A built-in plain `cmake` task (for non-ROS CMake packages with
`<build_type>cmake</build_type>`) is **not implemented**. It is a possible
future addition; until then such packages go through steps 2 and 3 like any
other non-built-in type.

The dispatch function does not exist yet; it is part of phase 3.5. A sketch:

```rust
fn resolve_build_task(build_type: &str) -> Result<Box<dyn BuildTask>, TaskError> {
    match build_type {
        // 1. Built-in tasks (compiled into rosup)
        "ament_cmake" | "ros.ament_cmake" => Ok(Box::new(AmentCmakeBuildTask)),
        "ament_python" | "ros.ament_python" => Ok(Box::new(AmentPythonBuildTask)),

        // 2. Subprocess plugins (rosup-task-<type> on $PATH)
        _ if find_subprocess_plugin(build_type).is_some() => {
            Ok(Box::new(SubprocessTask::new(build_type)))
        }

        // 3. PyO3 bridge (colcon Python plugins)
        #[cfg(feature = "pyo3")]
        _ if find_pyo3_plugin(build_type).is_some() => {
            Ok(Box::new(PyO3Task::new(build_type)))
        }

        // 4. Error
        _ => Err(TaskError::Other(format!("unsupported build type: {build_type}"))),
    }
}
```

### Built-in tasks share a common post-install step

Each built-in task calls `post_install::post_install()` at the end of its
own `build()`, after `cmake --install` or `pip install` has finished. It
generates the colcon layer that cmake and pip do not produce:

```rust
pub fn post_install(
    install_base: &Path,
    pkg_name: &str,
    runtime_deps: &[String],
    ament_prefix_path: Option<&str>,
) -> Result<(), PostInstallError> {
    let hooks = generate_colcon_hooks(install_base, pkg_name)?; // hook/*.{dsv,sh}
    write_package_dsv(install_base, pkg_name, &hooks)?;         // overwrites ament's package.dsv
    write_package_shell_scripts(install_base, pkg_name, &hooks)?; // package.{sh,bash,zsh}
    write_runtime_deps(install_base, pkg_name, runtime_deps)?;  // share/colcon-core/packages/<pkg>
    write_ament_index_entries(install_base, pkg_name, runtime_deps, ament_prefix_path)?;
                                    // parent_prefix_path, package_run_dependencies
    write_catkin_marker(install_base)?;                         // .catkin
    Ok(())
}
```

The ament layer is not touched by `post_install()`. For `ament_cmake`
packages, `cmake --install` already produces it. For `ament_python`
packages, where pip does not, the task itself writes `package.xml`, the
ament index `packages/<pkg>` marker (`ament_index.rs`), and the
`environment/` hooks and `local_setup.*` files (`environment.rs`) before
calling `post_install()`.

Saving the fingerprint is **not** part of `post_install()`. The executor's
build closure saves it after the task returns successfully (step 4d in the
overview).

### Subprocess plugin protocol

This is a proposal; the protocol is implemented in phase 3.4. It is the
only subprocess protocol definition; `colcon-rewrite.md` points here.

External plugins are standalone binaries named `rosup-task-<build_type>`.
rosup passes the build context as a single JSON object on stdin:

```json
{
  "action": "build",
  "pkg_name": "my_rust_pkg",
  "source_path": "/ws/src/my_rust_pkg",
  "build_base": "/ws/build/my_rust_pkg",
  "install_base": "/ws/install/my_rust_pkg",
  "symlink_install": true,
  "env": {
    "CMAKE_PREFIX_PATH": "/ws/install/dep_a:/opt/ros/humble",
    "AMENT_PREFIX_PATH": "..."
  }
}
```

The plugin does its work (cargo build, etc.) and reports the result through
its exit code alone: 0 is success, anything else is failure. Its stdout and
stderr are treated as build log output and are not parsed. After a
successful exit, rosup runs `post_install()` to generate the colcon layer.

### PyO3 plugin bridge

For existing colcon Python plugins (e.g. `ros.ament_cargo`), rosup
loads them via PyO3:

```rust
fn build_via_pyo3(build_type: &str, ctx: &BuildContext) -> Result<()> {
    Python::with_gil(|py| {
        // Load plugin class from entry points
        let task = load_colcon_plugin(py, build_type)?;
        // Construct TaskContext
        let context = build_task_context(py, ctx)?;
        task.call_method1("set_context", (context,))?;
        // Run build synchronously
        let asyncio = py.import("asyncio")?;
        asyncio.call_method1("run", (task.call_method0("build")?,))?;
        Ok(())
    })?;
    // Run our post_install to add colcon hooks
    post_install(ctx)
}
```

---

## 4. Parallel Executor

Implemented in `executor.rs`. It uses plain `std` threads, not an async
runtime: worker threads are spawned inside `std::thread::scope` (so they can
borrow the build closure) and report back over an `mpsc` channel. The main
thread owns the `BuildGraph` and does all scheduling.

```rust
pub enum OnError {
    Stop,           // stop spawning new jobs, wait for running ones, return
    SkipDownstream, // --continue-on-error: skip dependents of the failed
                    // package, keep building independent packages
}

pub enum BuildOutcome { Built, Cached }   // returned by the build closure

pub enum BuildResult {
    Success { name: String, duration: Duration },
    Cached  { name: String },
    Failed  { name: String, error: String, duration: Duration },
    Skipped { name: String, reason: String },   // downstream of a failure
}

pub struct Executor {
    pub max_workers: usize,
    pub on_error: OnError,
}

impl Executor {
    pub fn execute<F, P>(&self, graph: &mut BuildGraph, build_fn: F, progress_fn: P)
        -> BuildSummary
    where
        F: Fn(&PackageNode) -> Result<BuildOutcome, String> + Send + Sync,
        P: FnMut(&ProgressEvent);
}
```

The scheduling loop in `execute()`:

1. Unless spawning has been stopped, take up to `max_workers - active_jobs`
   packages from `graph.ready()`, call `graph.mark_dispatched()` on each so
   it is not returned again, emit `ProgressEvent::Starting`, and spawn a
   scoped thread that runs `build_fn` and sends the outcome on the channel.
2. If no jobs are active and nothing is ready, exit the loop.
3. Otherwise block on the channel for one result.
   - `Ok(Built)` / `Ok(Cached)`: `graph.mark_done()` releases dependents;
     record `Success` or `Cached`; emit `ProgressEvent::Finished`.
   - `Err(message)`: record `Failed`; emit `ProgressEvent::Failed`. With
     `OnError::Stop`, no new jobs are spawned and the loop drains the jobs
     already running. With `OnError::SkipDownstream`, `graph.mark_failed()`
     removes the failed package's transitive dependents and each is
     recorded as `Skipped` with the reason "dependency <name> failed".

`execute()` returns a `BuildSummary` holding all results and the total
duration, with `succeeded()`, `cached()`, `failed()`, `skipped()`, and
`has_failures()` helpers.

The fingerprint check lives inside `build_fn`: the closure returns
`Ok(BuildOutcome::Cached)` without running the task when
`should_rebuild()` is false.

### Progress output

```
[1/455] Building autoware_cmake...
[2/455] Building autoware_lint_common...
[3/455] Building autoware_utils_math... (parallel with 2)
...
[455/455] Building autoware_launch...

Summary: 455 packages finished [42.3s] (23 cached)
```

Packages skipped by fingerprint show as "cached" in the summary.

---

## 5. Top-Level Install Scripts

After all packages are built, generate the scripts that users source
to activate the workspace (`source install/setup.bash`).

### Why dynamic discovery is required

Both ament and colcon use **dynamic package discovery at source-time**:

- **Ament** (`/opt/ros/humble/`): `_local_setup_util.py` scans
  `share/ament_index/resource_index/packages/` for marker files.
  When `apt install ros-humble-nav2-core` adds a new marker, the next
  `source setup.bash` picks it up automatically.

- **Colcon** (workspace `install/`): `_local_setup_util_sh.py` scans
  `share/colcon-core/packages/` or `<pkg>/share/colcon-core/packages/<pkg>`.
  Manually building and installing a new package into the prefix is
  picked up on next source.

A static shell script that hardcodes `source pkg_a/package.sh &&
source pkg_b/package.sh` would **lose this dynamic discovery**. Users
who install additional packages after the build would not see them.

### Decision: Python helper for source-time, DSV parser for build-time

| Context                                         | Method             | Dynamic?              | Performance |
|-------------------------------------------------|--------------------|-----------------------|-------------|
| **Build-time** env setup (step 4b)              | DSV parser in Rust | No (exact deps known) | ~1ms        |
| **Source-time** env setup (`source setup.bash`) | Python helper      | Yes (scans directory) | ~0.5s       |

The DSV parser handles build-time (where performance matters and deps
are known). The Python helper handles source-time (where dynamic
discovery matters and the ~0.5s cost is acceptable for a one-time
interactive operation).

### Implementation

Implemented in `install_scripts.rs` (`generate_install_scripts()`), which
runs once after all packages are built:

- Ship colcon's `_local_setup_util_sh.py` to `install/` verbatim (embedded from
  `install_scripts_local_setup_util_sh.py`).
  This guarantees compatibility with colcon's ecosystem (e.g.
  `colcon test-result`, IDE integrations that source the workspace).
- Generate `install/setup.{bash,sh,zsh}` — sources chained prefixes
  then calls `local_setup`.
- Generate `install/local_setup.{bash,sh,zsh}` — invokes the Python
  helper to get topological ordering.
- Generate `install/.colcon_install_layout` containing `"isolated"`.
- Generate `install/COLCON_IGNORE`.

---

## 6. Full Build Flow

```
rosup build --native
  │
  ├─ Load rosup.toml
  ├─ Discover packages (colcon_scan)
  ├─ Parse package.xml → PackageNode (name, build_type, deps)
  ├─ Apply selection (--packages-select/skip/up-to)
  ├─ Build dependency graph (BuildGraph)
  ├─ Load base env (source overlays via DSV)
  │
  ├─ Executor::execute — for each package (parallel, respecting deps):
  │   ├─ Check fingerprint → return Cached if unchanged
  │   ├─ Build env from deps' DSV files (Rust, ~1ms)
  │   ├─ Resolve and run the build task (built-in → subprocess → PyO3 → error):
  │   │   ├─ ament_cmake: cmake configure → build → install → post_install()
  │   │   ├─ ament_python: pip install → ament layer → post_install()
  │   │   └─ others: subprocess or PyO3 plugin, then post_install()
  │   └─ Save fingerprint (on success only)
  │
  ├─ Generate top-level install scripts once: setup.*, local_setup.*,
  │  and colcon's _local_setup_util_sh.py (Python is needed at source time)
  └─ Print summary (built/cached/failed/skipped)
```

---

## Implementation Order

| Step | What                                 | Deps    | Status                      |
|------|--------------------------------------|---------|-----------------------------|
| A    | DSV parser + env builder             | none    | Done (`dsv.rs`)             |
| B    | Fingerprint + skip logic             | none    | Done (`fingerprint.rs`)     |
| C    | Colcon hook generation (`hook/` dir) | A       | Done (`post_install.rs`)    |
| D    | Top-level install scripts            | A, C    | Done (`install_scripts.rs`) |
| E    | Parallel executor                    | none    | Done (`executor.rs`)        |
| F    | PyO3 bridge                          | E       | Done (`task/pyo3_bridge.rs`) |
| G    | Subprocess plugin protocol           | E       | Done (`task/subprocess.rs`) |
| H    | Wire into `rosup build` (`--native`) | A–E     | Done (`engine.rs`)          |

The native engine became the default in Phase 3.8, after the 7.4 smoke
results (`docs/dev/phases/7-testing.md`) and the per-package colcon fallback.
