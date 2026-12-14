# Architecture

rosup is a Cargo-like package manager for ROS 2. It wraps the existing ROS 2
toolchain (colcon, rosdep, ament) behind a single CLI that provides automatic
dependency resolution, a unified manifest (`rosup.toml`), and a fluent developer
experience.

## Core Principles

1. **`package.xml` is the source of truth for dependencies.** rosup reads and
   writes `package.xml` — it does not replace it. This keeps packages
   interoperable with the broader ROS ecosystem (bloom, rosdep, colcon).

2. **One `rosup.toml` per project, at the root.** Whether the project is a
   single package or a multi-package workspace, there is exactly one `rosup.toml`.
   No per-package sidecar files inside a workspace.

3. **Automatic dependency resolution.** `build` and `test` install missing
   binary deps and fetch missing source deps before running; already
   satisfied deps are skipped. `run` and `launch` use what is installed.

4. **Explicit config first, then binary, then source.** Overrides and
   registered sources win; otherwise ament environment → rosdep binary →
   rosdistro source. The authoritative order is in `dependency-model.md`
   ("Resolution Order in rosup").

5. **rosup builds the environment.** `ros-distro` is enough: rosup applies
   `/opt/ros/<distro>` (or `[resolve] distro-prefix`), the configured
   overlays, the dependency prefixes from the artifact cache, and — for
   test, run, launch, env, and shell —
   `install/`, without the user sourcing anything. A ROS environment already
   sourced in the shell is replaced unless `--inherit-env` is given
   (`build-environment.md`).

## Project Modes

### Single-Package Mode

`rosup.toml` sits next to `package.xml`. Suitable for developing or experimenting
with a single ROS package.

```
my_package/
├── rosup.toml
├── package.xml
├── CMakeLists.txt
└── src/
```

Detected when `rosup.toml` contains a `[package]` section.

### Workspace Mode

`rosup.toml` sits at the workspace root. Member packages live under `src/` (or
other paths declared in `members`). Each member has its own `package.xml` but
no `rosup.toml`.

```
my_workspace/
├── rosup.toml
├── src/
│   ├── my_robot/
│   │   ├── package.xml
│   │   └── CMakeLists.txt
│   └── my_msgs/
│       ├── package.xml
│       └── CMakeLists.txt
├── build/
├── install/
└── log/
```

Detected when `rosup.toml` contains a `[workspace]` section.

## Dependency Resolution

Resolution runs before `build` and `test` (and explicitly via
`rosup resolve`). Each external dependency in the members' `package.xml`
files is classified — override, registered source, ament-installed, rosdep
binary, rosdistro source, or unresolved — in the order defined in
`dependency-model.md`. Only deps not yet satisfied on this machine are then
installed (binary) or cloned (source).

### Source Package Resolution

The rosdistro index is rosup's registry (`registry.md`). It plays the
role of crates.io's index: it maps package names to source repositories,
release repositories and released versions, and it is extended privately
by forking it and pointing `ROSDISTRO_INDEX_URL` (or `[resolve] index`) at
the fork. Unlike crates.io it stores no source itself: the code stays on
GitHub or other git hosts, so source availability depends on the upstream
host. Binaries come from apt repositories (public ROS ones, or private ones
filled by `rosup package`), found through rosdep keys. A static metadata
overlay adds yanks, advisories, a keyword index and a record of release
tag commits without copying any of this data (`registry-overlay.md`).
Old versions are built from their release tags, since packages.ros.org
keeps only the current binary.

Source packages are tracked at the **repository level**, not the package level.
A single repository often contains multiple ROS packages (e.g.,
`common_interfaces` contains `sensor_msgs`, `std_msgs`, `geometry_msgs`, etc.).
rosup groups source-pulled dependencies by repository before cloning to avoid
redundant git operations.

Users can override any dependency via `[resolve.overrides]` in `rosup.toml`,
which is the escape hatch for private or custom forks not listed in rosdistro.

## Storage Layout

