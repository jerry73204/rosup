# Phase 7 — Testing

Test infrastructure, coverage of real-world edge cases, and the
compatibility suite that gates the native build engine.

Merged from former phases 7 (integration tests), 10 (edge-case tests), and
the testing parts of 11 (11.5b/11.5c acceptance, 11.10).

Background: `docs/dev/testing/real-world-edge-cases.md`.

---

## Test tiers

| Tier | What | Needs | Command |
|---|---|---|---|
| Unit | Pure logic in `rosup-core` (fixtures under `crates/rosup-core/tests/fixtures/`) | nothing | `just test-unit` |
| Integration | Spawn the `rosup` binary with shims on `PATH` | shims built | `just test-integration` |
| ROS | `#[ignore]` tests that run cmake/colcon or read `/opt/ros` | sourced ROS env | `just test-ros` |
| Workspace | Whole real workspaces | a checkout | `just test-workspace <path>` |

`just test` = unit + integration; `just ci` = check + build shims and
`rosup` + nextest `ci` profile; `just test-all` = `ci` + `test-ros`.

---

## Done

### 7.1 Integration harness — DONE

**Crates:** `crates/rosup-tests` (library `src/` + `tests/*.rs`),
`crates/shims`

- [x] Shims recording every call to `$SHIM_LOG_DIR` as JSON:
  `colcon` (`FAKE_COLCON_EXIT`), `git` (bare clone / worktree / clone stubs,
  `FAKE_GIT_PKG_XMLS`), `rosdep` (`resolve` driven by
  `FAKE_ROSDEP_PACKAGES`), `ros2`, `sudo` (`FAKE_SUDO_EXIT`, never runs the
  command), `dpkg-query` (`FAKE_DPKG_INSTALLED`).
- [x] `TestEnv`: fake `HOME`, per-test shim log, shims prepended to `PATH`,
  `AMENT_PREFIX_PATH` / `ROS_DISTRO` cleared; `with_cache()` installs the
  humble rosdistro fixture.
- [x] Fixture builders `PackageProject`, `WorkspaceProject`.
- [x] `.config/nextest.toml`: `default` and `ci` profiles.
- [x] Suites: `init`, `new`, `manifest`, `sync`, `exclude`, `resolve`,
  `repos_source`, `auto_install`, `build`, `test_cmd`, `clean`, `search`,
  `clone`, `run_launch`.

### 7.2 Real-world edge cases — DONE

From Autoware 1.5.0 (455 packages), AutoSDV (113), cuda_ndt_matcher (5);
see `docs/dev/testing/real-world-edge-cases.md`.

- [x] Excluding deeply nested directories by path (auto-discovery and glob mode).
- [x] `COLCON_IGNORE` pruning nested packages; non-ROS directories ignored.
- [x] Sibling members never sent to the resolver.
- [x] Sorted discovery results.
- [x] `add -p` / `remove -p` in auto-discovery workspaces.
- [x] Bad overlay path does not break non-build commands.
- [x] `init` existence check before the distro prompt.
- [x] `ROS_DISTRO` fallback for `search` / `clone`.

### 7.5 Missing integration tests — DONE

- [x] `workspace_add_with_p_flag` (`manifest`): `add -p pkg_a sensor_msgs`
  in a glob-mode workspace leaves `pkg_b/package.xml` byte-identical.
- [x] `source_only_skips_rosdep` (`resolve`): `resolve --source-only` makes
  no `rosdep` call and fetches with git.
- [x] Suite `inspect`: `tree`, `list`, dynamic completions, implicit package
  scope, `clean` with nothing to clean.

### 7.3 Native engine compatibility suite — DONE

ROS tier, `rosup-tests/tests/native_compat.rs` on the `native_ros_ws`
fixture (C++ library, C++ executable using it, Python package), built with
`rosup build --native` and with colcon:

- [x] Install trees identical (except PowerShell scripts); ament_python
  hooks under `share/<pkg>/hook/` like colcon-ros.
- [x] `source install/setup.bash` gives the same `AMENT_PREFIX_PATH`,
  `CMAKE_PREFIX_PATH`, `PATH`, `LD_LIBRARY_PATH`, `PKG_CONFIG_PATH`,
  `PYTHONPATH`; a package built later is picked up on re-source.
