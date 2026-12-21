# Phase 3 — Build and Test — DONE

`rosup build`, `rosup test`, `rosup clean`: the colcon-backed pipeline in use
today, the native Rust build engine that will replace it, build profiles,
and the shared artifact cache for external deps.

Merged from former phases 4 (build and test), 11 (native build engine),
14.6–14.7 (profiles, artifact cache).

Design: `docs/dev/design/native-builder.md` (engine architecture),
`docs/dev/design/builder-architecture.md` (how colcon builds, measured),
`docs/dev/design/colcon-install-layout.md`, `docs/dev/design/colcon-rewrite.md`,
`docs/dev/design/pyo3-plugin-bridge.md`, `docs/dev/design/build-profiles.md`,
`docs/dev/design/dependency-cache.md` ("Artifact cache").

---

## Done

### 3.1 colcon-backed build and test — DONE

**File:** `builder.rs`

- [x] Pipeline: ensure deps (Phase 2.5) → dep layer → workspace.
- [x] Dep layer: `colcon build --base-paths .rosup/src --build-base
  .rosup/build --install-base .rosup/install --packages-up-to <source deps>`;
  skipped when every needed source dep is already installed there;
  `--rebuild-deps` forces it. `--no-resolve` still builds already-fetched
  source deps.
- [x] Stale dep cleanup: a dep that became a workspace member is removed
  from `.rosup/install`.
- [x] Workspace: `AMENT_PREFIX_PATH` = `.rosup/install` + configured
  overlays (`setup.bash`, underlay first). If no overlays are configured,
  the project's own `install/` is sourced when present. Warns when
  `AMENT_PREFIX_PATH` is empty.
- [x] `[build]`: `cmake-args`, `parallel-jobs` (`--parallel-workers`),
  `symlink-install`; `[build.overrides.<pkg>]` → separate
  `--packages-select` invocation whose `cmake-args` replace the `[build]`
  ones.
- [x] CLI: `-p`, `--deps` (`--packages-up-to`), `--cmake-args`, `--release`,
  `--debug`.
- [x] `rosup test`: `colcon test` + `colcon test-result --verbose`;
  `--retest-until-pass N` (or `[test] retest-until-pass`);
  `[test] parallel-jobs`. Installs/fetches missing deps but does not build.
- [x] `rosup clean [--all] [--deps [--src]] [-p <pkg>]`.
- [x] colcon output streamed; exit codes propagated.

### 3.2 Native engine building blocks — DONE

**Directory:** `crates/rosup-core/src/build/` — not yet used by
`rosup build` (see 3.5).

- [x] `topo.rs` — `BuildGraph`: cycle check, ready set, dispatched/done/
  failed tracking; external deps ignored.
- [x] `selection.rs` — `select`, `skip`, `up_to` (transitive).
- [x] `ament_index.rs`, `environment.rs` — ament index markers, colcon
  runtime-deps file, per-package environment hooks and `local_setup.*`.
- [x] `task/ament_cmake.rs` — configure/build/install, skip configure when
  `CMakeCache.txt` exists, `ctest`.
- [x] `task/ament_python.rs` — `pip install --no-deps --prefix`
  (`--editable` with symlink install), `pytest`.
- [x] `post_install.rs` — colcon `hook/` layer (`cmake_prefix_path`,
  `pkg_config_path`[`_multiarch`], `ros_package_path`), `package.dsv`,
  `package.{sh,bash,zsh}`, `parent_prefix_path` and
  `package_run_dependencies` index entries.
- [x] `install_scripts.rs` — top-level `setup.*` / `local_setup.*`, colcon's
  `_local_setup_util_sh.py` shipped verbatim, `.colcon_install_layout`,
  `COLCON_IGNORE`.
- [x] `dsv.rs` — DSV parser and environment builder (all actions,
  recursive `source`, ament `.sh` → sibling `.dsv`).
- [x] `fingerprint.rs` — per-package SHA-256 of `package.xml`,
  `CMakeLists.txt`, source mtimes+sizes, build config, dep fingerprints;
  stored in `build/<pkg>/.rosup_fingerprint`.
- [x] `executor.rs` — dep-aware parallel executor (`std::thread::scope`),
  `OnError::Stop` / `SkipDownstream`, progress events, build summary.

---

## Open

### 3.3 PyO3 plugin bridge — DONE

