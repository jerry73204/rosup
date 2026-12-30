# CLI Reference

## Global Behavior

rosup searches for `rosup.toml` starting from the current directory, walking up
to parent directories. The directory containing `rosup.toml` is the **project
root**. All commands operate relative to the project root.

The upward search stops at the user's home directory and at filesystem mount
boundaries to avoid picking up stale manifests from unrelated parent projects.

If no `rosup.toml` is found, most commands will error with a hint to run
`rosup init`.

### Global flags

| Flag | Description |
|------|-------------|
| `--manifest-path <path>` | Path to `rosup.toml`; bypasses the upward directory search. The parent directory of the file is used as the project root. |
| `-v`, `--verbose` | Increase verbosity (`-v` info, `-vv` debug, `-vvv` trace). With `build` and `test`, also shows the output of every package as it comes. |
| `--inherit-env` | Keep a ROS environment already sourced in the shell instead of replacing it. Fails if it is a different distro than the project's. |

`build` and `test` install missing binary deps and fetch missing source deps
before running (see `rosup build`). `run` and `launch` use what is already
built.

`resolve`, `build`, `test`, `run`, `launch`, `env`, and `shell` build the ROS
environment themselves — there is no need to source a setup script:

1. The inherited environment, with any ROS prefixes sourced earlier removed
   (`--inherit-env` keeps them).
2. The base distro: `[resolve] distro-prefix`, else `/opt/ros/<ros-distro>`
   (`$ROSUP_DISTRO_ROOT/<ros-distro>` when set). If it does not exist but
   the shell has the same distro sourced (e.g. a source build), the sourced
   environment is used; otherwise it is an error with an install hint.
3. `[resolve] overlays`, sourced with `bash` (cached per overlay).
4. The project's dependency prefixes from the artifact cache, in
   dependency order.
5. `install/` — `test`, `run`, `launch`, `env`, and `shell` only.

Layers 2, 4, and 5 are applied by reading the packages' DSV files, the
same way `setup.bash` does it, without starting a shell.

The ROS distro is taken from, in order: the command's flag where one exists
(`--ros-distro` on `init`/`new`, `--distro` on `search`/`clone`),
`[resolve] ros-distro` in `rosup.toml`, the `ROS_DISTRO` environment variable;
`init` and `new` then prompt, other commands error.

---

## Commands

### `rosup new`

Create a new ROS 2 package from a template, with a `rosup.toml`.

```
rosup new <name> [--build-type ament_cmake|ament_python] [--ros-distro <d>]
          [--dep <name>]... [--node <name>] [--destination <dir>]
```

| Option          | Description                                                  |
|-----------------|--------------------------------------------------------------|
| `--build-type`  | `ament_cmake` or `ament_python`; prompted if omitted         |
| `--ros-distro`  | ROS distribution; `ROS_DISTRO` or a prompt if omitted        |
| `--dep <name>`  | Add a `<depend>` entry (repeatable)                          |
| `--node <name>` | Generate a starter node with this name                       |
| `--destination` | Create the package in this directory (default: current dir) |

---

### `rosup init`

Initialize a new `rosup.toml` for an existing package or workspace.

```
rosup init [--workspace] [--lock] [--ros-distro <d>] [--force]
```

| Option        | Description                                                    |
|---------------|----------------------------------------------------------------|
| `--workspace` | Create a workspace manifest instead of a package one           |
| `--ros-distro`| ROS distribution; `ROS_DISTRO` or a prompt if omitted          |
| `--lock`      | Write an explicit locked member list (only with `--workspace`) |
| `--force`     | Overwrite an existing `rosup.toml`                             |

**Behavior:**

- Without `--workspace`: looks for `package.xml` in the current directory.
  Generates a single-package `rosup.toml` with `[package]` populated from
  `package.xml`.
- With `--workspace` (no `--lock`): writes an empty `[workspace]` section,
  enabling Colcon auto-discovery. No `members` key is written.
- With `--workspace --lock`: runs Colcon auto-discovery and writes the full
  `members` list. The list is a snapshot; use `rosup sync` to update it later.
- Adds `.rosup/` to `.gitignore`.

**Examples:**

```bash
# Inside a single package
cd ~/nav2_core && rosup init

# Workspace with auto-discovery (recommended for large workspaces)
cd ~/my_ws && rosup init --workspace

# Workspace with explicit pinned member list
cd ~/my_ws && rosup init --workspace --lock
```

---

### `rosup sync`

Synchronise the `members` list in `rosup.toml` with the current workspace
directory structure.

