# Installation

## Requirements

- Ubuntu (other hosts are not supported yet).
- A ROS 2 distro: Humble, Jazzy, Kilted or Rolling. rosup can install one
  for you (below).
- `colcon` and `rosdep` (`python3-colcon-common-extensions`,
  `python3-rosdep`). rosup calls rosdep to map dependency keys to system
  packages, and uses colcon for build types it does not build natively.
- `git`.
- A Rust toolchain to install rosup itself ([rustup.rs](https://rustup.rs)).

## Install rosup

```sh
cargo install rosup --locked
rosup --version
```

Upgrade the same way. After an upgrade, re-run
`rosup completions <shell> --install` if you use completions.

## Install a ROS distro

If ROS 2 is already in `/opt/ros/<distro>`, skip this. Otherwise:

```sh
rosup distro list               # distros, their status and what is installed
rosup distro install jazzy      # apt: ros-jazzy-ros-base (asks for sudo)
rosup distro install jazzy --archive   # no root: official binary archive
                                       # into ~/.local/share/rosup/distros/
```

The first distro you install becomes the default for `rosup new` and
`rosup init`. See [ROS distros](distros.md).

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
