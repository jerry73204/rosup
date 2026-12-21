# Dependency Cache — automatic install, release versions, shared store

Design for making `rosup build` fetch, install, and build every external
dependency automatically, using the versions the ROS distribution actually
released, and keeping all external sources and artifacts out of the user's
project directory.

Related: `docs/dev/design/build-environment.md`, `docs/dev/design/build-profiles.md`,
`docs/dev/phases/2-dependency-resolution.md` (2.5–2.8),
`docs/dev/phases/3-build.md` (3.7).

---

## Goals

1. `rosup build` on a fresh checkout works with no prior `rosup resolve`.
2. External deps follow the resolution ladder: binary package first, source
   checkout as fallback.
3. Source deps are checked out at the **released** version of the distro, and
   checked against version constraints in `package.xml` (REP-140).
4. Source checkouts and built dep artifacts live in a shared user cache, not in
   the project. The project directory contains only the user's own `build/`,
   `install/`, `log/`.
5. Reuse existing ROS formats and services only: rosdistro, bloom release
   repos, rosdep, apt. No new server or index format.

## Non-goals

- A version solver. A ROS distro holds exactly one released version per
  repository; that version is the answer. Alternative versions come from
  `[resolve.overrides]` or `[[resolve.sources]]`.
- Hosting packages. A private registry is a fork of rosdistro (see
  "Index location" below).

---

## Starting point (commit 605cde7; rows marked fixed changed since)

| Aspect | Today | Problem |
|---|---|---|
| Auto install | ~~`cmd_build` calls `check_deps_resolved`, which only fails on *unresolvable* deps~~ | Fixed (Phase 2.5) |
| Source version | ~~`rosdistro.rs` uses `source.version` (dev branch, e.g. `humble`)~~ | Fixed (Phase 2.6) |
| Version constraints | ~~`version_gte`/`version_lt`/... parsed in `package_xml.rs`, never checked~~ | Fixed (Phase 2.7) |
| Source location | ~~Bare clone in `~/.rosup/src/<repo>.git`, worktree in `<project>/.rosup/src/<repo>`~~ | Fixed (Phase 2.8) |
| Dep artifacts | `<project>/.rosup/build`, `<project>/.rosup/install` | Rebuilt per project; one merged prefix |
| Dep layer rebuild | ~~`build_dep_layer` skips if `.rosup/install` is non-empty~~ | Fixed (Phase 2.5) |
| Index location | ~~Hard-coded rosdistro cache URL~~ | Fixed (Phase 2.6) |

---

## Resolution ladder

Unchanged in order (as implemented in `Resolver::resolve_one`); refined in
what each step checks.

```
1. Workspace member           colcon/native builder builds it
2. [resolve.overrides]        git url + branch/tag/rev
3. [[resolve.sources]]        .repos / git sources (like Cargo [patch])
4. Ament-installed            present on AMENT_PREFIX_PATH (incl. base distro)
5. rosdep binary              rosdep resolve → apt/pip package
6. rosdistro release          release repo @ release tag      ← changed
7. Unresolved                 error
```

`source-preference = "source"` skips step 5; `"binary"` skips step 6.
Which ref step 6 checks out is a separate setting, so it combines with any
`source-preference`:

```toml
[resolve]
source-ref = "release"   # default: release repo @ release tag
# source-ref = "dev"     # source.url @ source.version (development branch; today's behaviour)
```

### Plan vs. satisfied

The resolver's `plan()` classifies deps. `missing()` (implemented in Phase
2.5) reports which planned deps are not yet **satisfied** on this machine:

| Method | Satisfied when |
|---|---|
| Ament | always (by definition) |
| Binary | every system package is installed (`dpkg-query -W` for apt; `pip show` for pip) |
| Source / override / repos source | the cache holds a built install prefix for the exact (repo, ref, build hash) — see "Artifact cache" |

`rosup build` and `rosup test` run `plan()` → `missing()` and then execute only
the unsatisfied part. When nothing is missing, no network access and no
subprocess other than the cheap installed checks occur.

---

## Release versions from rosdistro

The rosdistro distribution cache already carries everything needed:

