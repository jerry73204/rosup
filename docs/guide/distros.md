# ROS distros

```sh
rosup distro list                    # distros, status, what is installed; * = default
rosup distro install jazzy           # ROS, colcon, rosdep; only what is missing
rosup distro install jazzy --archive # official binary archive, no root
rosup distro install jazzy --source  # build from source (any Linux)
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
project's distro is end-of-life. A plain `rosdep update` leaves
end-of-life distros out, so rosup runs `rosdep update
--include-eol-distros` when the project's distro is end-of-life and
rosdep has no rules for it.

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

## RHEL and Fedora

On RHEL-like hosts (RHEL, AlmaLinux, Rocky) and Fedora, `rosup distro
install` uses dnf: it enables EPEL and CRB (RHEL-likes), installs the
official `ros2-release` RPM (the repository and its key, kept current by
dnf), and installs `ros-<distro>-ros-base` and `ros-dev-tools`, then sets
up rosdep, asking once before sudo. ROS publishes RPMs for x86_64 only;
on arm64 use `--source`. Dependencies of your projects are installed with
`dnf install` as well.

## Other platforms: build from source

ROS binaries exist for Ubuntu and RHEL/Fedora x86_64. Everywhere else, for
example Debian, Fedora, Arch, RHEL on arm64, or Humble on Ubuntu 24.04,
let rosup build the distro:

```sh
rosup distro install jazzy --source                    # ros_base, the default
rosup distro install jazzy --source --variant desktop  # with rviz and Qt tools
```

It takes the sources of the newest ROS release (`ros2.repos` of the
`release-<distro>-<date>` tag), installs their system dependencies with
rosdep (asking before sudo), and builds up to the variant with colcon into
`~/.local/share/rosup/distros/<distro>`. The result has a `setup.bash` and
is found like `/opt/ros/<distro>`, by rosup and by plain `ros2`.

- `ros_core` is about 100 packages, `ros_base` about 150, `desktop`
  about 400 (rviz, Qt); the first build takes minutes to an hour depending
  on the machine.
- Missing tools (git, compilers, cmake, colcon, rosdep) come from the ROS
  apt repository on Debian-like hosts; elsewhere rosup lists what to
  install.
- Rerunning does nothing while the release and variant are the same; a
  newer release or another variant rebuilds incrementally. An interrupted
  build continues where it stopped.
- `rosup distro remove <distro>` deletes the build and its sources
  (`~/.local/share/rosup/distros/.src/<distro>`).
- Projects on such a distro get their ROS dependencies built from their
  release tags (with the dependencies those need), not from
  `ros-<distro>-*` binaries: those install under `/opt/ros` next to a
  second copy of the core packages, and on hosts without ROS binaries
  (Ubuntu 26.04 for Rolling, at the time of writing) they do not exist.
  The same holds for the archive install and `distro-prefix`.

A distro installed another way (conda/RoboStack, your own source build)
works too: point projects at it with `distro-prefix`.

## A distro built from source

Point `distro-prefix` at its install directory:

```toml
[resolve]
ros-distro = "rolling"
distro-prefix = "/home/me/ros2_rolling/install"
```
