# rosup — Claude guidance

## Project

Cargo-like package manager for ROS 2. User docs are `docs/guide/` and
`docs/reference/`; contributor docs (design, phases) are under `docs/dev/`.
Phased work items start at `docs/dev/phases/README.md`.

When a change alters user-visible behaviour, update the matching page in
`docs/guide/` and `docs/reference/` along with the code.

## Build, check, and test

Use `just` for all routine tasks. Do **not** call `cargo` directly unless you
need flags or options not exposed by the justfile.

```
just build             # cargo build --all-targets (dev-release profile)
just check             # nightly fmt check + clippy -D warnings
just test              # unit + integration tests (no ROS env needed)
just test-unit         # unit tests only (rosup-core)
just test-integration  # integration tests only (rosup-tests, spawns rosup binary)
just test-ros          # every #[ignore]d ROS-tier test (needs /opt/ros/humble, colcon)
just test-all          # ci + test-ros
just ci                # check + test (for CI)
just run ...           # run the rosup CLI, e.g. just run --help
just install           # cargo install --path crates/rosup-cli
just test-workspace <path> [--distro <d>] [--exclude <pat>...]  # test against real workspace
```

**Run `just ci` before marking any implementation task complete.**

### Integration test binary

`just build` uses the `dev-release` profile (`target/dev-release/`), but
integration tests in `rosup-tests` run the binary `shims::rosup_bin()` finds in
`target/debug/`. After changing `rosup-cli` (package name `rosup`),
`rosup-core`, or `shims`, run:

```
cargo build -p rosup -p shims   # rebuilds target/debug/rosup + shims used by integration tests
just ci                    # then run full CI
```

## Workspace layout

```
Cargo.toml              # workspace manifest only — no [package]
crates/
  rosup-core/           # library: config, package_xml, manifest, init, project
  rosup-cli/            # binary: clap CLI (bin name: rosup)
  shims/                # fake colcon/git/rosdep binaries for integration tests
  rosup-tests/          # integration test crate (spawns rosup binary)
  rosup-index/          # jobs of the registry metadata overlay (rosup-index)
docs/
  guide/                # user guide (task-oriented; linked from README and --help)
  reference/            # rosup.toml and package.xml specs, CLI reference
  dev/                  # contributor docs
    design/             # architecture, dependency model, resolution SSoT
    phases/             # work items by topic; README.md has the roadmap
    testing/            # edge case scenarios from real-world testing
    features/           # feature specs (list, completion, discovery)
index-template/         # skeleton of the registry metadata overlay repository
external/               # cloned third-party repos for study (git-ignored)
tmp/                    # temporary scripts and scratch files (git-ignored)
```

## Test fixtures

Fixture files live in `crates/rosup-core/tests/fixtures/`. Tests load them via
the shared helpers in `lib.rs`:

```rust
use crate::test_helpers::{fixture, fixture_path, copy_fixture, copy_fixture_dir};
```

- Do **not** embed XML content as inline strings in test code. Add a fixture
  file instead.
- For directory-based fixtures (workspace layouts), create them under
  `tests/fixtures/workspaces/` and use `copy_fixture_dir`.
- TOML manipulation uses `toml_edit` for format-preserving edits — no
  hand-rolled string patching.

## Exploration practices

- To explore a full source repo, clone it to `$project/external/` and study
  it locally. Use `gh api` only when peeking at specific files or using
  GitHub-specific features (issues, PRs, releases).
- If you need to run a shell script repeatedly, create a temporary script in
  `$project/tmp/` and run it rather than running the script inline in the
  Bash tool.
- Prefer `$project/tmp/` over `/tmp/` for temporary files.

## Reference projects

- `~/repos/play_launch/` — uses PyO3 to implement mocked Python API for users.
- `~/repos/colcon-cargo-ros2/` — a Colcon plugin for Cargo-based ROS 2
  packages. Shows how Colcon's plugin system works.

## Key conventions

- `package.xml` is the source of truth for ROS 2 deps — rosup reads and writes
  it, never replaces it.