- [x] `ros2 run` of the C++ and Python executables works.
- [x] `-j 1` build order equals `colcon list --topological-order` (the
  scheduler now hands out ready packages in colcon's order).
- [x] `--symlink-install` links like colcon (C++; Python packages are always
  installed in full). `--continue-on-error` is covered by the shim tier
  (`native_build.rs`).
- [x] DSV-built `/opt/ros/humble` environment equals the bash-sourced one
  (`ros_env::tests::native_matches_bash_for_installed_distro`).
- [x] PyO3 bridge runs a mock colcon plugin (fixture `colcon_mock_plugin`,
  `just test-pyo3`).
- [x] `just test-ros` runs every `#[ignore]`d test; the ROS-tier unit tests
  in `build/task/` were stale and are fixed.

---

## Open

### 7.4 Workspace smoke tests and benchmarks — DONE

Scripts: `tmp/smoke-autoware.sh` (colcon vs `--native`, trees, environment)
and `tmp/smoke-ws.sh` (native build plus second build) — scratch, not
committed. Host: aarch64, 80 cores, Ubuntu 22.04, Humble, colcon-core 0.21; builds
run with a bare environment (`env -i`).

**Autoware** (`autoware/2025.02-ws`, 418 packages, Release,
`--continue-on-error`; `traffic_simulator` ignored in both, it fails
`-Werror=class-memaccess` in Eigen on aarch64):

| | colcon | native |
|---|---|---|
| Clean build | 1340 s | 1301 s |
| Result | 409 built, 4 failed, 5 skipped | same packages |
| No-op rebuild | 33–778 s | 2.6–20 s (all 409 up to date) |

The 4 failures (scenario_simulator plugins, openscenario_interpreter) are
the same in both. Install trees match except:

- PowerShell files and their `package.dsv` lines (not generated; Ubuntu
  only);
- `bag2lanelet`, whose `package.xml` has no build type: colcon builds it
  as catkin, native as ament_cmake, which its CMakeLists uses (kept);
- the order of features in rosidl's generated `rust/Cargo.toml` (set
  order in the generator);
- `SOURCES.txt` in the egg-info of message packages' Python modules (the
  installed modules are the same).

The environment after sourcing `install/setup.bash` matches except
bag2lanelet's catkin hooks. No-op timings vary with machine load; colcon
re-runs every cmake step.

Bugs found and fixed on the way: `BUILD_TESTING` was forced off; test
dependencies did not order the build; hooks followed catkin's set instead
of colcon's environment extensions; `colcon-core/packages` missed external
and `buildtool_export_depend` dependencies; overlays that set only
`AMENT_PREFIX_PATH` were invisible to `find_package` (colcon-ros's
`add_app_to_cpp`); stale CMake caches after a failed configure or changed
prefixes (colcon's reconfigure rule); make ran serially in each package
(colcon's `-j<N> -l<N>`); older `_local_setup_util_sh.py` and `setup.zsh`.

**golf-cart** (47 packages, overlay `/opt/autoware/1.5.0`, pyo3 build)
and **AutoSDV** (32 packages, same overlay): mixed C++, Python, Rust
(`ament_cargo` through colcon-cargo-ros2) and CUDA. `cuda_ndt_matcher`
(Rust + CUDA) builds in both. Remaining failures are host-side:
GTSAM not installed (`rigloc_core`), ZED SDK older than the wrapper
(`zed_components`), a proprietary CAN database
(`golfcart_vehicle_interface`). The PyO3 bridge needed colcon's package
augmentation, serialized plugin tasks, UTF-8 mode under the C locale, and
the smoke copies needed `tmp/` excluded from rosup's Cargo workspace.
A second build reports every built package up to date (failed ones are
retried) in 18–24 s.

**Default engine: colcon stays the default.** The native engine matches
colcon on these workspaces, but build types other than `ament_cmake`,
`cmake` and `ament_python` need the `pyo3` feature (or a
`rosup-task-<type>` executable), which a default `cargo install` does not
build; with colcon as the default those workspaces keep working. Switching
the default is reasonable once plugin build types fall back to colcon when
no task is found, or the `pyo3` feature is on by default. Decided 2026-12-14:
the colcon fallback comes first, then the switch (3.8).

---

Run `just ci` before marking any item complete.
