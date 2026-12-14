# Build task plugins

How the native build engine (the default for `rosup build`, Phase 3.5)
builds a package whose build type is not built in.

Lookup order for a package's build type (`build/task/mod.rs`,
`for_build_type`):

1. Built-in tasks: `ament_cmake`, `cmake`, `ament_python`.
2. A subprocess plugin: an executable `rosup-task-<build_type>` on `PATH`.
3. With the `pyo3` cargo feature: the colcon build plugin registered for the
   type as `ros.<type>` or `<type>` (`pyo3-plugin-bridge.md`); for example
   `ament_cargo` from colcon-cargo-ros2.
4. colcon fallback (Phase 3.8): if `colcon` is on `PATH`, that package
   alone is built by `colcon --log-base <build>/colcon-log build
   --base-paths <parent of source> --packages-select <pkg> --build-base
   <build> --install-base <install> [--merge-install]
   [--symlink-install] [--cmake-args ...]` with the package's build
   environment, so colcon's own extensions build it into the same layout.
   colcon exits 0 when no extension identifies the package, so a missing
   `share/<pkg>` afterwards is an error.
5. Otherwise the build fails with an error naming what was looked for.

## Subprocess protocol (version 1)

rosup runs the plugin once per package and verb:

```
rosup-task-<build_type> build
rosup-task-<build_type> test
```

- **Working directory:** the package source directory.
- **Environment:** the package's build environment — the project
  environment (base distro, overlays, dependency layer), the profile's
  `env`, and the install prefixes of the package's workspace dependencies.
- **stdin:** one JSON object, then EOF:

```json
{
  "protocol": 1,
  "verb": "build",
  "package": "my_pkg",
  "build_type": "cargo",
  "source_path": "/ws/src/my_pkg",
  "build_base": "/ws/build/my_pkg",
  "install_base": "/ws/install/my_pkg",
  "symlink_install": true,
  "cmake_args": ["-DCMAKE_BUILD_TYPE=Debug"],
  "jobs": 4,
  "dependency_prefixes": ["/ws/install/my_msgs"],
  "runtime_dependencies": ["my_msgs"]
}
```

  `cmake_args` are the profile's merged arguments (plugins may ignore
  them); `jobs` is the profile's `compile-jobs` or `null`.
- **stdout / stderr:** passed through to the terminal.
- **Exit code:** 0 is success; anything else fails the package.

The plugin installs into `install_base`. After a successful `build`, rosup
writes the colcon layer itself — `share/<pkg>/hook/*`,
`share/<pkg>/package.{dsv,sh,bash,zsh}`, and
`share/colcon-core/packages/<pkg>` — exactly as for built-in tasks, so the
plugin only has to install files. The package is rebuilt only when its
fingerprint (sources, configuration, dependency fingerprints) changes.

Fields may be added in later protocol versions; plugins must ignore unknown
fields. An incompatible change increments `protocol`.

The `shims` crate contains `rosup-task-echo`, the test plugin the
integration tests (`rosup-tests/tests/native_build.rs`) use.