- One `rosup.toml` per project at the root. `[workspace]` and `[package]` are
  mutually exclusive.
- XML manipulation in `manifest.rs` is line-level to preserve comments,
  processing instructions, and indentation.
- Errors use `thiserror` in `rosup-core` and `eyre`/`color-eyre` in `rosup-cli`.
- TOML field names use kebab-case (`ros-distro`, `source-preference`, etc.) via
  `#[serde(rename_all = "kebab-case")]` on config structs.

### rosup.toml — `[resolve]` section

- `ros-distro` resolves via: command flag (`--ros-distro` on `init`/`new`,
  `--distro` on `search`/`clone`; other commands have none) → `rosup.toml` →
  `ROS_DISTRO` env → interactive prompt (`init`/`new`) or error.
- `overlays` is a list of ament prefix paths sourced in underlay-first order
  using `bash` + `setup.bash` (not `sh` + `setup.sh` — ament's POSIX sh
  scripts have bugs with `AMENT_PREFIX_PATH` propagation).
- The ROS environment (`ros_env.rs`, `docs/dev/design/build-environment.md`)
  is built in `cmd_resolve`, `cmd_build`, `cmd_test`, `cmd_run`,
  `cmd_launch`, `cmd_env`, `cmd_shell`, and `cmd_tree` only: previously sourced ROS
  prefixes scrubbed (unless `--inherit-env`) → base distro
  (`distro-prefix`, else `$ROSUP_DISTRO_ROOT`/`/opt/ros` + distro, applied
  from DSV files without a shell) → overlays (bash, cached) →
  dependency prefixes (`.rosup/dep-prefixes`) → `install/` or
  `install/<profile>/` (test/run/launch/env/shell). Other commands
  (`search`, `sync`, `add`, `exclude`, etc.) do not touch the environment.
  Integration tests get fake distro prefixes via `ROSUP_DISTRO_ROOT`.
- `ignore-deps` suppresses specific external dep names during resolution
  (for erroneous or platform-specific deps in unmodifiable `package.xml`
  files). Does not affect workspace members.

### `[workspace] exclude`

- `exclude` stores concrete directory paths (not globs). No entry is a
  prefix of another (invariant maintained by `exclude_add`/`normalize_excludes`).
- The CLI `rosup exclude` accepts `*` in the last path segment and expands
  to concrete paths. `**` is not supported.
- `rosup exclude --pkg <name>` resolves a package name to its directory path.
- Only workspace members can be excluded — external packages cannot.

### Workspace vs package detection

- A directory is a **package** if it has `package.xml` at the root.
- A directory is a **workspace** only when explicitly declared: `--workspace`
  flag on `rosup init`, or detected by `rosup clone` when multiple `package.xml`
  files are found in the cloned repo.
- A `src/` directory alone does **not** imply workspace mode.

### Dependency model

See `docs/dev/design/dependency-model.md` ("Resolution Order in rosup" is the
single source of truth). Resolution priority:

1. Workspace member (colcon builds from source)
2. User override (`[resolve.overrides]`)
3. Registered source (`[[resolve.sources]]`: `.repos` file or git repo)
4. Ament-installed (in `AMENT_PREFIX_PATH`)
5. rosdep binary (apt/pip)
6. rosdistro source (git clone)
7. Unresolved (error)

### Build pipeline

`rosup build` runs three phases:

1. **Ensure deps** — `resolver.plan()` classifies deps (unresolvable → error),
   `resolver.missing()` finds what is not yet satisfied on this machine
   (binary: `dpkg-query`; source: worktree present), and `resolver.execute()`
   installs/fetches only that. Installing needs a TTY or `--yes`;
   `--no-install` / `--offline` forbid it. `--no-resolve` skips this phase.
   `rosup.lock` (`lockfile.rs`) is applied to the plan first and rewritten
   afterwards; `--locked` / `--frozen` fail instead of rewriting it.
