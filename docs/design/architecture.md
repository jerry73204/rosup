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
   overlays, `.rosup/install`, and — for test, run, launch, env, and shell —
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

ROS does not have a central source registry (no crates.io equivalent).
rosdistro is purely an index — it maps package names to git repository URLs
hosted on GitHub or other services. Source availability depends on the upstream
host.

Source packages are tracked at the **repository level**, not the package level.
A single repository often contains multiple ROS packages (e.g.,
`common_interfaces` contains `sensor_msgs`, `std_msgs`, `geometry_msgs`, etc.).
rosup groups source-pulled dependencies by repository before cloning to avoid
redundant git operations.

Users can override any dependency via `[resolve.overrides]` in `rosup.toml`,
which is the escape hatch for private or custom forks not listed in rosdistro.

## Storage Layout

External sources live in a shared user cache; each project keeps only
links to them plus its own dep-layer build. Planned next: dep builds move to
the cache as well and `<project>/.rosup/` goes away (`dependency-cache.md`,
Phase 3.7).

### Shared cache (`$ROSUP_CACHE_DIR`, default `~/.cache/rosup`)

Shared across all projects. Contains only data that is safe to share:

```
~/.cache/rosup/
├── index/                                # rosdistro index + distribution caches
│   ├── humble-cache.yaml                 # default (public) index
│   ├── humble-cache.timestamp
│   └── index-<hash>/                     # one dir per custom index
├── git/                                  # bare clones, one per URL
│   ├── <hash>-common_interfaces-release.git/   # bloom release repo
│   └── <hash>-navigation2.git/           # development repo / override
├── src/                                  # detached checkouts, keyed by commit
│   ├── sensor_msgs/<sha>/
│   └── navigation2/<sha>/                # sparse for multi-package dev repos
└── locks/                                # one lock file per bare clone
```

A checkout is created once per commit and never moved, so projects can share
it. Work on one bare clone (clone, fetch, worktree add) is serialised by a
lock file. The cache is never a colcon workspace — it holds no build or
install artifacts. The pre-cache layout (`~/.rosup/cache`, `~/.rosup/src`)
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
│   ├── refs/                     # URL + ref each link was resolved from
│   ├── build/                    # colcon build artifacts for dep layer
│   └── install/                  # colcon install prefix for dep layer
├── build/                        # colcon build for user's packages
├── install/                      # colcon install for user's packages
└── log/
```

Links the plan no longer uses are removed on the next resolve, and a legacy
in-project worktree is replaced by a link.

## Build Flow

This is the design-level copy of the pipeline; `docs/reference/cli.md`
("`rosup build`") is the user-facing one. Today `rosup build` delegates to
colcon; the native engine (`native-builder.md`) is built but not yet wired
in (Phase 3.5).

```
0. Environment
   └─ apply [resolve] overlays (bash + setup.bash); warn if AMENT_PREFIX_PATH is empty

1. Ensure deps (skipped with --no-resolve)
   └─ plan → missing → install binary packages / fetch source repos

2. Dep layer (only when source deps exist)
   └─ colcon build --base-paths <link targets of .rosup/src/*> \
        --build-base .rosup/build --install-base .rosup/install \
        --packages-up-to <source deps>
   └─ skipped when every needed source dep is already in .rosup/install
   └─ deps that became workspace members are removed from .rosup/install

3. Workspace
   └─ colcon build [--symlink-install] [--packages-select | --packages-up-to ...]
      env: AMENT_PREFIX_PATH = <project>/.rosup/install + overlays
```

`rosup run` and `rosup launch` apply the overlays, then source
`<project>/.rosup/install/local_setup.sh` and `<project>/install/local_setup.sh`
(with `sh`) before delegating to `ros2 run` / `ros2 launch`.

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
