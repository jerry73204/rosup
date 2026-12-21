# ROS distros

```sh
rosup distro list                    # distros, status, what is installed; * = default
rosup distro install jazzy           # sudo apt-get install ros-jazzy-ros-base
rosup distro install jazzy --archive # official binary archive, no root
rosup distro default jazzy           # used by rosup new / init without --ros-distro
rosup distro remove jazzy            # only distros installed with --archive
```

## apt or archive

- **apt** (default) installs into `/opt/ros/<distro>` from
  packages.ros.org. It needs sudo and asks first (`-y` to skip the
  prompt). If apt has no candidate, add the ROS apt repository first; the
  error says how.
- **`--archive`** downloads the release archive the ROS project publishes
  on GitHub and unpacks it into `~/.local/share/rosup/distros/<distro>`.
  No root needed; useful on shared machines and in containers. System
  packages that ROS itself needs still come from apt through rosdep.

A project finds its distro in `[resolve] distro-prefix` if set, else
`/opt/ros/<distro>`, else the archive install. Commands warn when the
project's distro is end-of-life.

## A distro built from source

Point `distro-prefix` at its install directory:

```toml
[resolve]
ros-distro = "rolling"
distro-prefix = "/home/me/ros2_rolling/install"
```
