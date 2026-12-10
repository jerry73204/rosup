# Phase 15 — Lockfile and Developer UX

Reproducible resolution through `rosup.lock`, plus the remaining introspection
and ergonomics features from `docs/features/` and `docs/known-issues.md`.

Depends on Phase 14: the lockfile pins what Phase 14 resolves (release tags,
SHAs, cache build hashes), and introspection reuses its resolver and profile
model.

---

## 15.1 Lockfile redesign

**File:** `docs/design/lockfile.md`

The current design records per-machine state (`ament` vs `binary` category,
installed versions), so the lock changes between machines with the same
inputs. Rewrite it to lock **inputs**, using existing ROS sources:

- [ ] `[metadata]`: `ros-distro`, rosdistro index URL pinned to a commit
  (`https://raw.githubusercontent.com/ros/rosdistro/<sha>/index-v4.yaml`, or
  the private index's equivalent), optional `apt-snapshot` date
  (snapshots.ros.org).
- [ ] `[[deps]]` per external dep: name, rosdep key → installer + system
  packages, rosdistro release version, source ref
  (`release+<url>#<tag>` or `git+<url>#<sha>`), origin
  (`rosdistro` / `override` / `sources:<name>`).
- [ ] Resolution category is **not** locked; it is recomputed per machine
  (ament vs binary vs source depends on what is installed).
- [ ] `[[members]]`: name, version, path (unchanged).
- [ ] Fix the empty "Open questions" heading and the misplaced
  "Version comparison behavior" section.

## 15.2 Lockfile implementation

**Files:** new `crates/rosup-core/src/lockfile.rs`,
`crates/rosup-core/src/resolver/mod.rs`, `crates/rosup-cli/src/main.rs`

- [ ] `Lockfile` struct, TOML read/write via `toml_edit`, `version = 1`.
- [ ] Resolver consumes the lock: locked rosdistro commit replaces the live
  cache; locked refs replace release tags / branch heads.
- [ ] New deps (not in the lock) resolve fresh and are appended; removed deps
  are dropped on write.
- [ ] `rosup resolve --update [-p <dep>]` re-resolves everything or one dep.
- [ ] `rosup resolve --check` exits 1 when the lock is stale.
- [ ] `--locked` (error if the lock would change) and `--frozen` (`--locked` +
  `--offline`) on `build`, `test`, `resolve`, like Cargo.
- [ ] `rosup init` creates the lock on first resolve; `.gitignore` does not
  exclude it.
- [ ] Fixtures: lockfiles under `tests/fixtures/lockfiles/`.
- [ ] Integration tests: fresh lock, stable re-resolve, `--check` drift,
  `--locked` failure.

## 15.3 `rosup tree` and `rosup list`

**Files:** `crates/rosup-cli/src/main.rs`,
`crates/rosup-core/src/resolver/mod.rs`, new `crates/rosup-core/src/list.rs`

`rosup tree` (designed in `docs/design/dependency-model.md`, listed as planned
in `resolution-ssot.md`):

- [ ] `rosup tree` — members and direct deps, annotated with category and
  version (release version or SHA).
- [ ] `-p <pkg>`, `-i <dep>` (inverted), `-d` (duplicates by usage count).
- [ ] `--edges build|exec|test|doc` dep-type filter.
- [ ] Uses `project.all_dep_names()` + `resolver.classify_all()`.

`rosup list` (closes KI-002, see `docs/features/list.md`):

- [ ] `rosup list pkgs` — members with build type and path.
- [ ] `rosup list nodes [-p <pkg>]` — executables parsed statically from
  `CMakeLists.txt` (`add_executable`, `rclcpp_components_register_node`) and
  `setup.py` / `setup.cfg` `console_scripts`.
- [ ] `rosup list launches [-p <pkg>]` — files under `launch/`.
- [ ] `--json` output for scripting and completions.

## 15.4 Dynamic shell completions

**File:** `crates/rosup-cli/src/main.rs`, see
`docs/features/shell-completion.md` ("Dynamic Completions")

- [ ] Complete package names for `-p` from the workspace members.
- [ ] Complete nodes / launch files for `rosup run` / `rosup launch` via
  `rosup list --json`.
- [ ] Complete `--profile` from `[profile.*]` plus built-ins.
- [ ] Close KI-003.

## 15.5 Implicit package scoping

See `docs/features/manifest-discovery.md` section 4.

- [ ] Running `build`/`test` from inside a member package directory scopes to
  that package (implicit `-p`), like Cargo.
- [ ] `--workspace` flag forces whole-workspace operation from anywhere.
- [ ] Print the scope at the start of the command so it is never surprising.

## 15.6 Small fixes

- [ ] KI-014: `rosup clean` prints "Nothing to clean." when nothing exists.
- [ ] Phase 7 leftovers: `workspace_add_with_p_flag`,
  `source_only_skips_rosdep` integration tests.

---

Run `just ci` (after `cargo build -p rosup -p shims`) before marking any item
complete.
