# Installation

## Quick start on a new Ubuntu system

```sh
curl -fsSL https://raw.githubusercontent.com/jerry73204/rosup/main/install.sh | sh
rosup distro install jazzy                 # adds the ROS apt repository, installs ROS (sudo)
sudo apt-get install ros-dev-tools         # colcon, rosdep, compilers, git
sudo rosdep init && rosdep update
```

Use the distro of your Ubuntu release: Humble on 22.04, Jazzy on 24.04,
Lyrical on 26.04. If ROS 2 is installed already, skip `rosup distro
install`; rosup finds it.

## Requirements

- Ubuntu 22.04, 24.04 or 26.04, or a derivative (other hosts are not
  supported yet).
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

Set `ROSUP_VERSION=0.3.2` for a specific release, or `ROSUP_INSTALL_DIR`
for another directory. If `~/.local/bin` is not on your `PATH`, the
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
```

Installing with apt needs the ROS 2 apt repository. When it is missing,
`rosup distro install` sets it up with the official `ros2-apt-source`
package (asking first unless you pass `--yes`). The Ubuntu `universe`
component must be enabled, as it is on a standard Ubuntu install.

The first distro you install becomes the default for `rosup new` and
`rosup init`. See [ROS distros](distros.md).

## Set up colcon and rosdep

Both come from the ROS 2 apt repository. rosdep needs its database once
per machine; without it rosup cannot tell which system packages your
dependencies are.

```sh
sudo apt-get install ros-dev-tools   # or: python3-colcon-common-extensions python3-rosdep
sudo rosdep init
rosdep update
```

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