```
rosup sync [--dry-run] [--check] [--lock]
```

| Option      | Description                                                         |
|-------------|---------------------------------------------------------------------|
| `--dry-run` | Print what would change; do not write                               |
| `--check`   | Exit non-zero if the member list is out of date (CI mode)           |
| `--lock`    | Convert an auto-discovery workspace to an explicit member list      |

**Behavior:**

- Requires a workspace project; errors if `rosup.toml` has `[package]`.
- Runs Colcon auto-discovery to compute the current ground-truth member list.
- Compares against the `members` key (if any) in `rosup.toml`.
- Updates the `members` block in place, preserving all other `rosup.toml`
  content including comments.
- If `members` is absent (auto-discovery mode) and `--lock` is not set,
  prints an informational message and exits without modifying the file.

**Examples:**

```bash
# Update member list after adding/removing packages
rosup sync

# Preview changes without writing
rosup sync --dry-run

# CI: fail if member list is stale
rosup sync --check

# Convert auto-discovery to explicit list
rosup sync --lock
```

---

### `rosup clone`

Clone a package from the ROS index and set it up for development.

```
rosup clone <package_name> [--distro <distro>] [--destination <dir>]
```

| Option          | Description                                          |
|-----------------|------------------------------------------------------|
| `--distro`      | ROS distribution to look up (falls back to rosup.toml, then `ROS_DISTRO` env) |
| `--destination` | Clone into this directory [default: current directory] |

1. Looks up `<package_name>` in the rosdistro distribution cache.
2. Clones the source repository into the destination directory.
3. Generates `rosup.toml` via `rosup init`, with that distro. Inside a
   workspace the clone becomes part of it instead (run `rosup sync` if the
   workspace lists its members).

**Examples:**

```bash
rosup clone nav2_core
rosup clone nav2_core --distro jazzy
rosup clone nav2_core --distro humble --destination src/
```

---

### `rosup build`

Build packages. Installs missing binary deps and fetches missing source deps,
builds source deps into the shared artifact cache if needed, then builds the
workspace with rosup's native engine (or `--colcon`). Packages whose build
type has no native task are built by colcon, one package at a time.

```
rosup build [options]
```

| Option            | Description                                          |
|-------------------|------------------------------------------------------|
| `-p, --packages`  | Build only the specified packages (default: see package scope below) |
| `--workspace`     | Build every member, even from inside a member directory |
| `--deps`          | Also build dependencies of selected packages         |
| `--cmake-args`    | Additional CMake arguments, appended last; takes every following argument (put it last) |
| `--cargo-args`    | Additional cargo arguments for Rust packages; takes every following argument (put it last) |
| `--profile <name>` | Build profile (`[profile.<name>]`, or `dev`, `release`, `deps`) |
| `--release`       | Same as `--profile release`                          |
| `--debug`         | Same as `--profile dev`                              |
| `-j, --jobs <N>`  | Packages built concurrently (overrides `parallel-jobs`), source dependencies included |
| `--compile-jobs <N>` | Compiler jobs within one package (overrides `compile-jobs`), source dependencies included |
| `--native`        | Build with rosup's own engine (the default unless `[build] engine = "colcon"` or `ROSUP_BUILD_ENGINE=colcon`; `docs/dev/design/task-plugins.md` for non-built-in build types) |
| `--colcon`        | Build the whole workspace with colcon |
| `--continue-on-error` | Keep building packages that do not depend on a failed one. A source dependency that fails skips only the dependencies and workspace packages that need it; the command still fails at the end |
| `--merge-install` | Install every package into `install/` instead of `install/<pkg>` |
| `--no-resolve`    | Skip dependency resolution (no install, no fetch); already-fetched source deps are still built |
| `--rebuild-deps`  | Rebuild this project's source deps in the cache even if built |
| `-y, --yes`       | Install system packages without prompting            |
| `--no-install`    | Never run a system installer; fail if packages are missing |
| `--offline`       | No network: no index refresh, no fetch, no install   |
| `--ignore-version-constraints` | Report REP-140 version constraint violations as warnings, not errors |
| `--locked`      | Fail if `rosup.lock` is missing or out of date; never write it |
| `--frozen`      | `--locked` and `--offline` together |
| `--allow-yanked` | Accept versions the registry overlay yanks |
| `--allow-moved-tag` | Accept a release tag whose commit differs from `rosup.lock` or the overlay's record |

See `[profile.<name>]` in `rosup-toml.md` for how profiles merge. With
`profile-dirs = true`, output goes to `build/<profile>/` and
`install/<profile>/`, and `install/setup.*` forward to the last profile
built.

