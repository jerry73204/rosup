# Building and testing

## Building

```sh
rosup build                     # the current package, or the whole workspace from its root
rosup build --workspace         # every package, even from inside one
rosup build -p a -p b           # chosen packages
rosup build -p a --deps         # a and the workspace packages it depends on
rosup build -j 4                # 4 packages at a time
rosup build --compile-jobs 8    # 8 compiler jobs per package
rosup build --continue-on-error
```

The packages selected are printed first (`Scope: …`). Building a
selection resolves and installs only what those packages and the
workspace packages they depend on need. It uses `rosup.lock` but does
not rewrite it; a build or `rosup resolve` of the whole workspace does. Output goes to the
usual `build/`, `install/` and `log/`, with symlink install on by default.
With the native engine, symlink install applies to CMake packages; Python
(`ament_python`) packages are copied, so an edit needs a rebuild (a fast
one), and a module deleted from the source stays installed until
`rosup clean -p <pkg>`.

Packages that are up to date are not built again. A change to what they
build against counts: when the overlays, the base distro or the source
dependencies change (an Autoware overlay replaced by Autoware's `.repos`,
say), the packages are rebuilt and CMake configures them from scratch, so
no `<pkg>_DIR` from the old prefixes stays in `CMakeCache.txt`.

## Output and logs

Each package gets a `Starting` and a `Finished` or `Failed` line. What
its commands print goes to `log/latest_build/<pkg>/` in colcon's layout
(`stdout_stderr.log`, `command.log`, …; `log/latest_test/` for tests).
Compiler warnings are shown when the package finishes. When a package
fails, the end of its output and the path of its log are shown, and the
summary lists the packages that were not built because of it. When the
first error line scrolled out of the shown end, it is printed first. `-v`
shows all output as it comes.

With `--continue-on-error`, a failed package (a source dependency
included) skips only what depends on it; the rest is built, the command
fails at the end, and `install/setup.bash` and `rosup env` cover what did
build.

## Profiles

A profile is a named set of build settings.

```sh
rosup build                # dev profile (Debug) once the project uses profiles
rosup build --release      # release profile (Release)
rosup build --profile asan
```

```toml
[build]
cmake-args = ["-DCMAKE_EXPORT_COMPILE_COMMANDS=ON"]
mixins = ["ccache"]

[profile.release]
cmake-args = ["-DCMAKE_INTERPROCEDURAL_OPTIMIZATION=ON"]

[profile.asan]
inherits = "dev"
cmake-args = ["-DCMAKE_CXX_FLAGS=-fsanitize=address"]
env = { ASAN_OPTIONS = "detect_leaks=0" }

[profile.release.package.my_msgs]
build-type = "RelWithDebInfo"
```

With `[build] profile-dirs = true` (written by `rosup new` and
`rosup init`), each profile has its own `build/<profile>/` and
`install/<profile>/`, so switching between debug and release does not
rebuild everything. `rosup run`, `launch`, `env` and `shell` use the last
profile built unless you pass `--profile`.

Source dependencies are always built with the `deps` profile (Release),
whatever profile you choose for your own packages.

## Rust packages

`ament_cargo` packages are built through colcon, with a colcon plugin for
them installed: [colcon-cargo-ros2](https://pypi.org/project/colcon-cargo-ros2/),
or colcon-cargo and colcon-ros-cargo (which also need
`cargo install cargo-ament-build`), as ros2_rust's README uses. Release-like profiles pass `--release` to cargo.
Further cargo arguments go in `cargo-args`, under `[build]` or a profile,
or on the command line after `--cargo-args`:

```toml
[profile.release]
cargo-args = ["--features", "cuda"]
```

## Engines

rosup builds `ament_cmake`, `cmake` and `ament_python` packages itself,
with the same install layout colcon produces. Packages of other build
types are built by colcon, one package at a time. To use colcon for
everything:

```sh
rosup build --colcon
```

or `[build] engine = "colcon"` in `rosup.toml`, or
`ROSUP_BUILD_ENGINE=colcon` in the environment.

## Testing

```sh
rosup test                       # the current package, or the workspace
rosup test -p my_nav
rosup test --retest-until-pass 3
```

`rosup test` runs the tests of what is already built, in the profile
built last unless you pass one; run `rosup build` first. The output of
failing tests is shown, and the full logs are in `log/latest_test/`.

## Cleaning

```sh
rosup clean                 # build/ and log/
rosup clean --all           # also install/
rosup clean -p my_nav       # one package's build and install
rosup clean --deps          # forget this project's built dependencies (relinked next build)
rosup cache gc              # remove cached dependency builds unused for 30 days
rosup cache clean           # remove every cached dependency build
```
