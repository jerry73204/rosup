# Phase 4 — Environment, Run, and Launch

Build the environment for every command from `rosup.toml` so the user never
sources a setup script by hand, and run nodes and launch files in it.

Merged from former phases 6 (run and launch — implemented, the phase doc
was never updated) and 14.5 (automatic build environment).

Design: `docs/design/build-environment.md`.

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
  `install/` sourced in that order (each layer once, no re-chaining).
- [x] Error with a hint to run `rosup build` when `install/` is missing.
- [x] Child in the same process group, so terminal SIGINT/SIGTERM reach
  it; non-zero exit propagated.

---

## Open

### 4.3 Base distro and environment layers

**Files:** `overlay.rs`, `build/environment.rs`, `build/dsv.rs`, `main.rs`

- [ ] Base distro discovery: `[resolve] distro-prefix` → `/opt/ros/<distro>`
  → rosup-managed install (Phase 6.2); missing → error with install hint.
- [ ] Error when a different `ROS_DISTRO` is already sourced.
- [ ] Apply the base distro with the DSV builder (no bash).
- [ ] Scrub foreign ROS prefixes from the inherited environment;
  `--inherit-env` disables it.
- [ ] Cache overlay `setup.bash` results keyed by path + mtime.
- [ ] Layers: clean base → base distro → overlays → external dep prefixes
  (topological) → workspace `install/` (test, run, launch, env only).
- [ ] Update `docs/design/architecture.md` principle 5 ("does not source").
- [ ] Acceptance: the DSV-vs-bash environment diff test in Phase 7.3 passes.

### 4.4 `rosup env` and `rosup shell`

- [ ] `rosup env [--shell bash|zsh|fish]` prints `export` lines for `eval`.
- [ ] `rosup shell` spawns `$SHELL` with the environment applied.

### 4.5 Move `run` / `launch` onto the shared environment

**File:** `runner.rs`

- [ ] Replace the `sh` + `local_setup.sh` sourcing with the layered
  environment from 4.3 (DSV, no shell), including external dep prefixes
  from the cache (Phase 3.7) and `install/<profile>` (Phase 3.6).
- [ ] `--profile` / `--release` select the install tree.

---

Run `just ci` before marking any item complete.
