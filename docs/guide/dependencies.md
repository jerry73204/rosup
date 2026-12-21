# Dependencies

`package.xml` stays the source of truth. rosup reads the dependencies you
declare there and works out how to provide each one.

## Adding and removing

```sh
rosup add rclcpp                  # <depend>: build, export and run
rosup add std_msgs --exec         # <exec_depend> only
rosup add ament_cmake_gtest --test
rosup add eigen --build           # <build_depend> only
rosup add sensor_msgs -p my_nav   # a specific workspace package
rosup remove std_msgs
```

Edits are made in place: comments, element order and indentation are kept.
Inside a workspace, `add` and `remove` target the package whose directory
you are in, unless you pass `-p`.

## Where a dependency comes from

For each dependency, rosup takes the first of these that applies:

1. **Workspace package.** Another package in the same workspace is built
   from your tree.
2. **Override.** `[resolve.overrides.<name>]` in `rosup.toml`: a fork, a
   pinned commit, or one repository only.
3. **Repository.** A `[[resolve.sources]]` entry (a `.repos` file, a git
   repository or a rosdistro index) that provides the package. See
   [Repositories](repositories.md).
4. **Installed.** Already installed in the base distro or an overlay.
5. **System package.** rosdep maps the key to an apt or pip package,
   which rosup installs.
6. **Source.** The package's release in rosdistro, checked out at its
   release tag (the same code as the binary package) and built into the
   shared cache.
7. Otherwise the dependency is **unresolved** and the command fails,
   naming it.

`source-preference` in `[resolve]` changes steps 5 and 6: `"binary"`
never builds rosdistro packages from source, `"source"` skips rosdep for
ROS packages. Version constraints in `package.xml` (`version_gte` and so
on) are checked against what resolution provides.

## Seeing the plan

```sh
rosup tree                 # every package and how each dependency resolves
rosup tree -p my_nav       # one package
rosup tree -i rclcpp       # which packages depend on rclcpp
rosup tree -d              # dependencies shared by several packages
rosup resolve --dry-run    # what would be installed or fetched
```

`rosup tree` labels each dependency: `workspace`, `ament` (installed),
`rosdep: <system packages>`, `release: <repo>`, `source: <repo> @ <branch>`,
`repos: <source> @ <rev>`, `override: …`, `ignored` or `unresolved`.
Nothing is installed or fetched.

## Installing what is missing

`rosup build` and `rosup test` install and fetch missing dependencies
before they run. `rosup resolve` does only that step, which is useful to
prepare a machine or a CI image:

```sh
rosup resolve              # asks before running sudo apt-get install
rosup resolve -y           # no prompt (scripts, CI)
rosup resolve --refresh    # re-download the rosdistro index first
```

Only what is missing is acted on: installed system packages and existing
checkouts are skipped, so running it again does nothing. Without a
terminal and without `-y`, rosup stops and prints the exact `apt-get`
command to run.

Flags shared by `resolve`, `build` and `test`:

| Flag | Effect |
|---|---|
| `-y`, `--yes` | Install system packages without asking |
| `--no-install` | Never run apt or pip; fail if something is missing |
| `--offline` | No network at all: cached index, no fetch, no install |
| `--locked` | Use `rosup.lock` exactly; fail if it is missing or out of date |
| `--frozen` | `--locked` and `--offline` together |

## Dependencies you cannot use

Some upstream `package.xml` files name dependencies that are wrong or do
not exist on your platform (ROS 1 leftovers, vendor SDKs). Ignore them
without editing the file:

```sh
rosup ignore catkin
rosup ignore blickfeld-scanner
rosup ignore --list
rosup unignore catkin
```

To leave whole workspace packages out of the build (for example GPU-only
packages on a laptop), exclude them instead:

```sh
rosup exclude 'src/perception/*_cuda'
rosup exclude --pkg tensorrt_yolox
rosup include --pkg tensorrt_yolox     # bring it back
rosup exclude --list
```

Excluded packages are not built and their dependencies are not resolved.

## Source dependencies

Source dependencies are cloned once into `~/.cache/rosup/git`, checked out
per commit under `~/.cache/rosup/src`, and linked into the project's
`.rosup/src/`. Each is built once per configuration into
`~/.cache/rosup/install` and reused by every project. They are never
mixed into your `build/` and `install/`.

```sh
rosup build --rebuild-deps     # rebuild this project's source deps
rosup cache list               # what is cached and how big
rosup cache gc                 # remove builds unused for 30 days
rosup cache gc --sources       # also unused checkouts and clones
```

If a release repository has disappeared from GitHub, rosup fetches the
same commit from the rosup mirror or from Software Heritage, and checks
it hashes to the commit it expected.

Next: [Repositories](repositories.md).