2. **Build source deps into the artifact cache** (`cache.rs`) — each needed
   package built once per build hash into
   `<cache>/install/<distro>/<pkg>/<hash>` with the `deps` profile;
   `.rosup/dep-prefixes` lists the project's prefixes, which the
   environment layers in dependency order. The old `.rosup/build|install`
   are removed. In integration tests the fake git writes `echo` packages
   into checkouts, built by the `rosup-task-echo` shim.
3. **Build workspace** — the native engine (default; build types with no
   native task fall back to `colcon build --packages-select` per package),
   or `colcon build` with `--colcon` / `[build] engine = "colcon"` /
   `ROSUP_BUILD_ENGINE=colcon`, with the profile (`profile.rs`) applied.
   `TestEnv` sets `ROSUP_BUILD_ENGINE=colcon`; native tests pass
   `--native`.

### Toolchain and registry (Phase 6)

- `rosup distro` (`distro.rs`): distro list from the rosdistro index,
  install via apt or the `ros2/ros2` binary archive into
  `$ROSUP_DATA_DIR/distros/<d>` (default `~/.local/share/rosup`), default
  distro in `<data>/settings.toml`. See `docs/dev/design/toolchain.md`.
- `[resolve] rosdep-sources` (`resolver/rosdep_sources.rs`): every rosdep
  call gets `ROSDEP_SOURCE_PATH` / `ROS_HOME` of a rosup-managed sources dir.
- `rosup publish` / `rosup package` (`release.rs`) drive bloom. See
  `docs/dev/design/registry.md`.
- Tests: TestEnv sets `ROSUP_DATA_DIR`; shims for `apt-cache`,
  `bloom-release`, `bloom-generate`, `dpkg-buildpackage` record calls (with
  env and cwd) through `shims/src/log.rs`.

### Registry overlay (Phase 6.7)

- `registry/` (`docs/dev/design/registry-overlay.md`): reads an overlay
  (`config.toml`, `derived/`, `recorded/`, `curated/`); `[resolve]
  registry-overlay` (git URL, path, `false`) → `ROSUP_REGISTRY_OVERLAY`
  → `fetch::DEFAULT_LOCATION` (`rosup-index/index`). Yanks refused unless
  `--allow-yanked` (locked: warn); OSV advisories → `rosup audit` and a
  build notice; keyword search; release tag check (`--allow-moved-tag`).
- Repositories (`resolver/sources.rs`, `docs/dev/design/repositories.md`):
  `[[resolve.sources]]` entries (`repos` path/URL, `index`, `git`, with
  `packages` scope) are tried in order before stock ROS (`ros`);
  `[resolve.overrides] <pkg> = { source = … }` pins; `finish_plan` records
  shadows and rebuilds binary dependents; the lock records `repository`.
- `resolver/fallback.rs`: mirror then Software Heritage when a release
  repository cannot be cloned or fetched (`ROSUP_SWH_API` in tests).
- `rosup.lock` records the rosdistro version of ROS binary deps; with
  `--locked`, `Resolver::pin_locked_binaries` turns drifted ones and the
  ROS packages between them and planned binaries into release-tag builds.
- `crates/rosup-index`: the overlay's jobs (keywords, tags, advisories,
  check-yank, mirror, archive); `index-template/` is the overlay skeleton.
- Tests: TestEnv sets `ROSUP_REGISTRY_OVERLAY=false` (no network); the
  fixture overlay is `tests/fixtures/registry_overlay/`;
  `FAKE_GIT_FAIL_URLS` makes the git shim fail for given URLs.

### Conditional deps (REP-149)

The `package_xml` parser evaluates `condition` attributes on dependency
elements with the full REP-149 grammar (`condition.rs`: comparisons, `and`,
`or`, parentheses). `$ROS_VERSION` is bound to `2` and `$ROS_DISTRO` to the
project's `ros-distro` (`condition::set_ros_distro`, called by
`Project::load_at`; else the `ROS_DISTRO` env var). Other variables come
from the environment, `""` when unset (as in catkin_pkg); a malformed
expression evaluates to true, so the dep is kept. ROS 1 conditional deps
(`$ROS_VERSION == 1`) are skipped.