**Package scope:** with no `-p`, running from inside a workspace member's
directory (or any directory below it) scopes the command to that member,
like Cargo. `--workspace` selects every member instead; an explicit `-p`
always wins. The scope is printed to stderr first (`Scope: my_pkg (current
directory; --workspace for all packages)`, `Scope: workspace`, or the `-p`
list). From the workspace root, or in a single-package project, the whole
project is used.

With a package scope, only the dependencies of those packages and of the
workspace packages they depend on are resolved; `rosup.lock` is applied
but not rewritten (`--locked` then checks only their entries).

**Build order:**

1. Warn if base ROS environment (`AMENT_PREFIX_PATH`) is not set.
2. Plan dependencies; unresolvable deps are an error.
3. Install/fetch only what is missing on this machine: binary packages not
   yet installed (checked with `dpkg-query`), source deps without a
   checkout. A second build does no installer or git work. Installing system
   packages prompts on a TTY; without a TTY it requires `--yes`.
4. Build source deps: each needed source dep (and its source deps) is built
   once, with the `deps` profile, into the shared artifact cache
   (`<cache>/install/<distro>/<pkg>/<hash>`) and reused by every project
   with the same build; the project's prefixes are recorded in
   `.rosup/dep-prefixes`. See `rosup cache`.
5. Build user workspace with the dependency prefixes in the environment.

**Examples:**

```bash
rosup build
rosup build -p my_robot_nav
rosup build -p my_robot_nav --deps
rosup build --release
rosup build --rebuild-deps
```

---

### `rosup test`

Run tests. Installs/fetches missing dependencies first (same as `rosup build`),
then runs each package's tests (ctest, pytest, cargo test) with the native
engine, or `colcon test` with `--colcon`. It does not build: run `rosup build` first
(source deps fetched by `rosup test` are built by the next `rosup build`).
A failing test does not stop or skip the tests of other packages. The
summary ends with the test counts of the run (as `colcon test-result`
reports them) and the result files with failures.

```
rosup test [options]
```

| Option                | Description                                |
|-----------------------|--------------------------------------------|
| `-p, --packages`      | Test only the specified packages (default: the member containing the current directory, as for `rosup build`) |
| `--workspace`         | Test every member, even from inside a member directory |
| `--retest-until-pass` | Retry failed tests up to N times           |
| `-j`, `--jobs`        | Packages tested at the same time           |
| `--profile`, `--release`, `--debug` | Which profile's build and install trees to test (default with `profile-dirs`: the last one built) |
| `--native`, `--colcon`, `--merge-install` | As for `rosup build` |
| `--no-resolve`        | Skip dependency resolution                 |
| `-y, --yes`           | Install system packages without prompting  |
| `--no-install`        | Never run a system installer               |
| `--offline`           | No network: no fetch, no install           |
| `--ignore-version-constraints` | Report REP-140 version constraint violations as warnings, not errors |
| `--locked`      | Fail if `rosup.lock` is missing or out of date; never write it |
| `--frozen`      | `--locked` and `--offline` together |
| `--allow-yanked` | Accept versions the registry overlay yanks |
| `--allow-moved-tag` | Accept a release tag whose commit differs from `rosup.lock` or the overlay's record |

**Examples:**

```bash
rosup test
rosup test -p my_robot_nav
rosup test --retest-until-pass 3
```

---

### `rosup add`

Add a dependency to a package's `package.xml`.

```
rosup add <dep_name> [options]
```

| Option          | Description                                              |
|-----------------|----------------------------------------------------------|
| `-p, --package` | Target package (workspace mode; defaults to current dir) |
| `--build`       | Add as `<build_depend>` only                             |
| `--exec`        | Add as `<exec_depend>` only                              |
| `--test`        | Add as `<test_depend>` only                              |
| `--dev`         | Add as `<build_depend>` + `<test_depend>`                |

Without a type flag, adds as `<depend>` (build + build_export + exec).

**Examples:**

```bash
rosup add nav2_core
rosup add nav2_core --exec
rosup add ament_cmake_gtest --test
rosup add sensor_msgs -p my_robot_nav
```

---

### `rosup remove`

Remove a dependency from a package's `package.xml`.

```
rosup remove <dep_name> [options]
```

| Option          | Description                     |
|-----------------|---------------------------------|
| `-p, --package` | Target package (workspace mode) |

Removes all dependency tags (`<depend>`, `<build_depend>`, etc.) matching the
given name.

**Examples:**

```bash
rosup remove nav2_core
rosup remove nav2_core -p my_robot_nav
```

