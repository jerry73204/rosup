# Phase 14 — Cargo-like Workflow

Make `rosup build` a one-command experience: external deps installed and
built automatically at their released versions, stored in a shared cache
outside the project, sourced automatically, and configured through profiles.

Design docs:

- `docs/design/dependency-cache.md`
- `docs/design/build-environment.md`
- `docs/design/build-profiles.md`

Work items are ordered so each one ships independently.

---

## 14.1 Auto-install in `build` and `test`

**Files:** `crates/rosup-core/src/resolver/mod.rs`,
`crates/rosup-core/src/resolver/rosdep.rs`, `crates/rosup-cli/src/main.rs`

- [ ] `Resolver::satisfy(&plan)` — per dep: satisfied / missing.
  Binary: `dpkg-query -W -f='${Status}'` per package. Source: worktree present.
- [ ] `cmd_build` / `cmd_test`: replace `check_deps_resolved` with
  plan → satisfy → execute missing (install binaries, fetch sources).
- [ ] Prompt once for binary installs on a TTY; `--yes` skips; no TTY without
  `--yes` → error listing the `apt-get` command.
- [ ] `--no-install` and `--offline` flags on `build`, `test`, `resolve`.
- [ ] Fix `build_dep_layer` skip logic: build missing deps even when
  `.rosup/install` is non-empty (superseded by 14.7, but needed until then).
- [ ] Integration tests with the rosdep/git shims: fresh project builds with
  no prior `resolve`; second build runs no installer.
- [ ] Idempotent resolution: repeated `rosup resolve` performs no clone,
  fetch, or install when everything is satisfied (carried over from Phase 3).

## 14.2 Release tags and index location

**Files:** `crates/rosup-core/src/resolver/rosdistro.rs`,
`crates/rosup-core/src/config.rs`

- [ ] Parse `release.url`, `release.tags.release`, `release.version`.
- [ ] `PackageSource` carries a release ref: URL + substituted tag
  (`{package}`, `{version}`).
- [ ] Source pull checks out the release tag; no sparse checkout needed on
  this path.
- [ ] Repos without `release` fall back to `source.version` with a warning.
- [ ] `source-preference = "dev"` restores dev-branch behaviour.
- [ ] Read `index.yaml`: `[resolve] index`, then `ROSDISTRO_INDEX_URL`, then
  the default `index-v4.yaml`; take `distribution_cache` from it.
- [ ] Fixtures: extend `rosdistro/humble-cache-sample.yaml`; add
  `rosdistro/index-v4-sample.yaml`.
- [ ] Update `docs/reference/rosup-toml.md` (`index`, `source-preference`).

## 14.3 Version constraints (REP-140)

**Files:** `crates/rosup-core/src/resolver/mod.rs`, new
`crates/rosup-core/src/version.rs`

- [ ] Dotted-integer version parse/compare; strip Debian `-N` increment.
- [ ] Provided version per method (ament package.xml, rosdistro release
  version, checked-out package.xml).
- [ ] Check every constrained edge; violation is an error in build/test,
  a warning in `resolve --dry-run`.
- [ ] `--ignore-version-constraints` flag.
- [ ] Fixtures: package.xml files with `version_gte` / `version_lt`.

## 14.4 Shared cache for sources

**Files:** `crates/rosup-core/src/resolver/store.rs`,
`crates/rosup-core/src/resolver/mod.rs`, `crates/rosup-core/src/git/`

- [ ] Cache root: `ROSUP_CACHE_DIR`, else `$XDG_CACHE_HOME/rosup`, else
  `~/.cache/rosup`.
- [ ] `git/<url-hash>-<repo>.git` bare clones; `src/<distro>/<pkg>/<ref-key>`
  detached read-only worktrees. Branches resolved to SHA before checkout.
- [ ] Per-checkout lock file for concurrent rosup processes.
- [ ] One-time migration from `~/.rosup/{src,cache}`.
- [ ] Dep layer builds from the cache checkouts (still into
  `<project>/.rosup/install` until 14.7).
