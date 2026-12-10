# Phase 2 — Dependency Resolution

Resolve every external dependency in `package.xml` and make it available:
ament environment, rosdep binary packages, or source checkouts. Pin the
result with a lockfile.

Merged from former phases 3 (dependency resolution), 12 (source repos),
13 (resolver improvements), 14.1–14.4 and 15.1–15.2 (Cargo-like workflow,
lockfile), and the related parts of 9 and 10.

Design: `docs/design/dependency-model.md` (resolution order — single source
of truth), `docs/design/dependency-cache.md`, `docs/design/source-repos.md`,
`docs/design/rosdep-resolve.md`, `docs/design/lockfile.md`.

---

## Done

### 2.1 Resolver core — DONE

**Files:** `resolver/{mod,ament,rosdep,rosdistro,store}.rs`

- [x] Resolution order (see `dependency-model.md`): workspace member →
  `[resolve.overrides]` → `[[resolve.sources]]` → ament → rosdep binary →
  rosdistro source → unresolved.
- [x] `Project::external_deps()` (members excluded) and `all_dep_names()`;
  `Resolver::plan()` / `classify_all()` / `resolve()`.
- [x] rosdistro distribution cache downloaded to `~/.rosup/cache/`,
  refreshed after 24 h; HTTP errors reported (`distro "x" not found ... (HTTP
  404)`).
- [x] Distro: `rosup.toml` → `ROS_DISTRO` → error (`search`/`clone` take
  `--distro` first).
- [x] `[resolve] ignore-deps`, `source-preference` (`auto` / `binary` /
  `source`), `--source-only`.
- [x] `rosup resolve [--dry-run]`; dry run prints the full plan even when
  some deps are unresolved.

### 2.2 Source checkouts — DONE

**Files:** `resolver/mod.rs` (`source_pull`), `git/sparse.rs`

- [x] Two-level store: bare clone `~/.rosup/src/<repo>.git` (partial,
  `--filter=blob:none`; `--shallow` for `--depth=1`), detached worktree
  `<project>/.rosup/src/<repo>`.
- [x] Source deps grouped by repository: one clone and one worktree per
  repo.
- [x] Multi-package repos use sparse checkout of the needed package
  directories (low-level `core.sparseCheckout`, works on git < 2.38).
- [x] Overrides: `git` + `branch` / `rev`.

### 2.3 `.repos` and git sources — DONE

**Files:** `resolver/repos_file.rs`, `config.rs`

- [x] `[[resolve.sources]]` with `repos = "<file>"` (vcstool format) or
  `git` + `branch`/`tag`/`rev`.
- [x] Package → repo index: rosdistro URL match, then git scan of the repo
  (`ls-tree` + `show` of every `package.xml`), then path-name fallback.
- [x] `rosup source add|list|remove` (format-preserving `toml_edit`).

### 2.4 Binary installs — DONE

**File:** `resolver/rosdep.rs`, design `docs/design/rosdep-resolve.md`

- [x] `rosdep resolve` per key; installers called directly
  (`sudo apt-get install`, `pip install`), one call per installer.
- [x] Unknown installers fall back to `rosdep install`.

### 2.5 Automatic, idempotent resolution — DONE

**Files:** `resolver/mod.rs`, `rosdep.rs`, `rosdistro.rs`, `builder.rs`,
`main.rs`; tests `rosup-tests/tests/auto_install.rs`

- [x] `rosup build` / `rosup test` plan, then install and fetch only what is
  missing (`Resolver::missing` → `Resolver::execute`).
- [x] Satisfied = binary packages installed (`dpkg-query`, `pip show`;
  unknown installers count as missing), source worktree present (with the
  sparse package dir; overrides at their pinned `rev`).
- [x] Installing needs a TTY or `--yes`; `--no-install`, `--offline`
  (cached index even when stale; no clone/fetch/install).
- [x] Repeated `rosup resolve` does no work; `--refresh` re-downloads the
  index and re-fetches existing checkouts.
- [x] Dep layer rebuilt when any needed source dep is missing from
  `.rosup/install`.

---

## Open

### 2.6 Release tags and index location — DONE

**Files:** `resolver/rosdistro.rs`, `resolver/mod.rs`, `resolver/store.rs`,
`config.rs`, `main.rs`; tests `rosup-tests/tests/release_source.rs`,
fixtures `rosdistro/private-index/`

- [x] Parse `release.url`, `release.tags.release`, `release.version`
  (`ReleaseSource::tag_for`).
