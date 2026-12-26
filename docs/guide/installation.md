# Installation

## Quick start on a new Ubuntu system

```sh
curl -fsSL https://raw.githubusercontent.com/jerry73204/rosup/main/install.sh | sh
rosup distro install jazzy
```

Use the distro of your Ubuntu release: Humble on 22.04, Jazzy on 24.04,
Lyrical on 26.04. `rosup distro install` does each of these only when it is
missing, so it is safe to run again, also on a machine where ROS is
installed already:

1. adds the ROS apt repository (the official `ros2-apt-source` package);
2. installs `ros-<distro>-ros-base`, unless the distro is found already;
3. installs `ros-dev-tools` (colcon, rosdep, vcstool, compilers, cmake,
   git), unless colcon and rosdep are already on `PATH`;
4. runs `sudo rosdep init` and `rosdep update`.

It asks once before the steps that need sudo (`--yes` skips the question).
`--no-tools` stops after step 2.

## Requirements

- Linux. On Ubuntu 22.04, 24.04 or 26.04 (and derivatives), and on
  RHEL/Fedora x86_64, rosup installs ROS binaries; on other distributions
  it builds ROS from source (`rosup distro install <distro> --source`).
- A ROS 2 distro. rosup can install one for you (below).
- `colcon` and `rosdep`. rosup calls rosdep to map dependency keys to system
  packages, and uses colcon for build types it does not build natively.
  `ros-dev-tools` installs both, plus a C/C++ toolchain and git.

## Install rosup

The install script downloads the prebuilt binary of the latest release
(Linux x86_64 and arm64), checks its SHA-256 and puts it in
`~/.local/bin`. It needs no root:

```sh
curl -fsSL https://raw.githubusercontent.com/jerry73204/rosup/main/install.sh | sh
rosup --version
```

Set `ROSUP_VERSION=0.3.2` for a specific release, `ROSUP_VERSION=nightly`
for the latest build of `main` (rebuilt each night when `main` changed and
its CI passed; it may break), or `ROSUP_INSTALL_DIR` for another
directory. If `~/.local/bin` is not on your `PATH`, the
script says how to add it.

From source instead (needs [Rust](https://rustup.rs) and a C compiler):

```sh
cargo install rosup --locked
```

Upgrade by running the same command again. After an upgrade, re-run
`rosup completions <shell> --install` if you use completions.

## Install a ROS distro

If ROS 2 is already in `/opt/ros/<distro>`, skip this. Otherwise:

```sh
rosup distro list               # distros, their status and what is installed
rosup distro install jazzy      # apt: ros-jazzy-ros-base (asks for sudo)
rosup distro install jazzy --archive   # no root: official binary archive
                                       # into ~/.local/share/rosup/distros/
rosup distro install jazzy --source    # not Ubuntu, or no binaries for your
                                       # release: build it (see ROS distros)
```

Installing with apt needs the ROS 2 apt repository. When it is missing,
`rosup distro install` sets it up with the official `ros2-apt-source`
package (asking first unless you pass `--yes`). The Ubuntu `universe`
component must be enabled, as it is on a standard Ubuntu install.

The first distro you install becomes the default for `rosup new` and
`rosup init`. See [ROS distros](distros.md).

## Set up colcon and rosdep

`rosup distro install` does this (above). By hand, for example with
`--no-tools` or a distro installed another way:

```sh
sudo apt-get install ros-dev-tools   # or: python3-colcon-common-extensions python3-rosdep
sudo rosdep init
rosdep update
```

rosdep needs its database once per machine; without it rosup cannot tell
which system packages your dependencies are.

## Shell completions

```sh
rosup completions bash --install    # or zsh, fish
```

Completions cover commands and flags, package names after `-p`,
executables after `rosup run <pkg>`, launch files after
`rosup launch <pkg>`, and profile names after `--profile`.

## Where rosup keeps things

| Path | What |
|---|---|
| `~/.cache/rosup` (`$ROSUP_CACHE_DIR`) | rosdistro index, git clones, source checkouts, built dependencies. Safe to delete; rebuilt on demand. Prune with `rosup cache gc`. |
| `~/.local/share/rosup` (`$ROSUP_DATA_DIR`) | Distros installed with `--archive`, the default distro setting. |
| `<project>/.rosup/` | Per-project links into the cache. Git-ignored. |
| `<project>/rosup.lock` | Pinned dependency sources. Commit it. |

Next: [Getting started](getting-started.md).
