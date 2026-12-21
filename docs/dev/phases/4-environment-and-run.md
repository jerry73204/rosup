# Phase 4 — Environment, Run, and Launch

Build the environment for every command from `rosup.toml` so the user never
sources a setup script by hand, and run nodes and launch files in it.

Merged from former phases 6 (run and launch — implemented, the phase doc
was never updated) and 14.5 (automatic build environment).

Design: `docs/dev/design/build-environment.md`.

---

## Done

### 4.1 Overlays — DONE

**Files:** `overlay.rs`, `main.rs` (`apply_overlays_from_cwd`)

- [x] `[resolve] overlays` sourced with `bash` + `setup.bash`, underlay
  first; the resulting environment is applied to subprocesses. With no
  overlays configured, the project's own `install/` is used when present.
- [x] Applied only in `resolve`, `build`, `test`, `run`, and `launch`; other
  commands never validate overlays, so a bad overlay path does not break
  `sync`, `add`, `search`, ...

### 4.2 `rosup run` and `rosup launch` — DONE

**File:** `runner.rs`; tests `rosup-tests/tests/run_launch.rs`

- [x] `rosup run <pkg> <exe> [-- args]` → `ros2 run`;
  `rosup launch <pkg> <file> [-- args]` → `ros2 launch`; arguments after
  `--` forwarded.
- [x] Environment: overlays, then `local_setup.sh` of `.rosup/install` and
  `install/` sourced in that order (replaced by the layered environment in
  4.5).
- [x] Error with a hint to run `rosup build` when `install/` is missing.
- [x] Child in the same process group, so terminal SIGINT/SIGTERM reach
  it; non-zero exit propagated.

---

### 4.3 Base distro and environment layers — DONE

**Files:** new `ros_env.rs`, `overlay.rs` (`source_overlays`),
`resolver/store.rs` (`GlobalStore::root_dir`), `config.rs`
(`distro-prefix`), `main.rs` (`project_env`, `activate_env`); tests
`ros_env` unit tests, fixtures `ros_prefix/`, `rosup-tests/tests/environment.rs`

- [x] Base distro: `[resolve] distro-prefix` → `$ROSUP_DISTRO_ROOT/<d>`
  (default `/opt/ros/<d>`); missing → error with apt hint, unless the
  shell has that distro sourced from elsewhere. (A rosup-managed install
  joins with Phase 6.2.)
- [x] Applied natively: ament merged prefixes and colcon installs
  (isolated/merged) via their DSV files, no bash.
- [x] Previously sourced ROS prefixes scrubbed; `--inherit-env` keeps them
  and errors on a different distro.
- [x] Overlays sourced with bash on top of the base, cached by path, mtimes,
  and base environment.
- [x] Layers: clean base → distro → overlays → `.rosup/install` →
  `install/` (test, run, launch, env, shell).
- [x] `architecture.md` principle 5 updated.
- [x] Acceptance: native vs `source setup.bash` is identical for
  `/opt/ros/humble` (`just test-ros`; the Phase 7.3 diff test).

### 4.4 `rosup env` and `rosup shell` — DONE

- [x] `rosup env [--shell bash|zsh|fish]` prints the changes as
  `export`/`unset` (or fish `set -gx`/`set -e`) for `eval`.
- [x] `rosup shell` spawns `$SHELL` with the environment and `ROSUP_SHELL`
  set; exit code propagated.

### 4.5 Move `run` / `launch` onto the shared environment — DONE

**File:** `runner.rs`

- [x] The `sh` + `local_setup.sh` sourcing is gone; `run` and `launch` use
  the layered environment.

### 4.6 Profiles and cached dep prefixes in the environment — DONE

Depends on Phase 3.6 and 3.7.

- [x] `--profile` / `--release` select `install/<profile>` as the top layer
  (with the last built profile as default).
- [x] Per-dep prefixes from the shared artifact cache replace
  `.rosup/install`, in topological order.

---

Run `just ci` before marking any item complete.