```yaml
rclcpp:
  release:
    packages: [rclcpp, rclcpp_action, rclcpp_components, rclcpp_lifecycle]
    tags:
      release: release/humble/{package}/{version}
    url: https://github.com/ros2-gbp/rclcpp-release.git
    version: 16.0.18-1
  source:
    type: git
    url: https://github.com/ros2/rclcpp.git
    version: humble
```

For package `rclcpp_action`, the checkout target is:

- URL: `release.url` (`https://github.com/ros2-gbp/rclcpp-release.git`)
- Ref: `release.tags.release` with `{package}` = `rclcpp_action` and
  `{version}` = `16.0.18-1` → `release/humble/rclcpp_action/16.0.18-1`

Properties of bloom release tags:

- **Immutable.** Safe to share across projects and cache forever.
- **Per package.** Each tag contains exactly one package at its root, so the
  multi-package-repo problem disappears — no sparse checkout needed for the
  release path.
- **Same code as the apt binary.** A source fallback builds what the buildfarm
  built.

Single-package repos use `release/{distro}/{version}` (no `{package}`
placeholder). The template is substituted as given; rosup does not assume a
shape. A template with placeholders other than `{package}` and `{version}`
is treated as "no release".

Implemented (Phase 2.6) layout: bare clone `~/.rosup/src/<repo>-release.git`
(separate from the development repo's `<repo>.git`), one worktree per package
in `.rosup/src/<pkg>/`. Every worktree's URL and ref are recorded in
`.rosup/refs/<name>`; a worktree recorded from another URL (or an unrecorded
one where a release checkout belongs) is replaced, and checkouts the plan no
longer uses are removed (`Resolver::prune`) so the dep layer never sees a
package twice. A present release tag is never re-fetched.

Repos with a `source` entry but no `release` entry (not released into the
distro) fall back to `source.url` @ `source.version` with a warning:
`warning: <pkg> has no release in <distro>; using development branch <branch>`.

### Version constraints (REP-140)

For every dependency edge with `version_eq`/`version_gte`/`version_gt`/
`version_lte`/`version_lt`, rosup compares the constraint against the version
it will provide:

| Method | Version compared |
|---|---|
| Ament | `<version>` from `<prefix>/share/<pkg>/package.xml` |
| Binary | `<version>` from the rosdistro release entry (Debian revision stripped) |
| rosdistro release | `release.version` without the `-N` Debian increment |
| Source / override | `<version>` of the checked-out `package.xml` |

Versions compare as dotted integers (`major.minor.patch`), matching
`catkin_pkg`'s behaviour.

A violated constraint is an **error** for build/test with a hint:

```
error: my_nav requires nav2_core >= 1.2.0, but humble provides 1.1.18
hint: pin a newer version with [resolve.overrides.nav2_core] in rosup.toml
```

`--ignore-version-constraints` downgrades it to a warning.

---

## Index location

rosup reads the rosdistro **index** instead of a hard-coded cache URL:

1. `[resolve] index = "<url>"` in `rosup.toml`
2. `ROSDISTRO_INDEX_URL` environment variable (same variable bloom, rosdep,
   and the `rosdistro` Python library use)
3. Default: `https://raw.githubusercontent.com/ros/rosdistro/master/index-v4.yaml`

From `index.yaml`, rosup takes `distributions.<distro>.distribution_cache`
and later `distribution_status` (for `rosup distro list`, see
`build-environment.md`). A private registry is a fork of rosdistro with its
own `index.yaml`; publishing to it is `bloom-release` against that fork.

Implemented (Phase 2.6) with these details:

- The index may be an `https://` URL, a `file://` URL, or a local path; a
  relative `distribution_cache` is resolved against the index location, and
  the cache is gunzipped only when its name ends in `.gz`.
- For the default index rosup skips downloading `index-v4.yaml` and uses the
  known cache URL `https://repo.ros2.org/rosdistro_cache/<distro>-cache.yaml.gz`.
- Each custom index is cached separately in
  `~/.rosup/cache/index-<sha256 prefix>/` (with an `index.url` note), so
  switching registries never mixes caches.
- `search` and `clone` honour the project's `[resolve] index` when run inside
  a project.

---

## Cache layout

All external state moves to one user-level cache root:

```
$ROSUP_CACHE_DIR (default: $XDG_CACHE_HOME/rosup, i.e. ~/.cache/rosup)
├── index/
│   ├── <index-hash>/index.yaml
│   └── <index-hash>/humble-cache.yaml(.timestamp)
├── git/
│   └── <url-hash>-<repo>.git/            # bare, partial (--filter=blob:none)
├── src/
│   └── <distro>/<pkg>/<ref-key>/         # read-only checkout of one ref
└── install/
    └── <distro>/<pkg>/<build-hash>/      # isolated install prefix of one build
        ├── share/<pkg>/...
        └── .rosup-build.toml             # what produced this prefix
```

- `<ref-key>` is the release tag version (`16.0.18-1`) for release checkouts,
  or the full commit SHA for overrides, `.repos` sources, and `dev` mode.
  Branch names are resolved to a SHA before checkout, so a moving branch never
  aliases an old checkout.
- Checkouts under `src/` are made with `git worktree add --detach` from the
  bare repo and marked read-only. They are never edited in place.
- The existing `~/.rosup/` global store migrates to the new root on first run
  (move `src/*.git` → `git/`, `cache/` → `index/`).

**As implemented (Phase 2.8)** — differences from the sketch above:

- Checkouts are `src/<name>/<commit-sha>/` for every kind of source (the
  release tag is resolved to its commit too); no `<distro>` level, because
  the commit already identifies the content. `<name>` is the package for
  release checkouts and the repo for development-branch checkouts.
- Checkouts are not made read-only on disk. rosup never resets one to
  another commit; the only change it makes is adding sparse paths to a
  shared multi-package checkout (additive, safe for other projects).
- The default index keeps its cache directly in `index/`; custom indexes use
  `index/index-<hash>/`.
- Until Phase 3.7, the project keeps `.rosup/` with links (`src/`), the
  recorded refs (`refs/`), and the dep-layer build (`build/`, `install/`).
  Legacy in-project worktrees are replaced by links automatically on the next
  resolve, so `rosup clean` needs no special legacy handling.
- Locking uses `std::fs::File::lock` (MSRV 1.89), one lock file per URL.

The project keeps only:

```
<project>/
├── rosup.toml
├── rosup.lock          # see docs/dev/design/lockfile.md
├── build/  install/  log/
```

`<project>/.rosup/` is removed. A legacy `.rosup/` is ignored and `rosup clean`
offers to delete it.

### Editing a dependency

Cache checkouts are read-only. To change a dependency, the user brings it into
the workspace (it becomes a workspace member and wins at step 1), e.g.
`rosup clone <pkg>`. This mirrors Cargo, where `~/.cargo/registry/src` is not
edited and `[patch]` points at a local path instead.

---

## Artifact cache

Each source dep is built into its own install prefix (isolated install), keyed
by a build hash:

```
build-hash = sha256(
    distro,
    pkg name, ref-key,
    deps profile settings (see build-profiles.md),
    target triple (os, arch),
    sorted [(dep name, dep build-hash or ament/binary version) for each build dep],
)
```

- Including the dep hashes means rebuilding an upstream dep invalidates every
  downstream prefix, without timestamps.
- Ament and binary deps contribute their installed version, so a system
  upgrade (e.g. `apt upgrade` of `ros-humble-rclcpp`) invalidates source deps
  built against the old version.
- The builder is the native builder from `docs/dev/design/native-builder.md`,
  run with `install-base = <cache>/install/<distro>/<pkg>/<build-hash>`,
  `build-base` in a temporary directory under the cache (deleted on success).
- A prefix is written to a temporary name and renamed into place when the
  build succeeds, so concurrent rosup runs and interrupted builds never see a
  half-built prefix. A lock file per `<pkg>/<build-hash>` stops two processes
  building the same prefix.
- `.rosup-build.toml` records the inputs of the hash for `rosup cache` and for
  debugging.

### As implemented (Phase 3.7, `cache.rs`)

- Hash inputs: distro, package, source (the checkout's canonical path,
  which contains the commit, for checkouts in the shared source cache;
  otherwise path plus a hash of the source tree), target
  (`<arch>-<os>`), build type, the `deps` profile's CMake arguments and
  environment, and per build dependency the dependency's hash (source
  deps) or installed version (from `AMENT_PREFIX_PATH`; empty if not
  installed). Recorded in `.rosup-build.toml`.
