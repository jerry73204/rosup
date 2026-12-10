# Colcon Rewrite in Rust — Design Proposal

> **Status:** This is the original proposal for replacing colcon delegation
> with a Rust build engine. `native-builder.md` is the authoritative design
> and supersedes this document wherever the two differ (task resolution
> order, subprocess protocol, executor). The engine's building blocks are
> implemented in `crates/rosup-core/src/build/` but are not yet wired into
> `rosup build`, which still delegates to colcon; see
> `docs/phases/3-build.md` 3.3–3.5 and `docs/phases/7-testing.md` 7.3.
> `colcon-build-architecture.md` and `colcon-install-layout.md` are
> reference studies of colcon itself.

## Why rewrite

Colcon is ~27 Python packages with a plugin system based on `setuptools`
entry points. It works but has drawbacks:

- **Startup overhead** — Python import + plugin discovery takes 0.5–1s
  before any work begins. On a 5-package workspace, colcon's overhead
  dominates actual build time.
- **Plugin fragility** — Python version upgrades, pip conflicts, and
  virtualenv mismatches routinely break colcon installs.
- **No binary distribution** — colcon is pip-installed, not a standalone
  binary. Users must maintain a Python environment.
- **Limited parallelism** — Python's GIL constrains the executor. The
  parallel executor uses asyncio subprocess, which is fine for I/O-bound
  work (waiting on cmake) but adds overhead for coordination.

rosup is already a Rust binary. Embedding colcon's build logic in Rust
eliminates the Python dependency for the core build pipeline while keeping
the option to load Python plugins for exotic package types.

---

## Scope: what to rewrite, what to keep

### Rewrite in Rust (core pipeline)

| Component                 | Why                                                   |
|---------------------------|-------------------------------------------------------|
| Package discovery         | Already done (`colcon_scan`)                          |
| Package identification    | Already done (`package_xml` parser)                   |
| Topological ordering      | Simple graph algorithm, no plugin needed              |
| Package selection         | `--packages-select`, `--packages-skip`, etc.          |
| Build tasks: ament_cmake  | Invokes `cmake` + `cmake --build` + `cmake --install` |
| Build tasks: ament_python | Invokes `pip install` or `python setup.py`            |
| Environment scripts       | Generate `local_setup.{bash,zsh,fish}`                |
| Ament index               | Write marker files to `share/ament_index/`            |
| Executor                  | Parallel dep-aware job scheduler                      |

### Keep as external (Python plugins via PyO3)

| Component                 | Why                                                   |
|---------------------------|-------------------------------------------------------|
| colcon-cargo-ros2         | Rust + ROS 2 message bindings — complex, already PyO3 |
| colcon-ros2-rust          | Alternative Rust build support                        |
| Custom enterprise plugins | Can't predict what users have installed               |
| catkin build type         | ROS 1 legacy, not worth rewriting                     |

---

## Architecture

### Everything is a plugin

In colcon, `ament_cmake` and `ament_python` are NOT part of the core —
they live in `colcon-ros` and `colcon-cmake` as plugins. The core only
defines `TaskExtensionPoint`. Every build type is a plugin, including the
"standard" ones.

rosup follows the same principle. The build core defines a trait, and all
build types implement it — including the built-in ones:

```rust
pub trait BuildTask: Send + Sync {
    /// Build the package from source.
    fn build(&self, ctx: &BuildContext) -> Result<()>;
    /// Run the package's tests.
    fn test(&self, ctx: &TestContext) -> Result<()>;
}
```

### Built-in tasks (compiled into rosup)

These cover ~95% of ROS 2 packages and have zero overhead:

- `AmentCmakeBuildTask` — cmake configure/build/install + colcon post-install layer
- `AmentPythonBuildTask` — pip install + ament layer + colcon post-install layer

A built-in plain `cmake` task (non-ROS CMake packages) was part of the
original proposal but is **not implemented**; it remains a possible future
addition.

### External task plugins (loaded at runtime)

For package types not handled by built-in tasks (e.g. `ros.cargo_ros2`),
rosup loads external plugins.

#### Plugin loading options considered

| Option | Mechanism | Pros | Cons |
|--------|-----------|------|------|
| **A. Rust dylib** | `.so` loaded via `dlopen` | Fast, native | ABI instability across Rust versions |
| **B. WASM** | Sandboxed modules | Portable, safe | Slower, emerging ecosystem |
| **C. Subprocess** | Standalone binary, JSON protocol | Simple, language-agnostic, no ABI concerns | Process spawn overhead per package |
| **D. PyO3** | Load Python colcon plugins | Reuses existing ecosystem | Requires Python runtime |

#### Recommended: Option C (subprocess protocol)

Each plugin is a standalone binary named `rosup-task-<build_type>`:

```
rosup-task-cargo-ros2
rosup-task-catkin
rosup-task-custom-whatever
```

