# Phase 1 — Project and Manifest — DONE

Cargo workspace, CLI skeleton, `rosup.toml` model, project discovery,
`package.xml` parsing and editing, workspace member discovery.

Merged from former phases 1 (foundation), 2 (init and manifest),
8 (workspace auto-discovery), and the related parts of 9 (bug fixes) and
10 (edge-case tests).

Reference: `docs/reference/rosup-toml.md`, `docs/reference/package-xml.md`,
`docs/reference/cli.md`.

---

## 1.1 Repository and tooling — DONE

- [x] Multi-crate workspace: `rosup-core` (library), `rosup-cli` (binary,
  package name `rosup`), `shims`, `rosup-tests`.
- [x] `dev-release` profile; `justfile` (`build`, `check`, `test*`, `ci`,
  `run`, `install`, `test-workspace`).
- [x] Error handling: `thiserror` in `rosup-core`, `color-eyre` in the CLI;
  `tracing` for logs (`-v` / `-vv` / `-vvv`).

## 1.2 Config model and project discovery — DONE

**Files:** `config.rs`, `project.rs`

- [x] `RosupConfig` with `[package]` / `[workspace]` (mutually exclusive),
  `[resolve]`, `[build]`, `[test]`; kebab-case field names.
- [x] Project root = nearest `rosup.toml` walking up from CWD; stops at
  `$HOME` and at filesystem mount boundaries.
- [x] `--manifest-path <path>` global flag bypasses the search.
- [x] Outside a project, commands error with a hint to run `rosup init`.

## 1.3 `package.xml` parsing — DONE

**Files:** `package_xml.rs`, `condition.rs`

- [x] Format 2/3: name, version, build type, deps by tag, including
  REP-140 version attributes (`version_gte`, `version_lt`, ...; parsed, not
  yet enforced — see Phase 2.6).
- [x] REP-149 `condition` attributes: full grammar (`and`, `or`,
  parentheses, all comparison operators). `$ROS_VERSION` = `2`; unresolved
  variables evaluate to `true` (dep kept). ROS 1-only deps are dropped.

## 1.4 `rosup init` and `rosup new` — DONE

**Files:** `init.rs`, `new.rs`

- [x] Package mode when `package.xml` is in CWD. Workspace mode only when
  declared with `--workspace` (a `src/` directory alone is not enough).
- [x] `--workspace` writes an empty `[workspace]` (auto-discovery);
  `--workspace --lock` writes an explicit member list.
- [x] Refuses to overwrite `rosup.toml` without `--force`; the check runs
  before the interactive distro prompt.
- [x] `ros-distro`: `--ros-distro` → `ROS_DISTRO` → interactive prompt.
- [x] Adds `.rosup/` to `.gitignore`.
- [x] `rosup new` scaffolds `ament_cmake` / `ament_python` packages.

## 1.5 `rosup add` / `rosup remove` — DONE

**File:** `manifest.rs` (line-level edits: comments, processing
instructions, and indentation preserved)

- [x] `add`: `<depend>` by default; `--build`, `--exec`, `--test`, `--dev`
  (build + test). Canonical insertion position; duplicates rejected.
- [x] `remove`: removes every dep tag with that name; warns (exit 0) if none.
- [x] `-p <pkg>` targets a member, in glob and auto-discovery workspaces.

## 1.6 Workspace members — DONE

**Files:** `init.rs` (`colcon_scan`), `project.rs`

- [x] `members` optional. Absent → colcon discovery rules: `COLCON_IGNORE`,
  `AMENT_IGNORE`, `CATKIN_IGNORE` prune a subtree; `build/`, `install/`,
  `log/`, `.rosup/`, hidden dirs skipped; packages do not nest; results
  sorted.
- [x] Present → glob patterns (`*` one level, `**` recursive); a pattern
  matching nothing warns.
- [x] `rosup sync [--dry-run] [--check] [--lock]` keeps an explicit member
  list in step with the tree.

## 1.7 Excludes and ignored deps — DONE

- [x] `[workspace] exclude` stores concrete paths, never a prefix of
  another (`exclude_add` / `normalize_excludes`).
- [x] `rosup exclude <path-with-*> | --pkg <name> | --list` and
  `rosup include` (splits a broader entry into siblings).
- [x] `[resolve] ignore-deps` via `rosup ignore` / `rosup unignore`.

---

## Open

None. Package-scoped commands from inside a member directory are tracked in
Phase 5.4.
