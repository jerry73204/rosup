# ROS distros

```sh
rosup distro list                    # distros, status, what is installed; * = default
rosup distro install jazzy           # ROS, colcon, rosdep; only what is missing
rosup distro install jazzy --archive # official binary archive, no root
rosup distro default jazzy           # used by rosup new / init without --ros-distro
rosup distro remove jazzy            # only distros installed with --archive
```

## apt or archive

- **apt** (default) installs into `/opt/ros/<distro>` from
  packages.ros.org. It needs sudo and asks first (`-y` to skip the
  prompt). When the ROS apt repository is not set up yet, rosup sets it up
  by installing the official `ros2-apt-source` package for your Ubuntu
  release. That package owns the repository's signing key and updates it
  with the rest of the system, so a key change by the ROS project needs
  nothing from you or rosup. It also installs `ros-dev-tools` (colcon,
  rosdep, compilers) unless colcon and rosdep are on `PATH`, and runs
  `sudo rosdep init` and `rosdep update` if they were never run.
  Every step is skipped when already done, so rerunning is safe;
  `--no-tools` installs the distro only.
- **`--archive`** downloads the release archive the ROS project publishes
  on GitHub and unpacks it into `~/.local/share/rosup/distros/<distro>`.
  No root needed; useful on shared machines and in containers. System
  packages that ROS itself needs still come from apt through rosdep. The
  release list comes from GitHub's API; if rosup reports its rate limit,
  retry later or set `GITHUB_TOKEN`.

A project finds its distro in `[resolve] distro-prefix` if set, else
`/opt/ros/<distro>`, else the archive install. Commands warn when the
project's distro is end-of-life.

## ROS 2 installed already

rosup uses what is there; `rosup distro install` only installs what is
missing.

- A distro in `/opt/ros/<distro>` (apt, as the ROS guide installs it) is
  found without any setup.
- A distro somewhere else (a source build, conda/RoboStack, an image with
  its own layout): set `distro-prefix` (below). `rosup distro list` also
  shows a distro whose `setup.bash` is sourced in the current shell.

### The 2025 key change

ROS repositories set up before June 2025 by hand (a `ros2.list` file with
`ros-archive-keyring.gpg`) stopped working when that key expired. rosup
detects such a file and tells you to remove it; the next
`rosup distro install` replaces it with `ros2-apt-source`. rosup never
deletes the file itself.

## Other platforms

rosup installs ROS on Ubuntu and its derivatives (Linux Mint, Pop!_OS and
others with `ID_LIKE=ubuntu`, which use their Ubuntu base release). On
Debian, Fedora, RHEL, macOS and Windows, install ROS the way the
[ROS installation guide](https://docs.ros.org/en/rolling/Installation.html)
describes for that platform and point projects at it with `distro-prefix`.
rosup's dependency installs also use apt, so they do not work there yet.

## A distro built from source

Point `distro-prefix` at its install directory:

```toml
[resolve]
ros-distro = "rolling"
distro-prefix = "/home/me/ros2_rolling/install"
```