**File:** `build/task/pyo3_bridge.rs`; design `pyo3-plugin-bridge.md`;
`just test-pyo3`

- [x] Discover plugins via `importlib.metadata.entry_points(group=
  "colcon_core.task.build")` (`ros.<type>` or `<type>`).
- [x] Build `PackageDescriptor`, `argparse.Namespace` (task defaults +
  request), `TaskContext`; `put_event_into_queue()` prints output events.
- [x] Run `asyncio.run(task.build())`; Python exceptions and non-zero
  return codes become task errors.
- [x] Optional cargo feature `pyo3` (rosup-core, forwarded by rosup);
  without it, unsupported build types error with a hint.
- [x] `ros.ament_cargo` (colcon-cargo-ros2) builds through the bridge
  (manual end-to-end check; needs cargo and colcon-cargo-ros2).

### 3.4 Subprocess plugin protocol — DONE

**File:** `build/task/subprocess.rs`; design `docs/dev/design/task-plugins.md`

- [x] JSON `TaskRequest` on stdin (protocol 1), verb as argument, exit code
  as result; rosup writes the colcon layer after a successful build.
- [x] Discover `rosup-task-<build_type>` on `PATH`.
- [x] Protocol documented; `rosup-task-echo` test plugin (shims) used by the
  native engine integration tests.

### 3.5 Wire the native engine into `rosup build` — DONE

**Files:** new `build/engine.rs`; `executor.rs`, `fingerprint.rs`,
`post_install.rs`, `install_scripts.rs`, `task/ament_python.rs`,
`project.rs` (`package_dirs`), `main.rs`; tests
`rosup-tests/tests/native_build.rs`, fixtures `workspaces/native_echo_ws`,
`workspaces/native_ros_ws`; `scripts/compare-native.sh`
(`just compare-native`)

- [x] `--native` / `--colcon` on `build` and `test`, `[build] engine`;
  default stayed colcon until 3.8.
- [x] Native: packages → topo → selection (`-p`, `--deps`) → fingerprint →
  executor → task (built-in → subprocess → PyO3 → error) → colcon layer →
  `setup.*`; profiles and profile directories honoured.
- [x] `--continue-on-error` (skip dependents), `--merge-install` (also
  passed to colcon).
- [x] Fixed on the way: the executor hung after a failure when an
  independent package was still ready; fingerprints only covered a few
  fixed directories (now the whole source tree minus outputs, hidden and
  nested packages); `post_install` wrote through symlinked `package.dsv`,
  dropped ament's `local_setup.*` from it, and wrote hooks colcon does not
  (`ros_package_path`, unconditional `pkg_config_path`, `.catkin`, ament
  index entries); `ament_python` used `pip install` (`local/lib/.../
  dist-packages`, `local/bin`) instead of colcon's `setup.py install`
  layout (`lib/python3.X/site-packages`, scripts per `setup.cfg`).
- [x] Acceptance on `native_ros_ws` (ament_cmake library + dependent
  executable + ament_python) against colcon 0.x on Humble: identical file
  lists except PowerShell `.ps1` files (not generated) and, with
  `symlink-install`, Python packages (native always does a full install);
  `ros2 run` works for both; first build 2.9 s vs 3.6 s, no-op rebuild
  0.08 s vs 2.4 s. Integration tests pass with both engines (native via
  the echo plugin).
- [x] Autoware-scale comparison: see 7.4 (parity; colcon stays default).
- [ ] Not done: `.ps1` scripts; Python symlink installs.

### 3.6 Build profiles — DONE

**Files:** `config.rs`, new `profile.rs`, `builder.rs`, `init.rs`, `new.rs`,
`main.rs`; tests `profile` unit tests, fixture `colcon_mixin/`,
`rosup-tests/tests/profiles.rs`

- [x] `[profile.<name>]`: `inherits`, `build-type`, `cmake-args`, `env`,
  `mixins`, `parallel-jobs`, `compile-jobs` (`CMAKE_BUILD_PARALLEL_LEVEL`),
  `symlink-install`, `package.<pkg>`; the same fields in `[build]`.
- [x] Built-ins `dev`, `release`, `deps`; merge order `[build]` → inherits
  chain → profile → package → CLI; unknown profiles and cycles rejected.
- [x] `--profile`, `--release`, `--debug` on build/test/run/launch/env/shell;
  `-j`, `--compile-jobs` on build.
