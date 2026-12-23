# rosup

[![crates.io](https://img.shields.io/crates/v/rosup.svg)](https://crates.io/crates/rosup)
[![CI](https://github.com/jerry73204/rosup/actions/workflows/ci.yml/badge.svg)](https://github.com/jerry73204/rosup/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A Cargo-style package manager for ROS 2.

rosup works with the `package.xml` files and colcon workspaces you already
have. It installs or fetches missing dependencies, builds everything in
order, and runs your nodes in the right environment. You don't need
`rosdep install` or `source install/setup.bash`, and you don't have to
remember colcon flags.

```sh
rosup new my_robot --ros-distro humble --node driver
cd my_robot
rosup add sensor_msgs
rosup build
rosup run my_robot driver
```

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/jerry73204/rosup/main/install.sh | sh
```

This puts the prebuilt binary in `~/.local/bin` (Linux x86_64 and arm64,
no root). Then set up ROS on a new Ubuntu system:

```sh
rosup distro install jazzy
```

It adds the ROS apt repository, installs ROS, colcon, rosdep and the
compilers (`ros-dev-tools`), and initialises rosdep, asking once before
anything that needs sudo. It only does what is missing, so it is safe to
run again. RHEL and Fedora get the same through dnf; on other Linux
distributions `rosup distro install jazzy --source` builds ROS from
source.

Use Humble on Ubuntu 22.04, Jazzy on 24.04, Lyrical on 26.04; an existing
ROS install is used as it is. From source: `cargo install rosup --locked`.
See [Installation](docs/guide/installation.md).

## Use it on an existing workspace

```sh
cd ~/my_ws
rosup init --workspace     # writes rosup.toml; nothing else changes
rosup tree                 # every package and where each dependency comes from
rosup build                # installs missing deps (asks first), then builds
rosup test -p my_pkg
rosup launch my_bringup robot.launch.py
```

You can keep using colcon on the same tree: `rosup build` writes the
usual `build/`, `install/` and `log/`.

## Features

- **Dependencies installed for you.** Missing system packages are
  installed through rosdep and apt, after asking first. ROS packages with
  no binary are built from their release tag, once, into a shared cache
  that every project reuses.
- **No sourcing.** `ros-distro = "humble"` in `rosup.toml` is enough.
  rosup sets up the distro, your overlays, built dependencies and
  `install/` for every command. `eval "$(rosup env)"` and `rosup shell`
  give other tools the same environment.
- **Several package repositories.** You can list Autoware's `.repos` file,
  nano-ros ports, a fork or a private rosdistro index in front of stock
  ROS. Each one can be limited to the packages it should provide, and
  single packages can be pinned to a repository.
- **Reproducible builds.** `rosup.lock` pins the commit of every source
  dependency, and `rosup build --locked` builds exactly that in CI.
- **Security checks.** `rosup audit` checks locked dependencies against
  ROS and GitHub security advisories. Yanked releases and moved release
  tags are refused.
- **Fast builds.** A native build engine handles `ament_cmake`, `cmake`
  and `ament_python` packages, with colcon as a fallback for other build
  types. It supports build profiles (`--release`, custom profiles) and
  per-profile output directories.
- **Workspace tools.** `rosup tree` shows dependency graphs.
  `rosup list nodes|launches` lists executables and launch files without
  building. `rosup exclude` and `rosup ignore` handle packages that don't
  build on every machine. Shell completion covers package and node names.
- **Distros and releases.** `rosup distro install` installs a ROS distro,
  with or without root. `rosup publish` checks a release and then runs
  bloom. `rosup package` builds Debian packages.

## Documentation

- [User guide](docs/guide/README.md): getting started, coming from
  rosdep and colcon, dependencies, repositories, CI, troubleshooting.
- [CLI reference](docs/reference/cli.md) and
  [`rosup.toml` reference](docs/reference/rosup-toml.md).
- `rosup <command> --help` in the terminal.
- [Contributor docs](docs/dev/): design notes and development phases.

## License

MIT