---

### `rosup exclude`

Exclude workspace member packages from discovery. Excluded packages are not
built, and their dependencies are not resolved. Only workspace members (source
packages in the source tree) can be excluded — external packages cannot.

```
rosup exclude [<pattern>...] [--pkg <name>...] [--list]
```

| Option       | Description                                          |
|--------------|------------------------------------------------------|
| `<pattern>`  | Directory path to exclude; `*` is allowed in the last segment and is expanded to the matching directories. The list stores concrete paths only. |
| `--pkg`      | Exclude by package name (looks up the directory path) |
| `--list`     | List current exclude patterns and exit               |

Without arguments or with `--list`, prints the current exclude list.

**Examples:**

```bash
# Exclude every directory matching the last-segment glob
rosup exclude 'src/localization/autoware_isaac_localization/*'

# Exclude by package name (rosup finds the path automatically)
rosup exclude --pkg autoware_isaac_localization_launch

# Exclude every test directory under one package (`**` is not supported;
# `*` only in the last segment)
rosup exclude 'src/perception/my_pkg/tests'

# List current excludes
rosup exclude --list
```

---

### `rosup include`

Re-include a path (or a package) that is currently excluded.

```
rosup include <path>... | --pkg <name>...
```

- If `<path>` is an entry of the exclude list, the entry is removed.
- If `<path>` lies **under** an excluded entry, that entry is split: it is
  replaced by its sibling directories so that only `<path>` comes back.
- `--pkg <name>` resolves a package name to its directory first.

**Examples:**

```bash
# Re-include one Isaac package on ARM64
rosup include src/localization/autoware_isaac_localization/autoware_isaac_localization_launch
rosup include --pkg autoware_isaac_localization_launch
```

---

### `rosup ignore`

Ignore an external dependency during resolution. Use this for deps that are
erroneous in upstream `package.xml` files you cannot modify, or deps only
available on other platforms.

```
rosup ignore [<dep>...] [--list]
```

| Option   | Description                         |
|----------|-------------------------------------|
| `<dep>`  | Dependency name to ignore           |
| `--list` | List currently ignored deps         |

Without arguments or with `--list`, prints the current ignore list.

**Examples:**

```bash
rosup ignore catkin              # ignore a ROS 1 dep
rosup ignore blickfeld-scanner   # ignore a vendor-specific dep
rosup ignore --list              # show ignored deps
```

---

### `rosup unignore`

Stop ignoring an external dependency.

```
rosup unignore <dep>...
```

**Examples:**

```bash
rosup unignore catkin
```

---

### `rosup search`

```
rosup search <query> [options]
```

| Option    | Description                                  |
|-----------|----------------------------------------------|
| `--distro` | Filter to a specific ROS distribution       |
| `--limit`  | Max results to display (default: 20)        |

Package names match by substring; with a registry overlay
(`[resolve] registry-overlay`), keywords and categories from
`<export><rosup>` match too. Each result is followed by its index.ros.org
and docs.ros.org links.

**Examples:**

```bash
rosup search navigation
rosup search "costmap" --distro jazzy
```

---

### `rosup audit`

Check `rosup.lock` against the security advisories of the registry
overlay (`[resolve] registry-overlay` or `ROSUP_REGISTRY_OVERLAY`):
curated ROS advisories and imported GitHub advisories, both OSV.

```
rosup audit [--offline]
```

Prints `<id>  <package> <version>  <summary>  (fixed in <version>)` per
match and exits 1; exits 0 when nothing matches. Needs `rosup.lock` and
an overlay. `rosup build` and `rosup resolve` print a one-line notice per
match.

---

### `rosup source`

Manage source registries — `.repos` files and git repos used as dependency
sources. Packages from registered sources are resolved before rosdep and
rosdistro.

```
rosup source add --repos <file> --name <name>
rosup source add --git <url> [--branch|--tag|--rev <ver>] --name <name>
rosup source list
rosup source remove <name>
```

| Subcommand | Description                                           |
|------------|-------------------------------------------------------|
| `add`      | Register a `.repos` file or git repo as a dep source  |
| `list`     | List registered sources                               |
| `remove`   | Remove a source by name                               |

`add --repos` reads the file first (fetching a URL) and refuses one that
cannot be read or is not a vcstool file with at least one repository;
`--no-check` adds it without that.

**Examples:**

```bash
# Add Autoware as a dependency source
rosup source add --repos autoware.repos --name autoware

# Add a fork of a specific repo
rosup source add --git https://github.com/myfork/nav2.git --branch humble --name my-nav2

# Pin to an exact version
rosup source add --git https://github.com/org/repo.git --tag 1.5.0 --name pinned

# List all sources
rosup source list

# Remove a source
rosup source remove my-nav2
```

