# Builder Architecture — How rosup interacts with Colcon components

> **Status:** `rosup build` today runs the pipeline below by shelling out to
> colcon (`crates/rosup-core/src/builder.rs`). The native engine's building
> blocks in `crates/rosup-core/src/build/` are implemented and unit-tested
> but not yet wired in; see `native-builder.md` (authoritative design) and
> `docs/dev/phases/3-build.md` 3.3–3.5.

## The Build Pipeline

```
                    rosup build
                        │
         ┌──────────────┼──────────────┐
         │              │              │
    Phase 1:       Phase 2:       Phase 3:
    Check deps     Dep layer      Workspace
                   build          build
         │              │              │
    resolver.plan()  colcon build   colcon build
                   (.rosup/src/)  (workspace)
```

## Phase 2 & 3 in Detail: How colcon builds packages

### Step 1: Preparation (once)

colcon discovers packages, topo-sorts them, and creates **Job** objects.
Each Job gets:
- A task extension for its package type (e.g. `AmentCmakeBuildTask`)
- A `TaskContext` containing the package descriptor, build args, and a
  `dependencies` dict mapping dep name → install path
- A set of dependency job names (for the executor scheduler)

```python
# From build.py _get_jobs():
recursive_dependencies = OrderedDict()
for dep_name in decorator.recursive_dependencies:
    dep_path = os.path.join(install_base, dep_name)  # isolated mode
    recursive_dependencies[dep_name] = dep_path

task_context = TaskContext(
    pkg=pkg, args=package_args,
    dependencies=recursive_dependencies)

job = Job(
    identifier=pkg.name,
    dependencies=set(recursive_dependencies.keys()),
    task=extension, task_context=task_context)
```

All jobs are created upfront. The executor then runs them respecting
dependency ordering.

**rosup equivalent:** `BuildGraph` in `build/topo.rs` + `BuildContext`.

### Step 2: Execute jobs (per package, in dependency order)

The executor runs each Job. For parallel execution, multiple independent
jobs can run simultaneously. Each job calls `task.build()` which runs
these steps:

#### 2a. Set up the build environment

**This is the key interaction.** The task generates a shell script that
sources all the package's dependencies' `package.sh` scripts. It then
executes this script and captures the resulting environment.

```python
# From CmakeBuildTask.build():
env = await get_command_environment(
    'build', args.build_base, self.context.dependencies)
```

`get_command_environment()` generates a temporary shell script:
```bash
# colcon_command_prefix_build.sh (auto-generated per package):
. install/pkg_a/share/pkg_a/package.sh
. install/pkg_b/share/pkg_b/package.sh
```

Then runs `. script.sh && env -0` in a subprocess and parses the
null-separated output into an environment dict.

The result: `CMAKE_PREFIX_PATH`, `AMENT_PREFIX_PATH`, `LD_LIBRARY_PATH`,
`PKG_CONFIG_PATH`, etc. — all properly layered from the dependency chain.

**rosup's current approach:** In colcon delegation mode, rosup constructs
`AMENT_PREFIX_PATH` manually. This works because colcon handles the per-
package env internally.

**rosup's native builder:** Replicates this per-package environment setup
by reading the dependencies' DSV files in Rust (`build/dsv.rs`,
`build_package_env()`); see "The critical path" below.

#### 2b. Run cmake configure + build + install

```
cmake <source_dir> -DCMAKE_INSTALL_PREFIX=<install> ...  # using env from 2a
cmake --build <build_dir>
cmake --install <build_dir>
```

ament_cmake generates during install:
- `share/<pkg>/environment/` — ament hooks
- `share/<pkg>/local_setup.{bash,sh,zsh,dsv}`
- `share/<pkg>/package.{bash,sh,zsh,dsv,xml}`
- `share/<pkg>/cmake/` — CMake config files
- `share/ament_index/` — ament index entries

**rosup equivalent:** `AmentCmakeBuildTask` (`build/task/ament_cmake.rs`).

#### 2c. Post-install: colcon adds its hooks

After cmake install, the build task:

1. **Creates colcon `hook/` scripts** — scans install dir and generates:
   - `hook/cmake_prefix_path.{dsv,sh}` — if `*Config.cmake` found
   - `hook/pkg_config_path.{dsv,sh}` — always
   - `hook/ros_package_path.{dsv,sh}` — always

2. **Calls `create_environment_scripts()`** — reads DSV files from both
   `environment/` and `hook/`, generates final `package.{bash,sh,zsh}`

3. **Writes `colcon-core/packages/<pkg>`** — runtime deps for topo sourcing

These files are generated per package, immediately after that package's
install step, inside the package's own build task. This means the next
package in the build order can source this package's `package.sh` in
step 2a. Only the top-level install scripts (Step 3) are generated once, at
the end of the whole build.

**rosup equivalent:** `post_install::post_install()` (`build/post_install.rs`),
called at the end of each built-in task's `build()`.

### Step 3: Top-level install scripts (once, after all packages)

