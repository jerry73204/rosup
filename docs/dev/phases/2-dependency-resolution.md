# Phase 2 — Dependency Resolution — DONE

Resolve every external dependency in `package.xml` and make it available:
ament environment, rosdep binary packages, or source checkouts. Pin the
result with a lockfile.

Merged from former phases 3 (dependency resolution), 12 (source repos),
13 (resolver improvements), 14.1–14.4 and 15.1–15.2 (Cargo-like workflow,
lockfile), and the related parts of 9 and 10.

Design: `docs/dev/design/dependency-model.md` (resolution order — single source
of truth), `docs/dev/design/dependency-cache.md`, `docs/dev/design/source-repos.md`,
`docs/dev/design/rosdep-resolve.md`, `docs/dev/design/lockfile.md`.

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

**File:** `resolver/rosdep.rs`, design `docs/dev/design/rosdep-resolve.md`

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

### 2.8 Shared source cache — DONE

**Files:** `resolver/store.rs`, `resolver/mod.rs` (`source_pull`),
`resolver/repos_file.rs`, `builder.rs`; tests
`rosup-tests/tests/shared_cache.rs`

- [x] Cache root: `ROSUP_CACHE_DIR` → platform cache dir + `rosup`
  (`$XDG_CACHE_HOME/rosup` or `~/.cache/rosup` on Linux).
- [x] `git/<url-hash>-<name>.git` bare clones (forks with the same name no
  longer collide); `src/<name>/<commit-sha>/` detached checkouts shared by
  projects; every target (tag, branch, rev) resolved to a commit first.
- [x] `<project>/.rosup/src/<name>` is a symlink to the shared checkout;
  `.rosup/refs/<name>` records URL and ref; legacy in-project worktrees are
  replaced by links on the next resolve.
- [x] Lock file per bare clone (`std::fs::File::lock`; MSRV raised to 1.89).
- [x] One-time migration of `~/.rosup/cache` → `index/` and
  `~/.rosup/src/*.git` → `git/` (remote URL read from each clone).
- [x] Dep layer builds from the link targets (`--base-paths` lists them).
- [x] `.repos` package scan uses the same bare clones.
- [x] Real-git check (local repos, no shims): two projects share one release
  checkout; a second resolve does no git work; `source-ref = "dev"` gives a
  sparse checkout with only the needed package and prunes the release link;
  a violated constraint fails with the hint. (Sparse checkout applies to
  development-branch rosdistro deps only; overrides are full checkouts.)

### 2.9 Lockfile — DONE

**Files:** new `lockfile.rs`, `resolver/{mod,store}.rs` (locked commits,
commit recorded in `.rosup/refs/`), `main.rs`; design
`docs/dev/design/lockfile.md` (rewritten); tests `rosup-tests/tests/lockfile.rs`,
fixtures `lockfiles/`

- [x] Design rewritten to lock inputs: per source dep `source`, `url`, `ref`,
  `commit`, `version`; system deps by name; project packages. No index pin
  needed — each source dep carries its own ref and commit.
- [x] `Lockfile` read/write (generated with `toml`, sorted, rewritten only
  on change), `version = 1`, `[[package]]`, `[[dependency]]`.
- [x] Lock applied to every plan: rosdistro deps keep their locked
  ref/commit; `.repos`/override deps only while their configured ref is
  unchanged.
- [x] `rosup resolve --update [<dep>...]`, `--check`.
- [x] `--locked` and `--frozen` on `build`, `test`, `resolve`; checked
  before any work is done.
- [x] Members-only projects get a lock too.
- [x] Unit tests (from_plan, roundtrip against fixture, apply, update,
  drift) and integration tests (create, stable, pin across rosdistro
  update, `--update`, `--update <dep>`, `--check`, `--locked`, `--frozen`).

### 2.10 pip and non-Debian installers — DONE

**File:** `resolver/rosdep.rs`; decisions in `dependency-cache.md`
("Decisions (Phase 2.10)")

- [x] pip deps installed with `python3 -m pip install --user` (the ROS
  interpreter, visible to builds and `ros2 run`); on PEP 668 systems a clear
  error with two ways out (distribution package, or
  `PIP_BREAK_SYSTEM_PACKAGES=1`). Per-distro venv deferred to Phase 4.3.
- [x] Installed checks for dnf/yum (`rpm -q`) and Homebrew (`brew list`),
  besides apt and pip; matching install hints.
- [x] Fixed: the unknown-installer fallback ran `rosdep install` with an
  empty `--rosdistro`.

---

Run `just ci` before marking any item complete.
