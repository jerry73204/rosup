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

`rosup test` runs the tests of what is already built; run `rosup build`
first. Results are summarised at the end, like `colcon test-result`.

## Cleaning

```sh
rosup clean                 # build/ and log/
rosup clean --all           # also install/
rosup clean -p my_nav       # one package's build and install
rosup clean --deps          # forget this project's built dependencies (relinked next build)
rosup cache gc              # remove cached dependency builds unused for 30 days
rosup cache clean           # remove every cached dependency build
```