After all jobs complete, `BuildVerb.main()` calls
`_create_prefix_scripts()`:

```python
# From build.py:
rc = execute_jobs(context, jobs, ...)
self._create_prefix_scripts(install_base, context.args.merge_install)
```

This generates:
- `install/setup.{bash,sh,zsh}` — sources chained prefixes (underlays)
  then `local_setup`
- `install/local_setup.{bash,sh,zsh}` — calls `_local_setup_util_sh.py`
- `install/_local_setup_util_sh.py` — Python script that reads
  `colcon-core/packages/` files, topo-sorts, reads DSV files, and
  generates shell export commands

```bash
# local_setup.bash invocation:
_colcon_ordered_commands="$(python3 _local_setup_util_sh.py sh bash)"
eval "${_colcon_ordered_commands}"
```

**Python is required at source-time** (when a user runs
`source install/setup.bash`), not just build-time.

## What rosup needs to implement for native builds

All components below are implemented in `crates/rosup-core/src/build/` (or
existing modules) and unit-tested. What remains is wiring them into
`rosup build` (phase 3.5) plus the plugin paths (3.3 PyO3, 3.4 subprocess).

| Component                                    | rosup module                 |
|----------------------------------------------|------------------------------|
| Package discovery                            | `init::colcon_scan()`        |
| Package.xml parsing                          | `package_xml.rs`             |
| Topological sort                             | `build/topo.rs`              |
| Package selection                            | `build/selection.rs`         |
| ament index marker (ament_python)            | `build/ament_index.rs`       |
| ament env hooks (`environment/`, ament_python) | `build/environment.rs`     |
| cmake configure/build/install                | `build/task/ament_cmake.rs`  |
| pip install                                  | `build/task/ament_python.rs` |
| Build environment setup (2a)                 | `build/dsv.rs`               |
| colcon hooks (`hook/` dir) (2c)              | `build/post_install.rs`      |
| `package.dsv` / `package.{sh,bash,zsh}` (2c) | `build/post_install.rs`      |
| colcon runtime deps file (2c)                | `build/post_install.rs`      |
| Top-level install scripts (Step 3)           | `build/install_scripts.rs`   |
| Incremental build (fingerprints)             | `build/fingerprint.rs`       |
| Parallel executor                            | `build/executor.rs`          |

### The critical path: build environment (2a)

The most important piece is how rosup sets up the environment for each
package's cmake invocation. The colcon-delegating builder only sets
`AMENT_PREFIX_PATH` and lets colcon do the rest. The native engine must also
set `CMAKE_PREFIX_PATH`, `LD_LIBRARY_PATH`, `PKG_CONFIG_PATH`, etc.

Two approaches:

**A. Source the package.sh scripts (like colcon)**
```rust
// Generate: ". install/dep_a/share/dep_a/package.sh && env -0"
// Run in bash, capture env
let env = source_dep_scripts(&dep_install_paths)?;
// Pass env to cmake
```

This is exactly what colcon does via `get_command_environment()`. It
sources the `package.sh` for each dependency, captures the resulting
environment, and passes it to cmake. Pros: guaranteed compatible.
Cons: requires bash subprocess per build.

**B. Build env from DSV files directly (faster)**
```rust
// For each dep in topo order, read its DSV files and apply
let mut env = base_env.clone();
for dep in dep_install_paths {
    for dsv_entry in read_dsv_files(dep) {
        apply_dsv_action(&mut env, dsv_entry);
    }
}
// Pass env to cmake
```

Read the DSV files programmatically and apply the actions
(`prepend-non-duplicate`, `set`, etc.) in Rust. Pros: no subprocess,
faster. Cons: must handle all DSV action types correctly.

### Performance: why this matters

Measured on a single-package workspace:

| Step                             | Time       |
|----------------------------------|------------|
| Direct cmake reconfigure (no-op) | 0.1s       |
| Direct cmake --build (no-op)     | 0.015s     |
| Direct cmake --install (no-op)   | 0.004s     |
| **Total cmake (no-op)**          | **~0.12s** |
| **colcon build (no-op)**         | **~25s**   |
| **colcon overhead**              | **~24.9s** |

The 25s comes from colcon's `get_command_environment()` which sources
`package.sh` scripts in a bash subprocess for each package. The Python
interpreter startup and ROS env chain sourcing dominate.

**Approach B (DSV parsing in Rust) would eliminate this entirely.**
The no-op rebuild goes from 25s to ~0.2s. This is the primary
motivation for the native builder.

### Decision

**Approach B (DSV parsing) was chosen and is implemented in `build/dsv.rs`.** The DSV format is simple
(`action;VAR;suffix`), we already know all the action types, and
the performance win is massive. Correctness is to be verified by diffing
against Approach A's output (`docs/dev/phases/7-testing.md` 7.3).

Approach A (sourcing package.sh) is not implemented. If the compatibility
suite finds cases where DSV parsing does not produce identical results, it
could be added as an opt-in fallback; until then `rosup build --colcon` is
the escape hatch.
