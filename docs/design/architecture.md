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

5. **Require base ROS environment (current).** rosup expects the user to have
   sourced the base ROS installation (`/opt/ros/{distro}/setup.bash`), or
   lists it in `[resolve] overlays`, and warns if `AMENT_PREFIX_PATH` is
   empty. Planned to change: rosup will activate the distro from
   `ros-distro` itself (`build-environment.md`, Phase 4.3).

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

Current layout below. Planned: external sources and dep builds move to a
shared user cache (`~/.cache/rosup`) and `<project>/.rosup/` goes away — see
`dependency-cache.md` (Phases 2.8, 3.7).

### Global store (`~/.rosup/`)

Shared across all projects. Contains only data that is safe to share:

```
~/.rosup/
├── cache/                        # rosdistro YAML files (download cache)
│   ├── humble-cache.yaml
│   └── humble-cache.timestamp
└── src/                          # bare git clones (object store cache)
    ├── common_interfaces-release.git/  # bloom release repo (default source-ref)
    ├── common_interfaces.git/    # development repo (source-ref = "dev", overrides)
    └── rclcpp-release.git/
```

Bare clones act as a download cache: git objects are fetched once globally and
reused across all projects that need the same repository. The global store is
never a colcon workspace — it holds no build or install artifacts.

### Per-project store (`.rosup/`)

One `.rosup/` directory per project root, analogous to Cargo's `target/`. It is
git-ignored and owned entirely by that project.

```
~/repos/AutoSDV/
├── rosup.toml
├── src/
│   └── my_pkg/package.xml
├── .rosup/                         # per-project, git-ignored
│   ├── src/                      # git worktrees backed by ~/.rosup/src/*.git
│   │   ├── sensor_msgs/          # worktree @ release/humble/sensor_msgs/<version>
│   │   └── rclcpp/               # worktree @ release/humble/rclcpp/<version>
│   ├── refs/                     # URL + ref recorded for each worktree
│   ├── build/                    # colcon build artifacts for dep layer
│   └── install/                  # colcon install prefix for dep layer
├── build/                        # colcon build for user's packages
├── install/                      # colcon install for user's packages
└── log/
```

Git worktrees give each project an isolated working directory backed by the
shared object store. Two projects can check out different branches of the same
repository without conflicts or redundant downloads.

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
   └─ colcon build --base-paths .rosup/src \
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
| Source repo object cache  | git (bare clones in ~/.rosup/)  |
| Per-project working trees | git worktree                  |
| Package launch            | ros2 run / ros2 launch        |
