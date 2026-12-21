# Phase 9 — Real-world fixes — DONE

Bugs and frictions found by running rosup next to `rosdep install` and
`colcon build` on four real workspaces (2026-12-21): Autoware 2025.02
(419 packages), AutoSDV (59), a golf-cart vehicle stack (49, with Rust
packages) and navigation2 humble (40).

What already matched colcon: package discovery on all four, native
install trees (identical apart from `.ps1`), and no-op rebuilds 10–50×
faster. The findings below are what did not. Finding ids (B = bug,
F = friction, N = nit) are those of the test report; the scenarios are
kept in `docs/dev/testing/real-world-edge-cases.md`.

---

## 9.1 rosdep resolution — DONE

**Files:** `resolver/rosdep.rs`, `resolver/mod.rs`

- [x] B1: a rosdep key that maps to several system packages
  (`protobuf-dev` → `libprotobuf-dev protobuf-compiler libprotoc-dev`)
  is split into separate packages for the installed check and the
  install command.
- [x] F1: `rosup tree` / `resolve` stop paying one serial `rosdep resolve`
  per key (36–44 s on Autoware, also with `--offline`): keys are resolved
  in parallel and results cached per rosdep sources, distro and key,
  invalidated with the rosdep sources (24 h, `--refresh`). One
  `rosdep resolve k1 k2 …` call per chunk, chunks in parallel, results in
  `<cache>/rosdep/rosdep-resolve.json` keyed by distro, rosdep
  environment and the mtime of rosdep's sources cache. Autoware
  `rosup tree`: 36–44 s → 0.8 s cold, 0.1 s warm.
- [x] N1: the install count counts system packages, not rosdep keys
  (follows from B1).
- [x] N5: pip packages are shown as `pip: <name>`, not as `binary:`.

## 9.2 Conditions — DONE

**Files:** `condition.rs`, `package_xml.rs`

- [x] B6: `$ROS_DISTRO` is bound to the project's distro when evaluating
  `condition` attributes (string comparison, as catkin_pkg does), so
  `condition="$ROS_DISTRO >= jazzy"` is false on humble. Other unknown
  variables still evaluate to true.

## 9.3 Scope — DONE

**Files:** `rosup-cli/src/main.rs` (`cmd_build`, `cmd_test`)

- [x] B2: `build -p X [--deps]` and `test -p X` resolve only the selected
  packages and the workspace packages they depend on, not the whole
  workspace. A partial build applies `rosup.lock` but does not rewrite
  it, prunes nothing, and keeps the other packages' dependency prefixes.

## 9.4 Discovery — DONE

**Files:** `project.rs`, `init.rs`, `config.rs`

- [x] B3: duplicate package names are an error naming both paths, with an
  `exclude` hint (colcon: "Duplicate package names not supported").
- [x] F5: `[workspace] base-paths` (colcon `--base-paths`) limits discovery;
  `rosup init --workspace` writes `base-paths = ["src"]` when `src/` holds
  packages and other directories hold more.

## 9.5 Rust packages — DONE

**Files:** `build/task/colcon_fallback.rs`, `profile.rs`

- [x] B4: `ament_cargo` packages build with `profile-dirs = true`.
  colcon-cargo-ros2 0.5.3 takes `<install>/<pkg>/../..` as the workspace
  root, which is `install/` here, so it skipped writing the crates'
  `.cargo/config.toml`. rosup runs colcon through a small wrapper that
  passes the plugin the real root. Fixed in the plugin in 0.5.6; the
  wrapper stays for older versions.
- [x] B5: `--release` (any profile with a Release-like build type) reaches
  cargo; `cargo-args` in `[build]` and profiles passes further arguments.

## 9.6 Build output and summary — DONE

**Files:** `build/task/output.rs`, `build/engine.rs`

- [x] F2: each package's output goes to
  `log/latest_build/<pkg>/stdout_stderr.log` (colcon's layout); the
  console shows Starting / Finished / Failed lines, and a failure prints
  the tail of the package's log and its path. `-v` streams output live.
- [x] F3: the summary counts packages that never started because a
  dependency failed or the build stopped.

## 9.7 Test profile — DONE

**Files:** `rosup-cli/src/main.rs`, `build/task/ament_cmake.rs`

- [x] B7: `rosup test` without a profile flag uses the last profile built,
  like `run`; a package with no build directory gets "not built for
  profile P", not an ENOENT from `ctest`.

## 9.8 Commands — DONE

**Files:** `rosup-cli/src/main.rs`

- [x] B8: `rosup clone --distro D` writes `ros-distro = D`; inside an
  existing project it does not write a nested `rosup.toml`.
- [x] F4: the unresolved-dependency error names the packages that need each
  dependency, and reports an excluded workspace package as excluded.
- [x] F6: `resolve --dry-run` separates installed system packages from the
  ones to install, prints the install command, and names unresolved
  dependencies like the real run.
- [x] F7: `exclude --pkg` and `ignore` / `unignore` take several names;
  long `exclude` lists are written one entry per line.
- [x] F8: `rosup run pkg exe --ros-args …` and `rosup launch … arg:=v`
  work without `--`.
- [x] F9: `rosup shell -c <command>`.
- [x] F10: a node's non-zero exit makes `run` / `launch` exit with the
  same status and no error report; colours only on a terminal and
  without `NO_COLOR`.
- [x] F11: `rosup init` checks the directory before asking for a distro,
  and without a terminal asks for `--ros-distro` instead of prompting.
- [x] F12: `rosup audit` without `rosup.lock` says how to create it (and
  works once B1 is fixed).
- [x] N2: `rosup list launch` is accepted as an alias of `launches`
  (likewise `pkg`, `node`).
- [x] N3: the `exclude` help says `*` works in the last path segment only.
- [x] N4: `docs/reference/rosup-toml.md` lists `tree` among the commands
  that apply overlays.

## 9.9 Re-run — DONE

- [x] Re-run the four workspaces with the repro scripts; record the
  results in `docs/dev/testing/real-world-edge-cases.md`.
