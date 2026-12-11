# Phase 7 — Testing

Test infrastructure, coverage of real-world edge cases, and the
compatibility suite that gates the native build engine.

Merged from former phases 7 (integration tests), 10 (edge-case tests), and
the testing parts of 11 (11.5b/11.5c acceptance, 11.10).

Background: `docs/testing/real-world-edge-cases.md`.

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
see `docs/testing/real-world-edge-cases.md`.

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

---

## Open

### 7.3 Native engine compatibility suite

Gates Phase 3.5 (making `--native` the default).

- [ ] `rosup-tests/tests/native_build.rs` (ROS tier): minimal ament_cmake
  and ament_python packages built natively; install layout checked.
- [ ] Multi-package workspace: build order matches
  `colcon list --topological-order`.
- [ ] `--symlink-install` creates symlinks; `--continue-on-error` does not
  block independent packages.
- [ ] Environment diff: `source install/setup.bash` of a rosup-built
  workspace gives the same `AMENT_PREFIX_PATH`, `CMAKE_PREFIX_PATH`, `PATH`,
  `LD_LIBRARY_PATH`, `PKG_CONFIG_PATH`, `PYTHONPATH` as a colcon-built one;
  a package installed later is picked up on re-source.
- [ ] Environment diff: DSV-built environment of `/opt/ros/<distro>` equals
  the bash-sourced one (also gates Phase 4.3).
- [ ] `ros2 run <pkg> <node>` works after sourcing a natively built install.
- [ ] ament_python layout: rosup's `environment.rs` writes `environment/`
  hooks and `local_setup.*` for ament_python packages, while colcon-ros puts
  these hooks under `hook/` — confirm against a colcon-built install and fix.
- [ ] PyO3 bridge with a mock Python plugin (with Phase 3.3).
- [ ] `just test-ros` filter covers every `#[ignore]` ROS test (today it
  selects only `build::task::`, so the real-ROS test in `build/dsv.rs`
  never runs).

### 7.4 Workspace smoke tests and benchmarks

- [ ] Autoware 1.5.0 builds identically with `--native` and `--colcon`;
  timing compared with `hyperfine`.
- [ ] AutoSDV with excludes; cuda_ndt_matcher (mixed Rust + ROS).
- [ ] Second `rosup build --native` skips every package.

---

Run `just ci` before marking any item complete.