- Built **in place** under `<prefix>.lock`, not renamed from a temporary
  directory: CMake configs and colcon's setup scripts embed absolute
  paths. `.rosup-build.toml` is written last and marks the prefix
  complete; an incomplete prefix is wiped and rebuilt. The build
  directory is `<cache>/build-tmp/<pkg>-<hash>`, removed on success.
- Tasks: the native ones (`ament_cmake`, `cmake`, `ament_python`,
  `rosup-task-<type>`, PyO3 bridge); other build types fall back to one
  `colcon build --merge-install` into the prefix. Prefixes are never
  symlink installs.
- The project keeps `.rosup/src` (links) and `.rosup/refs`, plus
  `.rosup/dep-prefixes` (package, prefix per line, topological order)
  written by `rosup build`; `.rosup/build` and `.rosup/install` from the
  old layout are deleted on the next build.
- `rosup cache gc` uses the mtime of `.rosup-build.toml` (refreshed when
  a build reuses the prefix) and removes only prefixes; checkouts in
  `src/` are kept, since projects link to them.

### Garbage collection

`rosup cache gc` deletes prefixes and checkouts not used for N days (atime
of `.rosup-build.toml`, refreshed on every use). `rosup cache clean` deletes
everything. `rosup cache list` shows size per distro/package.

