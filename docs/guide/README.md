# rosup user guide

rosup is a Cargo-style package manager for ROS 2. You keep your
`package.xml` files and your colcon layout. rosup reads them, installs or
fetches what is missing, builds everything in the right order, and runs
your nodes in the right environment, so there is no `rosdep install`, no
`source install/setup.bash`, and no long colcon command lines to remember.

## Contents

1. [Installation](installation.md): install rosup, a ROS distro and shell
   completions.
2. [Getting started](getting-started.md): a new package, an existing
   package, an existing workspace.
3. [Coming from rosdep and colcon](coming-from-colcon.md): what each
   familiar command becomes.
4. [Dependencies](dependencies.md): adding deps, how rosup finds them,
   `rosup resolve`, `rosup tree`, ignoring and excluding.
5. [Repositories](repositories.md): Autoware, nano-ros ports, forks and
   private indexes next to stock ROS.
6. [Building and testing](building.md): profiles, engines, the dependency
   cache, cleaning.
7. [Running and the environment](environment.md): `run`, `launch`, `env`,
   `shell`, overlays.
8. [Lockfile, CI and security](lockfile-and-ci.md): `rosup.lock`,
   reproducible builds, `rosup audit`, yanked releases.
9. [ROS distros](distros.md): `rosup distro` and rootless installs.
10. [Releasing packages](releasing.md): `rosup publish`, Debian packages,
    private registries.
11. [Troubleshooting](troubleshooting.md): common errors and what to do.

## Reference

- [CLI reference](../reference/cli.md): every command and flag.
- [`rosup.toml` reference](../reference/rosup-toml.md): every setting.
- [`package.xml` reference](../reference/package-xml.md): the format rosup
  reads.

`rosup <command> --help` prints the same information in the terminal.