- [ ] `rosup clean` offers to delete legacy `<project>/.rosup/src`.
- [ ] Manual test (carried over from Phase 13.1): an override of
  `common_interfaces` checks out only the needed package directories; `du -sh`
  of the checkout is much smaller than a full clone.

## 14.5 Automatic build environment

**Files:** `crates/rosup-core/src/overlay.rs`,
`crates/rosup-core/src/build/environment.rs`, `crates/rosup-cli/src/main.rs`

- [ ] Base distro discovery: `[resolve] distro-prefix`, then
  `/opt/ros/<distro>`; error with install hint when missing.
- [ ] Error on a sourced `ROS_DISTRO` different from the configured one.
- [ ] Apply base distro with the DSV builder (no bash).
- [ ] Scrub foreign ROS prefixes from the inherited env; `--inherit-env`.
- [ ] Cache overlay `setup.bash` results keyed by path + mtime.
- [ ] `rosup env [--shell]` and `rosup shell`.
- [ ] `rosup run <pkg> <exe> [-- args]` / `rosup launch <pkg> <file> [-- args]`
  on the same environment, delegating to `ros2 run` / `ros2 launch`
  (closes KI-006, absorbs Phase 6).
- [ ] Forward SIGINT/SIGTERM to the child; propagate its exit code.
- [ ] Warn and suggest `rosup build` when the selected `install/` is missing.
- [ ] Diff test (carried over from Phase 11.5c): DSV-built env of
  `/opt/ros/<distro>` matches the bash-sourced env (requires ROS; `just test-ros`).
- [ ] Update `docs/design/architecture.md` principle 5.

## 14.6 Build profiles

**Files:** `crates/rosup-core/src/config.rs`, new
`crates/rosup-core/src/profile.rs`, `crates/rosup-cli/src/main.rs`

- [ ] `[profile.<name>]` config with `inherits`, `build-type`, `cmake-args`,
  `env`, `mixins`, `parallel-jobs`, `symlink-install`, `package.<pkg>`.
- [ ] Built-in `dev`, `release`, `deps`.
- [ ] Merge order `[build]` → inherits chain → profile → package → CLI;
  inheritance cycle error.
- [ ] `--profile`, `--release`, `--debug`, `-j` on build/test/run/launch/env.
- [ ] `profile-dirs`: `build/<profile>/`, `install/<profile>/`, forwarding
  `install/setup.*` scripts; flat layout for existing projects.
- [ ] colcon mixin reading from `~/.colcon/mixin/`.
- [ ] `[build.overrides]` read as per-package profile settings, with
  deprecation warning.
- [ ] Update `docs/reference/rosup-toml.md` and `docs/reference/cli.md`.

## 14.7 Shared artifact cache for external deps

**Prerequisite:** Phase 11.9 (native builder wired into `rosup build`). Isolated
per-dep install prefixes and build hashes need the native executor; the colcon
path cannot target per-package prefixes outside the project. Until 11.9 lands,
external deps keep building into `<project>/.rosup/install`.

**Files:** `crates/rosup-core/src/builder.rs`,
`crates/rosup-core/src/build/fingerprint.rs`, new
`crates/rosup-core/src/cache.rs`

- [ ] Build hash: distro, pkg, ref-key, `profile.deps`, target, dep hashes /
  installed versions.
- [ ] Build each external dep into
  `<cache>/install/<distro>/<pkg>/<build-hash>` (temp dir + rename, lock).
- [ ] `.rosup-build.toml` metadata; atime refresh on use.
- [ ] Environment layers the needed prefixes in topological order (14.5).
- [ ] Remove `<project>/.rosup/`; `--rebuild-deps` rebuilds the project's
  dep prefixes.
- [ ] `rosup cache list | gc [--older-than] | clean`.

## 14.8 Documentation consistency

- [ ] Single resolution-order source of truth in `dependency-model.md`;
  `architecture.md`, `resolution-ssot.md`, `source-repos.md` link to it.
- [ ] `rosup-toml.md`: overlays use `setup.bash`; `exclude` holds concrete
  paths; fix `source-preference` descriptions.
- [ ] `cli.md`: remove duplicate `rosup search`; `build` flow matches code.

---

Run `just ci` (after `cargo build -p rosup-cli`) before marking any item
complete.