---

## Binary installs

- Grouped into one `sudo apt-get install` call per build (already the case in
  `rosdep.rs`).
- Interactive terminal: print the package list and ask once (`-y`/`--yes`
  skips the prompt).
- Non-interactive (no TTY, e.g. CI): fail with the package list unless `--yes`
  is given.
- `--no-install`: never install; unsatisfied binary deps are an error that
  lists the `apt-get` command to run.
- `--offline`: no network (no index refresh, no fetch, no install). Satisfied
  deps only.

---

## `rosup build` flow (new)

```
1. Load project, profile (build-profiles.md), environment (build-environment.md)
2. plan()        classify external deps (ladder above)
3. check         version constraints, unresolved → error
4. missing()     find missing binary packages and missing cache prefixes
5. install       binary packages (prompt / --yes / --no-install)
6. fetch         bare clones + checkouts for missing source deps
7. build deps    topological order; each missing prefix built into the cache
8. environment   base distro + overlays + needed cache prefixes (dep order)
9. build         workspace members into <project>/build, install
```

`rosup resolve` keeps running steps 2–7 without building the workspace, for
CI images and for warming the cache. `--no-resolve` on `build` skips 2–6
(no install, no fetch) but still runs step 7 for source deps that are
already fetched, as today.

---

## Decisions (Phase 2.10)

- **pip deps.** Installed with `python3 -m pip install --user` — the
  interpreter colcon builds and `ros2 run` use, and a location they see
  without extra environment setup. A per-distro venv was rejected for now:
  ament_python builds and installed console scripts run with the system
  interpreter, so a venv would have to be injected into every build, test,
  and run environment (revisit with Phase 4.3). On PEP 668
  ("externally managed") systems pip refuses; rosup then fails with a hint
  to install the distribution package (`python3-<name>`) or to opt in with
  `PIP_BREAK_SYSTEM_PACKAGES=1`, which pip honours natively and rosdep's
  documentation recommends.
- **Non-Debian hosts.** `missing()` checks installed packages with
  `dpkg-query` (apt), `python3 -m pip show` (pip), `rpm -q` (dnf/yum), and
  `brew list --versions` (Homebrew). Other installers count as missing and
  are delegated to `rosdep install` (now with the correct `--rosdistro`).

## Shared cache on CI

Decided 2026-12-14: documented, not changed. The cache root is
position-independent except for absolute paths baked into install
prefixes by CMake, so moving the cache invalidates it. CI jobs that share
a cache must set `ROSUP_CACHE_DIR` to the same path in every job.
