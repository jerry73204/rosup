# Phase 8 — Repositories — DONE

Several package sources in one project: stock ROS plus vendor, project or
private repositories, with explicit priority and visible shadowing.

Design: `docs/dev/design/repositories.md`. Builds on `[[resolve.sources]]`
(phase 2, `docs/dev/design/source-repos.md`).

---

## 8.1 Design docs — DONE

- [x] `docs/dev/design/repositories.md`: scenarios, prior art, model, rules
  R1–R5, locations and caching, discovery, private repositories.
- [x] `docs/dev/design/dependency-model.md`: resolution order names repository
  pins, index repositories and the dependents pass.
- [x] `docs/reference/rosup-toml.md`: `repos`/`index` URLs, `distro`,
  `packages`, `[resolve.overrides] <pkg> = { source = … }`.

## 8.2 Remote `.repos` files — DONE

**Files:** `crates/rosup-core/src/resolver/sources.rs`

- [x] `repos` accepts `http(s)://` and `file://` URLs besides paths.
- [x] Remote files cached under `~/.cache/rosup/index/sources/`, refreshed after 24 h
  or with `--refresh`; `--offline` uses the cached copy.
- [x] A failed refresh falls back to the cached copy with a warning; no
  copy is an error.

## 8.3 rosdistro index repositories — DONE

- [x] `index = "<path or URL>"` with optional `distro` (default: the
  project's distro).
- [x] Packages of that distribution resolve to their release tag (or
  development branch with `source-ref = "dev"`), labelled with the
  repository name.

## 8.4 Scope and pins — DONE

- [x] `packages = [...]` with `*` patterns limits what a repository
  supplies.
- [x] `[resolve.overrides] <pkg> = { source = "<name>" }`; `"ros"` skips
  every listed repository; a pin to a repository without the package
  leaves it unresolved with a message.
- [x] Config validation: exactly one of `repos`, `index`, `git`; no
  repository named `ros`; override has exactly one of `git`, `source`.

## 8.5 Visibility and lock — DONE

- [x] `rosup resolve` (and `--dry-run`) prints a note per shadowed package.
- [x] `rosup.lock` records `repository` for packages from a repository; a
  change of repository is drift (`--check`, `--locked`).

## 8.6 Dependents of shadowed packages — DONE

- [x] Planned ROS binary deps that depend on a shadowed package (directly
  or transitively) are built from their release tag, with the ROS packages
  in between.
- [x] Ament-installed dependents produce a warning.
- [x] A dependent with no release fails resolution, naming it.

## 8.7 Git repository discovery — DONE

- [x] A `git` repository is scanned for `package.xml` files like a
  one-entry `.repos` file.

## 8.8 Tests and real check — DONE

- [x] Unit tests: pattern matching, config validation, remote cache
  refresh, fallback and offline use.
- [x] Integration tests (`crates/rosup-tests/tests/repositories.rs`):
  order, scope, pins (to `ros`, to a repository, to one without the
  package), invalid config, `file://` source, uncached remote offline,
  index repository, shadow note, binary dependents rebuilt, installed
  dependents warned, `source add`/`list`, lock `repository` and drift.
- [x] Real check (2026-12-21, `tmp/repocheck/run.sh`): a `.repos` file
  served over HTTP pins upstream `ros2/geometry2` at 0.25.9 in a humble
  project. `tf2` and `tf2_eigen` shadow humble 0.25.24, `rosup.lock`
  pins commit `3c9799e` with `repository = "ports"`, the installed
  `tf2_ros` gets a warning, `--offline` reuses the cached file, and a
  `git` source finds `tf2_ros` by scanning.
