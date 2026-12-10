# Phase 3 — Build and Test

`rosup build`, `rosup test`, `rosup clean`: the colcon-backed pipeline in use
today, the native Rust build engine that will replace it, build profiles,
and the shared artifact cache for external deps.

Merged from former phases 4 (build and test), 11 (native build engine),
14.6–14.7 (profiles, artifact cache).

Design: `docs/design/native-builder.md` (engine architecture),
`docs/design/builder-architecture.md` (how colcon builds, measured),
`docs/design/colcon-install-layout.md`, `docs/design/colcon-rewrite.md`,
`docs/design/pyo3-plugin-bridge.md`, `docs/design/build-profiles.md`,
`docs/design/dependency-cache.md` ("Artifact cache").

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

### 3.3 PyO3 plugin bridge

**File:** new `build/task/pyo3_bridge.rs`; design `pyo3-plugin-bridge.md`

- [ ] Discover plugins via `importlib.metadata.entry_points(group=
  "colcon_core.task.build")`.
- [ ] Build `PackageDescriptor`, `argparse.Namespace`, `TaskContext` from
  Rust; forward `put_event_into_queue()` to the progress callback.
- [ ] Run `asyncio.run(task.build())`; map Python exceptions to errors.
- [ ] Optional cargo feature `pyo3`; without it, unsupported build types
  error clearly.
- [ ] `ros.ament_cargo` (colcon-cargo-ros2) builds through the bridge.

### 3.4 Subprocess plugin protocol

**File:** new `build/task/subprocess.rs`

- [ ] JSON `BuildRequest` on stdin, exit code as result.
- [ ] Discover `rosup-task-<build_type>` on `$PATH`.
- [ ] Document the protocol in `docs/design/`; `rosup-task-echo` test
  plugin end-to-end.

### 3.5 Wire the native engine into `rosup build`

**File:** `main.rs`, `builder.rs`

- [ ] `--native` / `--colcon` (default `--colcon` until 3.5 acceptance and
  Phase 7.3 compatibility tests pass, then `--native`).
- [ ] `--native`: discovery → topo → selection → fingerprint → executor →
  tasks (built-in → subprocess → PyO3 → error).
- [ ] `--continue-on-error`, `--merge-install`.
- [ ] Acceptance: identical install trees to `--colcon` on Autoware; faster
  (`hyperfine`); second build skips every package; all integration tests
  pass with both modes.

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

### 3.7 Shared artifact cache for external deps

**Prerequisite:** 3.5 (isolated per-dep prefixes need the native executor)
and Phase 2.8 (shared source cache).

**Files:** `builder.rs`, `build/fingerprint.rs`, new `cache.rs`

- [ ] Build hash: distro, pkg, ref-key, `profile.deps`, target, dep hashes /
  installed versions.
- [ ] Build each external dep into
  `<cache>/install/<distro>/<pkg>/<build-hash>` (temp dir + rename, lock).
- [ ] `.rosup-build.toml` metadata; atime refreshed on use.
- [ ] Environment layers the needed prefixes in topological order (Phase 4).
- [ ] Remove `<project>/.rosup/`; `--rebuild-deps` rebuilds the project's
  dep prefixes.
- [ ] `rosup cache list | gc [--older-than] | clean`.

---

Run `just ci` before marking any item complete.