rosup discovers these on `$PATH` (like git's subcommand model) and passes
the build context as JSON. The protocol (field names, stdin-only input,
exit code as the result) is defined in `native-builder.md` §3, "Subprocess
plugin protocol"; this document does not define its own variant.

**Why subprocess over PyO3:**

- No Python runtime required for the 95% case (ament_cmake/ament_python)
- Any language can implement a plugin (Rust, Python, Go, shell script)
- No ABI stability concerns
- `colcon-cargo-ros2` could ship a `rosup-task-cargo-ros2` binary alongside
  the existing colcon plugin — same Rust code, two frontends
- Plugin crashes don't bring down rosup

**No per-package colcon fallback.** An earlier draft of this proposal
delegated unported build types to `colcon build --packages-select <pkg>`.
That has been dropped: it would bring back colcon's per-package start-up
cost inside a native build. Installed colcon plugins are reached through the
PyO3 bridge instead (`pyo3-plugin-bridge.md`), and `rosup build --colcon`
remains the escape hatch for the whole workspace.

### Task resolution order

The authoritative order is in `native-builder.md` §3:

1. Built-in task (`ament_cmake`, `ament_python`)
2. Subprocess plugin `rosup-task-<type>` on `$PATH`
3. PyO3 bridge to an installed colcon Python plugin (when built with the
   `pyo3` feature)
4. Error: "unsupported build type: T"

### Source tree layout

As implemented in `crates/rosup-core/src/build/` (files marked *planned*
do not exist yet):

```
build/
  mod.rs              — module declarations
  topo.rs             — PackageNode, BuildGraph (Kahn's algorithm)
  selection.rs        — --packages-select/skip/up-to logic
  executor.rs         — parallel dep-aware job scheduler (std threads)
  fingerprint.rs      — incremental build fingerprints
  dsv.rs              — DSV parser and per-package environment builder
  environment.rs      — ament environment/ hooks + local_setup.* (ament_python)
  ament_index.rs      — ament index package marker (ament_python)
  post_install.rs     — colcon hook/ layer, package.dsv, colcon-core/packages
  install_scripts.rs  — top-level setup.*, local_setup.*, _local_setup_util_sh.py
  task/
    mod.rs            — BuildTask trait, BuildContext, run_command
    ament_cmake.rs    — cmake configure/build/install
    ament_python.rs   — pip install + ament layer
    subprocess.rs     — external plugin via JSON protocol (planned, phase 3.4)
    pyo3_bridge.rs    — colcon Python plugins via PyO3 (planned, phase 3.3)
```

Package discovery stays in `init::colcon_scan()` and `package.xml` parsing in
`package_xml.rs`.

### CLI

```
rosup build [options]
  --native          Use rosup's native build engine
  --colcon          Delegate entirely to colcon (current behavior, default)
  --continue-on-error
  --merge-install
```

Neither flag exists yet (phase 3.5). `--colcon` stays the default until the
compatibility suite in `docs/phases/7-testing.md` 7.3 passes; after that
`--native` becomes the default and `--colcon` remains as an escape hatch.

---

## Topological Ordering

Straightforward Kahn's algorithm:

```rust
pub fn topological_sort(packages: &[PackageNode]) -> Result<Vec<&PackageNode>> {
    // 1. Build adjacency list + in-degree map
    // 2. Queue all packages with in-degree 0
    // 3. Pop from queue, decrement neighbors' in-degree
    // 4. When neighbor reaches 0, add to queue
    // 5. Error if cycle detected (remaining nodes > 0)
}

pub struct PackageNode {           // as implemented in topo.rs
    pub name: String,
    pub path: PathBuf,
    pub build_type: Option<String>,   // from <export><build_type>
    pub build_deps: HashSet<String>,  // depend, build_depend, buildtool_depend
    pub all_deps: HashSet<String>,    // including run and test deps
}
```

Colcon sorts alphabetically within each "ready" batch for determinism.
We should match this.

---

## Build Tasks

### ament_cmake

The most common package type. Steps:

```rust
fn build_ament_cmake(ctx: &BuildContext) -> Result<()> {
    let build_dir = ctx.build_base.join(&ctx.pkg.name);
    let install_dir = ctx.install_base.join(&ctx.pkg.name);

    // 1. Configure
    let mut cmake_args = vec![
        ctx.pkg.path.display().to_string(),
        format!("-DCMAKE_INSTALL_PREFIX={}", install_dir.display()),
        "-DBUILD_TESTING=OFF".to_string(),  // unless testing
    ];
    cmake_args.extend(ctx.cmake_args.iter().cloned());
    if ctx.symlink_install {
        cmake_args.push("-DAMENT_CMAKE_SYMLINK_INSTALL=1".to_string());
    }
    // Set CMAKE_PREFIX_PATH from resolved deps
    let prefix_path = ctx.dep_install_paths.join(":");
    cmake_args.push(format!("-DCMAKE_PREFIX_PATH={prefix_path}"));

    run("cmake", &cmake_args, &build_dir, &ctx.env)?;

    // 2. Build
    run("cmake", &["--build", ".", "--parallel", &ctx.jobs], &build_dir, &ctx.env)?;

    // 3. Install
    run("cmake", &["--install", "."], &build_dir, &ctx.env)?;

    // 4. Write ament index
    write_ament_index(&install_dir, &ctx.pkg.name)?;

    // 5. Generate environment hooks
    generate_env_hooks(&install_dir, &ctx.pkg)?;

    Ok(())
}
```

### ament_python

```rust
fn build_ament_python(ctx: &BuildContext) -> Result<()> {
    let install_dir = ctx.install_base.join(&ctx.pkg.name);

    // 1. Install Python package
    if ctx.symlink_install {
        run("pip", &["install", "--editable", ".", "--prefix", &install_dir],
            &ctx.pkg.path, &ctx.env)?;
    } else {
        run("pip", &["install", ".", "--prefix", &install_dir],
            &ctx.pkg.path, &ctx.env)?;
    }

    // 2. Copy package.xml
    fs::copy(
        ctx.pkg.path.join("package.xml"),
        install_dir.join("share").join(&ctx.pkg.name).join("package.xml"),
    )?;

    // 3. Write ament index
    write_ament_index(&install_dir, &ctx.pkg.name)?;

    // 4. Generate environment hooks
    generate_env_hooks(&install_dir, &ctx.pkg)?;

    Ok(())
}
```

---

## Parallel Executor

The original proposal sketched an async (tokio) `ParallelExecutor`. The
implementation in `executor.rs` does not use an async runtime: `Executor::execute`
spawns worker threads inside `std::thread::scope`, collects results over an
`mpsc` channel, and drives `BuildGraph::ready()` / `mark_dispatched()` /
`mark_done()` / `mark_failed()` from the main thread. Results are
`BuildResult::{Success, Cached, Failed, Skipped}`, and failure handling is
`OnError::Stop` or `OnError::SkipDownstream`. See `native-builder.md` §4 for
the full description.

---

## Environment Script Generation

After each package is installed, generate:

```
install/<pkg>/share/<pkg>/local_setup.bash
install/<pkg>/share/<pkg>/local_setup.sh
install/<pkg>/share/<pkg>/local_setup.zsh
install/<pkg>/share/ament_index/resource_index/packages/<pkg>
install/<pkg>/share/colcon-core/packages/<pkg>  (runtime deps list)
```

The `local_setup.bash` script:
```bash
# generated by rosup
AMENT_PREFIX_PATH="<install>/<pkg>:$AMENT_PREFIX_PATH"
PATH="<install>/<pkg>/bin:$PATH"
# ... library paths, python paths, etc.
```

The `share/colcon-core/packages/<pkg>` file:
```
dep1:dep2:dep3
```

This is the runtime dependency list used by prefix scripts to source deps
in the right order. Must match colcon's format for interoperability.

---

## Compatibility Strategy

These stages are internal to this proposal; they are not the numbered phases
in `docs/phases/`. The current tracking is in `docs/phases/3-build.md`
3.2–3.5 and `docs/phases/7-testing.md` 7.3.

### Stage 1: Hybrid (current + escape hatch)

Keep the current colcon delegation as the default. Add `--native` and
`--colcon` flags once the native tasks are wired in.

### Stage 2: Native for ament_cmake and ament_python

These two cover ~95% of ROS 2 packages. Test against real workspaces
(Autoware 455 packages) to verify output compatibility. Key test:
source colcon's output and rosup's output, diff the environment.

### Stage 3: Subprocess plugin protocol

Implement the JSON protocol defined in `native-builder.md` §3. Port
`colcon-cargo-ros2` to ship a `rosup-task-cargo-ros2` binary alongside the
existing colcon plugin.

### Stage 4: PyO3 bridge for unported plugins

Any package type with no built-in task and no `rosup-task-*` binary on
`$PATH` is built through the PyO3 bridge, which loads the installed colcon
Python plugin for that type (`pyo3-plugin-bridge.md`). This preserves
compatibility with existing colcon plugins without requiring changes to
them. If rosup is built without the `pyo3` feature, such packages are an
error and the user can fall back to `rosup build --colcon`.

---

## What NOT to rewrite

- **rosdep** — system package manager integration. Keep using the `rosdep`
  CLI. It's well-tested and handles OS-specific package mapping.
- **bloom** — release tooling. Orthogonal to the build pipeline.
- **ament_cmake** CMake modules — the actual CMake code that ament provides
  (`ament_cmake_auto`, `ament_cmake_pytest`, etc.). rosup just invokes cmake;
  the cmake modules are part of the ROS install.
- **catkin build type** — ROS 1 legacy. Support only through the PyO3
  bridge to `colcon-ros`'s catkin task.

---

## Risk Assessment

| Risk | Mitigation |
|------|-----------|
| Environment scripts don't match colcon's | Test by sourcing both and comparing env diff |
| ament_index format mismatch | Write integration test that colcon can read rosup's output |
| Missing cmake variables | Test against Autoware (heavy cmake usage) |
| Python package install differences | Test with ament_python packages that use launch files |
| Plugin loading breaks | `--colcon` escape hatch always available |
| Parallel executor race conditions | Stress test with large workspace + low worker count |