- [x] `ResolutionMethod::Release`: bloom release repo at the release tag;
  bare clone `<repo>-release.git`, one worktree per package, no sparse
  checkout; an existing tag is not re-fetched.
- [x] Repos without `release` fall back to the development branch with a
  warning.
- [x] `[resolve] source-ref = "release" | "dev"` (default `release`),
  independent of `source-preference`.
- [x] rosdistro index: `[resolve] index` → `ROSDISTRO_INDEX_URL` → default;
  URL, `file://`, or path; relative `distribution_cache`; per-index cache
  dir. `search` / `clone` use the project's index.
- [x] Worktree refs recorded in `.rosup/refs/`; worktrees from another URL
  replaced; unused checkouts pruned (`Resolver::prune`), e.g. after
  switching `dev` → `release` or removing a dep.
- [x] Bare-clone fetch now names `+refs/heads/*:refs/heads/*` and `--tags`
  (a bare clone has no fetch refspec, so `--refresh` did not update
  branches).
- [x] Logs go to stderr (they were printed to stdout).
- [x] Fixtures and docs (`rosup-toml.md` `index`, `source-ref`).

Not covered: repos that have a `release` but no `source` entry are still
skipped by the cache parser.

### 2.7 Version constraints (REP-140) — DONE

**Files:** new `version.rs`, `project.rs` (`version_constraints`),
`resolver/{mod,ament}.rs` (`ResolvedDep::version`, `provided_version`),
`main.rs`; tests `rosup-tests/tests/version_constraints.rs`

- [x] Dotted-integer parse/compare (missing parts = 0); Debian `-N`
  increment stripped.
- [x] Provided version: workspace member `package.xml`; ament
  (`share/<pkg>/package.xml`); rosdistro release version (release and ROS
  binary packages); checked-out `package.xml` for source deps. Unknown
  versions (e.g. system libraries) are not checked.
- [x] Every constrained edge checked after install/fetch: error in
  `build`/`test`/`resolve` (before colcon runs), warning in
  `resolve --dry-run`; `--ignore-version-constraints` downgrades to warning.
- [x] Constraints between workspace members checked too.
- [x] Fixtures `package_xml/constraint_*.xml`.

### 2.8 Shared source cache

**Files:** `resolver/store.rs`, `resolver/mod.rs`, `git/`

- [ ] Cache root: `ROSUP_CACHE_DIR` → `$XDG_CACHE_HOME/rosup` →
  `~/.cache/rosup`.
- [ ] `git/<url-hash>-<repo>.git` bare clones;
  `src/<distro>/<pkg>/<ref-key>/` read-only detached worktrees; branches
  resolved to a SHA before checkout.
- [ ] Per-checkout lock file for concurrent rosup processes.
- [ ] One-time migration from `~/.rosup/{src,cache}`.
- [ ] Dep layer builds from cache checkouts (install stays in
  `<project>/.rosup/install` until Phase 3.7).
- [ ] `rosup clean` offers to delete legacy `<project>/.rosup/src`.
- [ ] Manual check: an override of `common_interfaces` checks out only the
  needed package directories (sparse path still used for overrides,
  `[[resolve.sources]]`, and `source-ref = "dev"`).

### 2.9 Lockfile

**Files:** new `lockfile.rs`, `resolver/mod.rs`, `main.rs`;
design `docs/design/lockfile.md` (to be rewritten first)

- [ ] Rewrite `lockfile.md` to lock **inputs**: rosdistro index pinned to a
  commit, optional apt snapshot date (snapshots.ros.org), per dep the rosdep
  key → system packages, release version, source ref
  (`release+<url>#<tag>` / `git+<url>#<sha>`), origin. Not the per-machine
  category (ament vs binary).
- [ ] `Lockfile` read/write (`toml_edit`), `version = 1`, `[[members]]`.
- [ ] Resolver uses the locked index commit and refs; new deps appended,
  removed deps dropped.
- [ ] `rosup resolve --update [-p <dep>]`, `--check` (exit 1 when stale).
- [ ] `--locked` and `--frozen` (`--locked` + `--offline`) on `build`,
  `test`, `resolve`.
- [ ] Fixtures under `tests/fixtures/lockfiles/`; integration tests for
  create, stable re-resolve, `--check` drift, `--locked` failure.

### 2.10 Open questions

- **pip deps** — global `pip install` is blocked on recent Ubuntu (PEP 668).
  Proposal: per-distro venv under the cache, added to the build environment.
- **Non-Debian hosts** — binary "installed" checks exist only for apt/pip.

---

Run `just ci` before marking any item complete.