---

### `rosup check`

Find packages that launch files, xacro and URDF files name but that will
not be there at launch. Scans the workspace packages and the fetched source
dependencies (`launch/` directories, `*.launch*`, `*.xacro`, `*.urdf`; not
`test/`, `example(s)/`, `sample(s)/`, `deprecated/` or `doc(s)/`, not files named
`example*`, and not comments or Python docstrings) for `$(find pkg)`, `$(find-pkg-share pkg)`, `$(find-pkg-prefix
pkg)`, `pkg="…"` / `package="…"` (XML), `pkg:` / `package:` (YAML), and
`FindPackageShare('pkg')`, `get_package_share_directory('pkg')`,
`package='pkg'` (Python). A package is there when it is a workspace member,
recorded in the current `rosup.lock`, or installed outside rosup (the
distro, overlays); what the last build put in the environment does not
count. `rosup resolve` also drops a removed source dependency from the
environment of `env`, `run` and `launch` before the next build.

A reference inside a part of the launch that an argument turns on or off
(an element with `if=` / `unless=`, `<xacro:if>` / `<xacro:unless>`, a call
with `condition=IfCondition(…)`, a YAML entry with `if:` / `unless:`) is
conditional. Packages referenced only conditionally are listed in a note
and do not fail the check; the others do. Exits 1
when something is missing, listing where each package is referenced.
Plugin class names in parameter files are not covered.

```
rosup check
rosup check --launch <pkg> <file> [ARG:=VALUE]...
rosup check --launch <path/to/file.launch.xml> [ARG:=VALUE]...
```

With `--launch`, one launch tree is evaluated instead of scanned, with
play_launch (`play_launch resolve --missing-packages collect`: a play_launch with
that flag, nightly since 2026-12-26 or a later release; else
`ros-launch-resolve`, or the program `$ROSUP_LAUNCH_RESOLVER` names) in the project environment, the workspace
`install/` included. Launch arguments, conditions, includes and Python run
as `ros2 launch` would run them, so only what that launch needs is
reported:

- packages it locates (`$(find-pkg-share)`, `FindPackageShare`, …) that are
  not installed, with the file and line; an include that needs one was not
  evaluated, so check again after adding them;
