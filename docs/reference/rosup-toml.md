# rosup.toml Reference

`rosup.toml` is the project manifest for rosup. There is exactly one per project,
located at the project root.

A `rosup.toml` operates in one of two modes depending on which top-level section
is present:

- **`[package]`** — single-package mode
- **`[workspace]`** — workspace mode

These two sections are mutually exclusive.

---

## Single-Package Mode

```toml
[package]
name = "my_robot_nav"      # must match <name> in package.xml
```

### `[package]`

| Field  | Type   | Required | Description                          |
|--------|--------|----------|--------------------------------------|
| `name` | string | yes      | Package name. Must match package.xml |

---

## Workspace Mode

```toml
[workspace]
# members is optional — omit for Colcon auto-discovery
members = [
    "src/my_robot_description",
    "src/my_robot_bringup",
    "src/my_robot_navigation",
]
exclude = ["src/experimental"]
```

### `[workspace]`

| Field     | Type     | Required | Description                                      |
|-----------|----------|----------|--------------------------------------------------|
| `members` | string[] | no       | Glob patterns for member package dirs. When absent, rosup discovers packages using Colcon's rules. |
| `base-paths` | string[] | no    | Directories auto-discovery searches, relative to the workspace root (colcon's `--base-paths`). Default: the whole root. |
| `exclude` | string[] | no       | Directory paths (relative to the workspace root) to exclude from member discovery; everything under an entry is excluded. Entries are plain paths, not globs — `rosup exclude` expands a `*` in the last segment into concrete paths. Only affects workspace members — external packages cannot be excluded. |

### Auto-discovery (no `members`)

When `members` is omitted, rosup recursively scans the workspace root using
Colcon's package discovery rules:

- A directory containing `package.xml` is a ROS package. Recursion stops there
  (packages do not nest).
- Directories containing `COLCON_IGNORE`, `AMENT_IGNORE`, or `CATKIN_IGNORE`
  are skipped entirely (including descendants).
- `build/`, `install/`, `log/`, `.rosup/`, and hidden directories (`.git`, etc.)
  are always skipped.
- `exclude` entries prune their directory and everything below it.
- With `base-paths`, only those directories are scanned.

Two packages of the same name are an error, as in colcon: leave the copy
out with `rosup exclude`, or limit discovery with `base-paths`.

```toml
# Minimal workspace manifest — auto-discovers all packages.
[workspace]

# Only src/, for a repository with other package trees (scratch copies,
# firmware) next to it. `rosup init --workspace` writes this when src/
# has packages and other directories hold more.
# [workspace]
# base-paths = ["src"]
```

### Glob mode (`members` present)

Each entry in `members` is a glob pattern expanded relative to the workspace
root:

- `*` matches a single path segment (one directory level).
- `**` matches across directory boundaries (recursive).

```toml
[workspace]
members = ["src/*"]          # direct children of src/ only
# members = ["src/**"]       # all descendants of src/
exclude = ["src/experimental"]
```

A pattern that matches zero directories emits a warning but does not cause an
error. To convert auto-discovery output to a locked list, run `rosup sync --lock`.

### `rosup sync` — keeping the member list up to date

For workspaces with an explicit `members` list, `rosup sync` resynchronises it
with the current directory structure. See `rosup sync` in the CLI reference.

---

## Common Sections

The following sections apply to both modes.

### `[resolve]`

Controls how dependencies are resolved.

```toml
[resolve]
ros-distro = "humble"
overlays = [
    "/opt/ros/humble",
    "/opt/autoware/1.5.0",
]
source-preference = "auto"     # "auto" | "binary" | "source"
source-ref = "release"         # "release" | "dev"
# index = "https://rosdistro.example.com/index.yaml"   # private rosdistro
```

| Field               | Type     | Default  | Description                                    |
|---------------------|----------|----------|------------------------------------------------|
| `ros-distro`        | string   | auto     | ROS distribution to resolve against and to activate. Auto-detected from `ROS_DISTRO` env var if omitted. |
| `distro-prefix`     | path     | `/opt/ros/<ros-distro>` | Install prefix of the base distro, for a distro installed elsewhere (e.g. a source build). Default: `$ROSUP_DISTRO_ROOT/<ros-distro>` (`/opt/ros/<ros-distro>`), else the copy `rosup distro install --archive` unpacked. |
| `overlays`          | string[] | `[]`     | Extra install prefixes on top of the base distro, in underlay→overlay order. rosup sources `setup.bash` from each (with `bash`, result cached) and applies the resulting environment to `resolve`, `tree`, `build`, `test`, `run`, `launch`, `env`, and `shell`. The base distro does not need to be listed. |
| `source-preference` | enum     | `"auto"` | `"auto"`: rosdep binary first, rosdistro source as fallback. `"binary"`: rosdep binary only — never pull rosdistro source. `"source"`: skip rosdep, always pull source. Overrides and `[[resolve.sources]]` apply in every mode. |
| `source-ref`        | enum     | `"release"` | Which ref of a rosdistro source dep to check out. `"release"`: the bloom release repository at the release tag of the distro's version (`release/<distro>/<pkg>/<version>`) — the same code as the binary package; repos without a release fall back to the development branch with a warning. `"dev"`: the development repository at its branch (`source.url` @ `source.version`). |
| `index`             | string   | —        | rosdistro `index.yaml` to resolve against: an `https://` URL, `file://` URL, or path. Falls back to the `ROSDISTRO_INDEX_URL` environment variable, then the public index. The distro's `distribution_cache` is read from it (relative entries are resolved against the index location; `.gz` is decompressed). Each index has its own cache under `~/.cache/rosup/index/index-<hash>/`. Used for private registries (a fork of ros/rosdistro). |
| `registry-overlay`  | string or bool | public overlay | Registry metadata overlay (yanks, advisories, keywords, release tag records, source mirror): a git URL or a local path, or `false`. Without it, `ROSUP_REGISTRY_OVERLAY`, then the public overlay `https://github.com/rosup-index/index.git`. See `docs/dev/design/registry-overlay.md`. |
| `rosdep-sources`    | string[] | `[]`     | Extra rosdep rule files (URLs or paths relative to the project root) with private rosdep keys. rosup runs rosdep with its own sources directory (these files first, then the system lists) and its own rosdep cache, so `/etc/ros/rosdep` and `~/.ros/rosdep` are untouched. Refreshed with the rosdistro cache (24 h, `--refresh`). See `docs/dev/design/registry.md`. |

### `ignore-deps`

Dependency names to skip during resolution. Use this for deps that are
erroneous in upstream `package.xml` files you cannot modify, or deps only
available on other platforms. Only affects external deps — workspace members
cannot be ignored this way (use `[workspace] exclude` instead).

It applies to every edge, including dependencies of source dependencies:
an ignored package is neither fetched nor built, even when a `.repos`
package's `package.xml` names it and its checkout holds it. Use it also for
a dependency that is installed by other means but has no rosdep key (a
vendor SDK `.deb`, say): rosup then does not try to resolve it.

```toml
[resolve]
ignore-deps = ["roscpp", "catkin", "blickfeld-scanner"]
```

### `[resolve.patches]`

Patch files for source dependencies: package name to a list of patch
paths, relative to the project root. Each is applied with `git apply -p1`
in the package's directory, to a copy of its checkout in the cache, before
the package is built. Only source dependencies are patched; patches for
other packages are ignored with a warning.

```toml
[resolve.patches]
autoware_system_monitor = ["patches/system_monitor-include.patch"]
```

### `[[resolve.sources]]`

Register repositories — `.repos` files, rosdistro indexes, or direct git
repos — as dependency sources. Repositories are tried in the order listed,
before the ament environment, rosdep, and rosdistro (stock ROS, the
implicit last repository named `ros`). The first repository that provides
a package supplies it, whatever the versions. See
`docs/dev/design/repositories.md`.

Only repos that provide packages needed by the workspace are checked out;
discovering what a `.repos` or git repository holds clones each repository
bare and shallow into the shared cache.

```toml
# .repos file: path relative to the project root, file:// URL, or http(s) URL
[[resolve.sources]]
name = "autoware"
repos = "autoware.repos"

# Remote .repos file, limited to some packages
[[resolve.sources]]
name     = "nano-ros-ports"
repos    = "https://…/nros13/nano-ros-ports.repos"
packages = ["tf2", "tf2_*", "angles", "tl_expected"]

# rosdistro index (a private or vendor registry)
[[resolve.sources]]
name  = "acme"
index = "https://git.acme.example/rosdistro/raw/main/index-v4.yaml"

# Direct git repo source (Cargo-style)
[[resolve.sources]]
name = "my-nav2-fork"
git = "https://github.com/myfork/navigation2.git"
branch = "humble"            # or tag = "1.5.0" or rev = "abc123"
```

| Field      | Type     | Required | Description |
|------------|----------|----------|-------------|
| `name`     | string   | yes      | Repository name, used in pins, output, and `rosup.lock`. `ros` is reserved. |
| `repos`    | string   | no*      | `.repos` file: path, `file://` URL, or `http(s)://` URL. Remote files are cached for 24 h (`--refresh` refetches; `--offline` uses the cache). |
| `index`    | string   | no*      | rosdistro `index-v4.yaml`: path or URL. The distro entry needs a `distribution_cache`. |
| `distro`   | string   | no       | Distribution of `index` (default: the project's `ros-distro`) |
| `git`      | string   | no*      | Git clone URL; its `package.xml` files are discovered like a `.repos` entry |
| `branch`   | string   | no       | Branch to checkout (with `git`) |
| `tag`      | string   | no       | Tag to checkout (with `git`) |
| `rev`      | string   | no       | Exact commit SHA (with `git`) |
| `packages` | string[] | no       | Package name patterns (`*` = any characters) this repository may supply; default all |

\* Exactly one of `repos`, `index`, or `git` must be set.

When a repository supplies a package stock ROS also has, `rosup resolve`
prints a note, and `rosup.lock` records `repository = "<name>"`. ROS binary
deps that depend on a shadowed package are built from their release tags
instead; installed ones get a warning.

Manage sources via the CLI:

```bash
rosup source add --repos autoware.repos --name autoware
rosup source add --repos https://…/nano-ros-ports.repos --packages 'tf2,tf2_*' --name ports
rosup source add --index https://git.acme.example/rosdistro/index-v4.yaml --name acme
rosup source add --git https://github.com/myfork/nav2.git --branch humble --name my-nav2
rosup source list      # in priority order, ending with `ros`
rosup source remove my-nav2
```

`rosup source add` appends; edit `rosup.toml` to change the order.

### `[resolve.overrides.<dep_name>]`

Override resolution for a specific dependency: build it from a fork
(`git`), or take it from one repository only (`source`).

```toml
[resolve.overrides.nav2_core]
git = "https://github.com/myfork/navigation2.git"
branch = "my-fix"
rev = "abc1234"     # optional: pin to exact commit

[resolve.overrides]
tf2_ros = { source = "ros" }            # stock ROS, skipping every repository
angles  = { source = "nano-ros-ports" } # this repository only
```

| Field    | Type   | Required | Description                          |
|----------|--------|----------|--------------------------------------|
| `git`    | string | no*      | Git repository URL                   |
| `branch` | string | no       | Branch name (with `git`). Default: repo default |
| `rev`    | string | no       | Exact commit hash (with `git`). Overrides branch |
| `source` | string | no*      | A `[[resolve.sources]]` name, or `ros` for stock ROS. A repository that does not provide the package leaves it unresolved. |

\* Exactly one of `git` or `source` must be set.

### `[build]`

Settings shared by every build profile.

```toml
[build]
profile-dirs = true          # build/<profile>/, install/<profile>/
symlink-install = true
parallel-jobs = 8            # packages built concurrently
compile-jobs = 4             # compiler jobs within one package
cmake-args = ["-DCMAKE_EXPORT_COMPILE_COMMANDS=ON"]
mixins = ["ccache"]
env = { CCACHE_DIR = "/tmp/ccache" }
```

| Field              | Type     | Default | Description                              |
|--------------------|----------|---------|------------------------------------------|
| `build-type`       | string   | none    | `CMAKE_BUILD_TYPE` (`Debug`, `Release`, `RelWithDebInfo`, `MinSizeRel`) |
| `cmake-args`       | string[] | `[]`    | Additional CMake arguments               |
| `cargo-args`       | string[] | `[]`    | Additional cargo arguments for Rust packages (`ament_cargo`). `--release` is added when `build-type` is `Release`, `RelWithDebInfo` or `MinSizeRel`, unless they choose a cargo profile themselves |
| `env`              | table    | `{}`    | Extra environment variables for the build |
| `mixins`           | string[] | `[]`    | colcon mixins from `~/.colcon/mixin` (`colcon mixin add/update`); their `cmake-args`, `symlink-install`, and `parallel-workers` are applied |
| `parallel-jobs`    | integer  | auto    | Packages built concurrently (`colcon --parallel-workers`) |
| `compile-jobs`     | integer  | tool default | Compiler jobs within one package (`CMAKE_BUILD_PARALLEL_LEVEL`) |
| `symlink-install`  | bool     | `true`  | Use symlink install                      |
| `engine`           | string   | `"native"` | `"colcon"` builds and tests the whole workspace with colcon (as `--colcon`). Without it, `ROSUP_BUILD_ENGINE` (`native` / `colcon`) applies, then `native` |
| `profile-dirs`     | bool     | `false` | Per-profile output: `build/<profile>/`, `install/<profile>/`, with `install/setup.*` forwarding to the last profile built. `rosup init` and `rosup new` write `true` unless `install/` exists. |

### `[profile.<name>]`

Named build profiles. `dev` (`build-type = "Debug"`), `release`
(`"Release"`), and `deps` (`"Release"`, used for external dependencies)
exist without being declared; declaring them adds to their built-in values.

```toml
[profile.release]
cmake-args = ["-DCMAKE_INTERPROCEDURAL_OPTIMIZATION=ON"]

[profile.asan]
inherits = "dev"
cmake-args = ["-DCMAKE_CXX_FLAGS=-fsanitize=address"]
env = { ASAN_OPTIONS = "detect_leaks=0" }

[profile.release.package.my_msgs]
build-type = "RelWithDebInfo"
```

Fields: all of `[build]` except `profile-dirs`, plus `inherits` (base
profile). `[profile.<name>.package.<pkg>]` accepts `build-type`,
`cmake-args`, `cargo-args`, `env`, `mixins`, `compile-jobs`; such a package is built in
its own `colcon build --packages-select` call.

**Which profile.** `--profile <name>`, `--release` (= `release`), or
`--debug` (= `dev`). Without a flag, a project that uses profiles (any
`[profile.*]` or `profile-dirs = true`) builds `dev`; any other project
applies no profile and injects no build type.

**Merge order**, lowest to highest: `[build]` → the `inherits` chain →
`[profile.<name>]` → `[profile.<name>.package.<pkg>]` → command line
(`--cmake-args`, `-j`, `--compile-jobs`). Scalars replace; `cmake-args`,
`cargo-args` and `mixins` append; `env` merges by key. `build-type` becomes
`-DCMAKE_BUILD_TYPE=<value>` placed before all `cmake-args`, so an explicit
`-DCMAKE_BUILD_TYPE` in `cmake-args` still wins.

External source dependencies (the dep layer) build with the `deps`
profile, never the selected one, in projects that use profiles.

### `[build.overrides.<pkg_name>]` (deprecated)

Read as `[profile.<every profile>.package.<pkg>]`, with a warning. Its
`cmake-args` **append** to the profile's (they used to replace
`[build] cmake-args`); its `parallel-jobs` is ignored with a warning, since
it counts packages — use `compile-jobs`.

```toml
[build.overrides.my_msgs]
cmake-args = ["-DCMAKE_BUILD_TYPE=Debug"]
```

### `[test]`

Test configuration passed to colcon.

```toml
[test]
parallel-jobs = 4
retest-until-pass = 2
```

| Field               | Type    | Default | Description                                |
|---------------------|---------|---------|--------------------------------------------|
| `parallel-jobs`     | integer | auto    | Max parallel test jobs                     |
| `retest-until-pass` | integer | `0`     | Retry failed tests up to N times           |

---

## Full Example — Workspace

```toml
[workspace]
members = ["src/*"]
exclude = ["src/experimental"]

[resolve]
ros-distro = "humble"
overlays = ["/opt/autoware/1.5.0"]
source-preference = "auto"

[resolve.overrides.nav2_core]
git = "https://github.com/myfork/navigation2.git"
branch = "fix-costmap"

[build]
cmake-args = ["-DCMAKE_BUILD_TYPE=RelWithDebInfo"]
symlink-install = true
parallel-jobs = 8

[build.overrides.my_msgs]
cmake-args = ["-DCMAKE_BUILD_TYPE=Debug"]
```

## Full Example — Single Package

```toml
[package]
name = "my_robot_nav"

[resolve]
ros-distro = "humble"

[build]
cmake-args = ["-DCMAKE_BUILD_TYPE=Release"]
```
