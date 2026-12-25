# Phase 12 — `.repos` repositories at scale

Design: `docs/dev/design/repositories.md`, "`.repos` repositories".
Motivation: a project that uses Autoware packages pinned by Autoware's
`autoware.repos` (2.1.0) should build without cloning Autoware, quickly
and reproducibly. Measured: the old discovery took 197 s for one Autoware
repository, followed no dependencies, and checked out a repository once
per package.

---

## Done

### 12.1 Fast discovery

**Files:** `resolver/repos_scan.rs` (new), `resolver/sources.rs`,
`resolver/repos_file.rs`

- [x] Resolve `version` to a commit (SHA as is; `git ls-remote`, cached
  a day, `--refresh` refetches; offline uses the cache).
- [x] Scan: depth-1 blob-less fetch of the commit, sparse checkout of
  `package.xml` and ignore markers, colcon discovery rules.
- [x] Cache per (URL, commit); scan repositories in parallel.
- [x] Remove the URL-match and path-segment fallbacks; an unscannable
  repository is an error.
- [x] `git` sources scanned the same way.

### 12.2 Dependencies of `.repos` packages

**Files:** `resolver/mod.rs`

- [x] `ReposSource` carries repository, commit and package path.
- [x] `Resolver::plan` follows the scanned `package.xml` dependencies of
  `.repos` and `git` packages.

### 12.3 One checkout per repository

**Files:** `resolver/mod.rs`

- [x] Group `.repos` packages by repository: one shared checkout per
  commit, sparse to the package directories; `.rosup/src/<repository>`.
- [x] Satisfied, provided-version and prune logic follow the new names.

### 12.4 Lock

**Files:** `lockfile.rs`, `rosup-cli/src/main.rs`

- [x] Locked commits of `.repos` packages pin discovery and checkout.
- [x] `[[source]]` entries: name, location, sha256 of the `.repos` file;
  a changed file is drift.

### 12.5 Checks

- [x] Integration tests (git shim with per-URL package layouts and
  dependencies).
- [x] Live: a project on Autoware 2.1.0 packages in a fresh Humble
  container; a second project that uses a `.repos` file.
- [x] User guide (`repositories.md`, `lockfile-and-ci.md`).

### Live results (2026-12-25, fresh Ubuntu 22.04 containers, Humble)

| Step | Autoware 2.1.0 | ros2_control_demos (humble) |
|---|---|---|
| Deps | `autoware_behavior_path_planner`, `autoware_control_launch` | `controller_manager`, `diff_drive_controller`, `joint_state_broadcaster` |
| `.repos` packages in the plan | 91 from 10 repositories | 8 from 4 repositories |
| Dry run, cold / warm | 15.5 s / 0.5 s | 7.2 s / 0.2 s |
| `resolve --yes` | 4210 s (764 apt packages, 578 MB; nearly all apt) | 46.7 s |
| Checkouts in `<cache>/src` | 176 MB | 2.9 MB |
| Scan cache | 904 KB | |
| `build --release` | 91 dependencies + project, 0 failed, 800 s | 8 dependencies + project, 115 s |
| No-op build | 1.8 s | 0.5 s |
| `resolve --locked` | passes, 4.1 s | passes, 0.9 s |

The ros2_control repositories follow branches; each gets the "follows branch
… rosup.lock pins commit …" warning, and stock binaries they shadow are
noted. The lock records one `[[source]]` with the `.repos` sha256.