- when nothing is missing, the package of every node it starts (composable
  nodes included) that will not be there, with the launch file (its path in
  its package) and line that starts the node. A node started by a package
  outside the workspace (a source dependency's launch file) cannot be
  declared there: declare it in your own launch package that includes that
  file, and report it upstream;
- a workspace package or locked source dependency that is not built yet is a
  note: run `rosup build`, then check again.

A package missing inside a `$(command …)` substitution (the robot
description's `xacro`, typically) stops play_launch's evaluation: rosup
reports that package from xacro's error, with the xacro file, and says the
rest was not evaluated. Add it and check again.

---

### `rosup tree`

Show the project's packages and their direct dependencies, each annotated
with how it resolves (`docs/dev/design/dependency-model.md`): `workspace`,
`ament`, `rosdep: <system packages>`, `source: <repo> @ <branch>`,
`release: <repo>`, `repos: <source> @ <rev>`, `override: <url> @ <rev>`,
`unresolved`, or `ignored` (`ignore-deps`). Versions are shown when known
(member versions, installed ament versions, rosdistro release versions).
Classification only plans: nothing is installed or fetched. Like
`resolve`, it runs in the project environment.

```
rosup tree [-p <pkg>] [-i <dep> | -d] [--edges <kinds>] [--source-only] [--offline]
```

| Option | Description |
|---|---|
| `-p, --package <pkg>` | Show only this package (a workspace member, or a fetched source dependency) |
| `-i, --invert <dep>` | Show the packages that depend on `<dep>`, through source dependencies down to the workspace members |
| `-d, --duplicates` | Show deps shared by two or more packages, most used first |
| `--edges <kinds>` | Comma-separated `build`, `exec`, `test`, `doc` (default: all). `build` = `depend`, `build_depend`, `build_export_depend`, `buildtool_depend`; `exec` = `depend`, `exec_depend` |
| `--source-only` | Classify as `rosup resolve --source-only` would (no rosdep) |
| `--offline` | Never fetch the rosdistro index |

```
$ rosup tree -p cpp_pkg
cpp_pkg v0.2.0
├── rclcpp v16.0.18-1 [ament]
├── ament_cmake [ament]
├── py_pkg v0.1.0 [workspace]
└── cgal [rosdep: libcgal-dev]

$ rosup tree -i rclcpp
rclcpp v16.0.18-1 [ament]
├── cpp_pkg v0.2.0
└── py_pkg v0.1.0

$ rosup tree -d
rclcpp     2 packages  [ament] v16.0.18-1

$ rosup tree -i autoware_system_monitor
autoware_system_monitor [repos: autoware @ 0.48.0]
└── tier4_system_launch v0.48.0 (source dependency)
    └── autosdv_launch v1.0.0
```

Source dependencies are the packages in `.rosup/src` that `rosup.lock`
records as built from source; they are included once fetched.

---

### `rosup list`

List the project's packages, executables, or launch files without building
(`docs/dev/features/list.md`).

```
rosup list pkgs     [-p <pkg>] [--json | -q]
rosup list nodes    [-p <pkg>] [--json | -q]
rosup list launches [-p <pkg>] [--json | -q]
```

- `pkgs` — name, version, build type, path.
- `nodes` — executables found statically: `add_executable` and
  `ament_auto_add_executable` in `CMakeLists.txt` (not `IMPORTED` /
  `ALIAS`), the `EXECUTABLE` of `rclcpp_components_register_node`, and
  `console_scripts` entry points in `setup.py` / `setup.cfg`.
  `${PROJECT_NAME}` and single-value `set()` variables are expanded; targets
  created in loops or CMake functions are not found.
- `launches` — names of `.py`, `.xml`, `.yaml`, `.yml`, and `.launch` files
  under the package's `launch/` directory (recursively): the name
  `rosup launch <pkg> <file>` takes.

| Option | Description |
|---|---|
| `-p, --package <pkg>` | Only this package |
| `--json` | JSON array, one object per package with every field: `package`, `version`, `build_type`, `path`, `nodes`, `launches` |
| `-q, --quiet` | Only names (package, node, or launch file), one per line |

---

### `rosup run`

Run a ROS node in the project environment (base distro, overlays, dep
layer, `install/`) with `ros2 run`. Fails with a hint when the workspace has
not been built.

```
rosup run [--profile <name> | --release | --debug] <package_name> <executable_name> [<args>...]
```

Everything after the executable name goes to the node, as with `ros2 run`,
so rosup's own flags come before the package name. rosup exits with the
node's status (`128 + n` when signal `n` ended it).

With `profile-dirs`, the install tree is `install/<profile>/`: the given
profile, else the last one built. `launch`, `env`, and `shell` take the
same flags.

**Examples:**

```bash
rosup run my_robot_nav nav_node
rosup run my_robot_nav nav_node --ros-args -p use_sim_time:=true
```

---

### `rosup launch`

Launch a ROS launch file in the project environment with `ros2 launch`.

```
rosup launch <package_name> <launch_file> [<args>...]
```

**Examples:**

```bash
rosup launch my_robot_bringup robot.launch.py
rosup launch my_robot_bringup robot.launch.py use_sim_time:=true
```

---

### `rosup env`

Print the shell commands that turn the current environment into the
project's ROS environment (all five layers), for tools not run through
rosup (IDEs, `ros2 topic`, ...).

```
rosup env [--shell bash|zsh|fish]
```

```bash
eval "$(rosup env)"            # bash, zsh
rosup env --shell fish | source
```

Only changed variables are printed: `export`/`unset` lines (bash, zsh) or
`set -gx`/`set -e` (fish, with `*PATH` variables as lists).

---

### `rosup shell`

Start `$SHELL` (default `/bin/bash`) in the project's ROS environment.
`ROSUP_SHELL` is set to the project root inside it. The shell's exit code is
rosup's exit code.

```
rosup shell                  # interactive
rosup shell -c <command>     # run one command and exit with its status
```

---

### `rosup resolve`

Install missing external dependencies without building. Useful for warming a
CI image or checking the plan. `rosup build` and `rosup test` run the same
step automatically.

Only missing deps are acted on: installed system packages and existing source
checkouts are skipped, so repeated runs are no-ops. System packages are
installed by calling the installer directly (`sudo apt-get install`,
`pip install`) with the package names from `rosdep resolve`.

```
rosup resolve [options]
```

| Option          | Description                                      |
|-----------------|--------------------------------------------------|
| `--dry-run`     | Show the resolution plan, then the install command and the sources a real run would act on; changes nothing |
| `-y, --yes`     | Install system packages without prompting (required without a TTY) |
| `--no-install`  | Never run a system installer                      |
| `--offline`     | No network: use the cached index, no fetch/install |
| `--ignore-version-constraints` | Report REP-140 version constraint violations as warnings, not errors |
| `--locked`      | Fail if `rosup.lock` is missing or out of date; never write it |
| `--frozen`      | `--locked` and `--offline` together |
| `--allow-yanked` | Accept versions the registry overlay yanks |
| `--allow-moved-tag` | Accept a release tag whose commit differs from `rosup.lock` or the overlay's record |
| `--source-only` | Force source pull for all deps (skip rosdep)      |
| `--refresh`     | Re-download the rosdistro cache and re-fetch existing source checkouts |
| `--shallow`     | Shallow (`--depth=1`) bare clones                 |
| `--update [<dep>...]` | Re-resolve ignoring `rosup.lock` (all deps, or only the named ones) and rewrite it |
| `--check`       | Exit 1 if `rosup.lock` is missing or out of date; change nothing |

**Workflow:**

```bash
rosup resolve --dry-run    # preview what will be installed
rosup resolve              # interactive: apt prompts, sudo may ask for a password
rosup resolve -y           # non-interactive: no prompts (CI, scripts)
rosup resolve --refresh    # update rosdistro index and source checkouts
```

`rosup resolve`, `rosup build`, and `rosup test` create or update
`rosup.lock`, which pins the URL, ref, and commit of every source dependency
(see `docs/dev/design/lockfile.md`). While it exists, rosdistro updates do not
move locked deps; `rosup resolve --update` takes them in.

```bash
rosup resolve --update            # re-resolve everything
rosup resolve --update nav2_core  # re-resolve one dep
rosup resolve --check             # CI: is rosup.lock current?
rosup build --locked              # CI: build exactly what is locked
```

Without a TTY and without `--yes`, or with `--no-install`, missing system
packages are an error that lists the commands to run. Source dependencies
need no root and are still fetched first, so after running the commands
only the build remains:

```
error: 2 system package(s) must be installed:
  sudo apt-get install libeigen3-dev libpcl-dev
hint: rerun with --yes to install them (no TTY to prompt on), or run the command(s) above
```

---

### `rosup completions`

Shell completions.

```
rosup completions <shell> [--install | --print] [--static]
```

| Option      | Description                                                         |
|-------------|---------------------------------------------------------------------|
| (none)      | Print installation instructions for `<shell>`                       |
| `--install` | Write the script to the shell's completion directory (bash, zsh, fish) |
| `--print`   | Print the raw script to stdout                                      |
| `--static`  | Commands and flags only, without calling back into `rosup`          |

The default script (bash, zsh, fish, elvish, powershell) asks `rosup` for
candidates while completing (`COMPLETE=<shell> rosup -- <words>`), so it
also completes values from the project in the current directory: package
names for `-p` (build, test, add, remove, clean, tree, list), executables for
`rosup run <pkg>`, launch files for `rosup launch <pkg>`, and profile names
(built-ins plus `[profile.*]`) for `--profile`. Re-run `--install` after
upgrading rosup.

---

### `rosup distro`

Find, install, and select ROS distros (`docs/dev/design/toolchain.md`).

```
rosup distro list [--refresh] [--offline]
rosup distro install <distro> [--archive | --source [--variant <v>]] [--no-tools] [-y]
rosup distro default [<distro>]
rosup distro remove <distro>
```

- `list` — ROS 2 distros of the rosdistro index (public, or `[resolve] index`
  / `ROSDISTRO_INDEX_URL`) with status (`active`, `end-of-life`, `rolling`)
  and install state; `*` marks the default. Install state covers
  `/opt/ros/<d>`, archive installs, the project's `[resolve] distro-prefix`
  and the distro sourced in the shell (`ROS_DISTRO` with its prefix in
  `AMENT_PREFIX_PATH`).
- `install` — brings the distro and its tools to a working state, doing
  only the missing steps (rerunning changes nothing): `ros-<d>-ros-base`
  unless the distro is found in any of those places; `ros-dev-tools`
  unless `ros-dev-tools` is installed or `colcon` and `rosdep` are on
  `PATH`; `sudo rosdep init` unless `/etc/ros/rosdep/sources.list.d` has
  files; `rosdep update` unless `~/.ros/rosdep/sources.cache` exists.
  Packages go in one `sudo apt-get install` (needs a TTY or `-y`);
  `--no-tools` skips the tools and rosdep steps. On RHEL-like hosts and
  Fedora the same steps use dnf: EPEL and CRB (not on Fedora), the
  `ros2-release` RPM of the latest `ros-apt-source` release, `dnf makecache
  -y`, `dnf install ros-<d>-ros-base ros-dev-tools` (x86_64 only; other
  architectures are pointed at `--source`).
  When apt has no candidate: without the ROS apt repository it installs the
  `ros2-apt-source` package of the latest release for this Ubuntu release
  (asks first unless `-y`) and runs `apt-get update`; with `ros2-apt-source`
  installed it runs `apt-get update`; a pre-2025 hand-written ROS source file
  is reported with the steps to replace it. On hosts other than Ubuntu and
  its derivatives it fails and points at `distro-prefix`. `--archive` downloads the
  official binary archive from the `ros2/ros2` GitHub release for this host
  and unpacks it into `~/.local/share/rosup/distros/<d>` (no root).
  `--source` builds the distro from source into the same place: the
  `ros2.repos` of the newest final `ros2/ros2` release tag (else the distro
  branch) plus `ros2/variants`, cloned into
  `~/.local/share/rosup/distros/.src/<d>`; system dependencies through
  rosdep; `colcon build --merge-install --packages-up-to <v>` with
  `--variant` `ros_core`, `ros_base` (default) or `desktop`. Reruns with
  the same release and variant do nothing; a failed build is not counted
  as installed and continues on the next run. The first install becomes
  the default.
- `default` — set the distro `rosup init` / `rosup new` use when neither
  `--ros-distro` nor `ROS_DISTRO` is given; prints it without an argument.
- `remove` — delete a distro installed with `--archive`. Refuses apt
  installs.

Commands that build the ROS environment warn when the project's distro is
end-of-life.

---

### `rosup publish`

Check a release and publish it with bloom (`docs/dev/design/registry.md`).

```
rosup publish [--dry-run] [--distro <d>] [--repo <name>] [--new-track] [-p <pkg>]...
```

Preflight per package: `package.xml` valid, one version across packages,
version newer than the released one in the index, `CHANGELOG.rst` section
for the version, clean git tree, tag named after the version. Then runs
`bloom-release --rosdistro <d> --track <d> [--new-track] <repo>` against
the configured index. `<repo>` defaults to the repository the packages are
released from; a first release needs `--repo` (and usually `--new-track`).
`--dry-run` prints the checks and the bloom command only.

---

### `rosup package`

Build Debian packages of members with bloom.

```
rosup package [-p <pkg>]... [--distro <d>] [--out <dir>]
```

For each member in dependency order: copies the package to
`<out>/work/<pkg>`, runs `bloom-generate rosdebian` and
`dpkg-buildpackage -b -us -uc`, and moves the `.deb` files to `<out>`
(default `target/deb`). Sources are not modified. Needs `python3-bloom`,
`fakeroot`, `dpkg-dev`, `debhelper`. A member depending on another member
needs that member's `.deb` installed and a rosdep key for it
(`[resolve] rosdep-sources`).

---

### `rosup cache`

Manage the shared artifact cache of built source dependencies
(`$ROSUP_CACHE_DIR/install`, default `~/.cache/rosup/install`).

```
rosup cache list
rosup cache gc [--older-than <days>] [--sources]   # default 30
rosup cache clean
```

- `list` — every cached build: distro, package, build hash, size, last use.
- `gc` — remove builds not used (built or reused by a `rosup build`) for the
  given number of days, and incomplete builds. With `--sources`, also
  remove source checkouts (`$ROSUP_CACHE_DIR/src`) that no project links to
  and that are older than that, then bare clones (`git/`) left without a
  checkout. Projects are known from `$ROSUP_CACHE_DIR/projects/`, written
  whenever a project resolves; removed sources are fetched again on the
  next build.
- `clean` — remove every cached build. Projects rebuild what they need on
  their next `rosup build`.

---

### `rosup clean`

Remove build artifacts.

```
rosup clean [options]
```

| Option          | Description                                                    |
|-----------------|----------------------------------------------------------------|
| `--all`         | Also remove `install/` (user workspace)                        |
| `--deps`        | Forget the project's dependency prefixes (`.rosup/dep-prefixes`; rebuilt or re-linked on the next build). The cache itself is managed with `rosup cache`. |
| `--deps --src`  | Also remove the `.rosup/src/` links (checkouts stay in the shared cache) |
| `-p, --packages` | Clean only the specified packages from `build/` and `install/` |

Default (no flags): removes `build/` and `log/` only. Prints `Nothing to
clean.` when none of the selected artifacts exist.

**Examples:**

```bash
rosup clean
rosup clean --all
rosup clean --deps
rosup clean -p my_robot_nav
```