External sources and their builds live in a shared user cache; each
project keeps only links to the sources and the list of build prefixes it
uses (`dependency-cache.md`). Distros installed by `rosup distro install
--archive` and the default distro live in the rosup data directory
(`toolchain.md`).

### Shared cache (`$ROSUP_CACHE_DIR`, default `~/.cache/rosup`)

Shared across all projects. Contains only data that is safe to share:

```
~/.cache/rosup/
├── index/                                # rosdistro index + distribution caches
│   ├── humble-cache.yaml                 # default (public) index
│   ├── humble-cache.timestamp
│   ├── index.yaml                        # distro list and status
│   └── index-<hash>/                     # one dir per custom index
├── git/                                  # bare clones, one per URL
│   ├── <hash>-common_interfaces-release.git/   # bloom release repo
│   └── <hash>-navigation2.git/           # development repo / override
├── src/                                  # detached checkouts, keyed by commit
│   ├── sensor_msgs/<sha>/
│   └── navigation2/<sha>/                # sparse for multi-package dev repos
├── install/<distro>/<pkg>/<hash>/        # built source deps (artifact cache)
├── env/                                  # cached overlay environments
├── rosdep/<hash>/                        # private rosdep sources, see registry.md
└── locks/                                # one lock file per bare clone
```

A checkout is created once per commit and never moved, so projects can share
it. Work on one bare clone (clone, fetch, worktree add) is serialised by a
lock file. Built dependencies live under `install/`, one prefix per build
hash (`dependency-cache.md`). The pre-cache layout (`~/.rosup/cache`, `~/.rosup/src`)
is migrated on first use.

### Per-project store (`.rosup/`)

One `.rosup/` directory per project root, analogous to Cargo's `target/`. It is
git-ignored and owned entirely by that project.

```
~/repos/AutoSDV/
├── rosup.toml
├── src/
│   └── my_pkg/package.xml
├── .rosup/                       # per-project, git-ignored
│   ├── src/                      # symlinks into ~/.cache/rosup/src/
│   │   ├── sensor_msgs -> ~/.cache/rosup/src/sensor_msgs/<sha>
│   │   └── rclcpp -> ~/.cache/rosup/src/rclcpp/<sha>
│   ├── refs/                     # URL + ref + commit each link was resolved from
│   └── dep-prefixes              # this project's prefixes in the artifact cache
├── build/                        # colcon build for user's packages
├── install/                      # colcon install for user's packages
└── log/
```

Links the plan no longer uses are removed on the next resolve, and a legacy
in-project worktree is replaced by a link.

## Build Flow

This is the design-level copy of the pipeline; `docs/reference/cli.md`
("`rosup build`") is the user-facing one.

```
0. Environment (build-environment.md)
   └─ scrub sourced ROS → base distro → overlays → dependency prefixes

1. Ensure deps (skipped with --no-resolve)
   └─ plan (rosup.lock applied) → missing → install binary packages /
      fetch source repos → rosup.lock written

2. Source deps → artifact cache (cache.rs, dependency-cache.md)
   └─ each needed package built once per build hash into
      <cache>/install/<distro>/<pkg>/<hash> with the `deps` profile
      (native tasks; colcon --merge-install for other build types)
   └─ .rosup/dep-prefixes lists the project's prefixes; the environment
      is rebuilt with them

3. Workspace
   └─ the native engine (default), or colcon build (--colcon / [build] engine),
      with the profile's settings (build-profiles.md)
```

`rosup run`, `launch`, `env`, and `shell` use the same environment plus
`install/` (or `install/<profile>/`).

## Underlying Tools

rosup delegates to existing ROS 2 tools rather than reimplementing them:

| Task                      | Delegated to                  |
|---------------------------|-------------------------------|
| Build orchestration       | colcon build                  |
| Test orchestration        | colcon test                   |
| Binary dep install        | rosdep → apt/dnf/brew         |
| Source repo index         | rosdistro YAML cache          |
| Source repo object cache  | git (bare clones in ~/.cache/rosup/git) |
| Per-project working trees | git worktree                  |
| Package launch            | ros2 run / ros2 launch        |