- [x] `profile-dirs`: `build/<profile>/`, `install/<profile>/`, forwarding
  `install/setup.*` and `install/.rosup_profile`; flat layout kept for
  existing projects; `init`/`new` write `profile-dirs = true`.
- [x] colcon mixins from `$COLCON_HOME/mixin` (`~/.colcon/mixin`).
- [x] `[build.overrides]` read as per-package settings of every profile
  (deprecated, warning; `parallel-jobs` ignored).
- [x] Dep layer built with the `deps` profile in projects using profiles.
- [x] `rosup-toml.md` and `cli.md` updated; `init`/`new` no longer write
  `overlays = ["/opt/ros/<d>"]` (Phase 4 activates the distro).

### 3.7 Shared artifact cache for external deps — DONE

**Files:** new `cache.rs`; `ros_env.rs` (dependency prefixes layer),
`builder.rs` (old dep layer removed), `main.rs` (`build_dep_cache`,
`rosup cache`); shims `fake-git` (echo packages in checkouts); tests
`cache` unit tests, `rosup-tests/tests/build.rs`, `auto_install.rs`,
`shared_cache.rs`; `tmp/smoke-artifact.sh` (real git + Humble)

- [x] Build hash: distro, pkg, checkout, `profile.deps`, target, build
  type, dep hashes / installed versions.
- [x] Each external dep built into
  `<cache>/install/<distro>/<pkg>/<build-hash>` under a lock; built in
  place, complete once `.rosup-build.toml` is written (absolute paths
  make renaming unsafe).
- [x] `.rosup-build.toml` metadata; its mtime refreshed on use.
- [x] Environment layers the needed prefixes in topological order.
- [x] `.rosup/build` and `.rosup/install` removed (`.rosup/src`, `refs`,
  and the new `dep-prefixes` stay); `--rebuild-deps` rebuilds the
  project's prefixes.
- [x] `rosup cache list | gc [--older-than] | clean`.
- [x] Real-world check: an ament_cmake library from a local git repo
  (override) is built once and shared by two projects; `rosup run` of the
  dependent executable works.

### 3.8 Native engine as the default; source checkout gc — DONE

Decided 2026-12-14 (7.4 results).

- [x] Per-package colcon fallback (`build/task/colcon_fallback.rs`): a
  build type with no built-in task, no `rosup-task-<type>` and no colcon
  plugin through `pyo3` is built by `colcon build --packages-select <pkg>`
  with the package's environment, build base and install layout.
  Acceptance:
  - [x] Unit tests: isolated and merged layouts produce the right
    `--build-base` / `--install-base` / `--merge-install`; test verb takes
    no CMake arguments; found only when `colcon` is on `PATH`.
  - [x] Integration (`native_build.rs`): in a native build only the
    unknown-type package goes to colcon; the others stay native.
  - [x] colcon exiting 0 without installing the package is a build error
    naming the build type.
  - [x] Real check (2026-12-14): an `ament_cargo` package with
    colcon-cargo-ros2 0.5.3, rosup built without `pyo3`: built through the
    fallback, `ros2 run` prints its output.
- [x] Native is the default engine. `--colcon`, `[build] engine = "colcon"`
  and `ROSUP_BUILD_ENGINE=colcon` (in that order, like `ROS_DISTRO`) choose
  colcon. Acceptance:
  - [x] `native_is_the_default_engine` (no setting: native, no colcon call;
    `ROSUP_BUILD_ENGINE=colcon`: colcon).
  - [x] `just ci`, `just test-ros` (includes `native_compat`) and
    `just test-pyo3` pass.
  - [x] CLI, `rosup.toml`, design docs and CLAUDE.md describe the new
    default.
  - Not re-run: the Autoware comparison of 7.4; the engine itself did not
    change, only which packages reach it.
- [x] `rosup cache gc --sources`: removes `src/` checkouts no registered
  project links to and that are older than `--older-than`, then bare
  clones left without a checkout. Projects register in
  `$ROSUP_CACHE_DIR/projects/` whenever they resolve. Acceptance:
  - [x] Unit test: a linked checkout survives, an unlinked one goes, a
    vanished project's registration is dropped, a clone without
    checkouts is removed, nothing younger than the age goes.
  - [x] Integration (`shared_cache.rs`): with two projects sharing a
    checkout, deleting one keeps it; unlinking the other removes it.

---

Run `just ci` before marking any item complete.
