# Platforms beyond Ubuntu

How rosup supports Debian and RHEL (and, by extension, Fedora and any host
without ROS binaries). Phase 10 implements it. Findings come from tests in
distrobox/podman containers on 2026-12-23: Debian 12 arm64, AlmaLinux 9
arm64 and AlmaLinux 9 x86_64 (emulated).

## What ROS 2 ships per platform

REP 2000, the rosdistro `release_platforms`, and what the ROS
repositories actually serve (checked 2026-12-23):

| Distro | Ubuntu (apt) | RHEL (dnf) | Debian | Archives |
|---|---|---|---|---|
| Humble | 22.04 amd64/arm64 | 8, x86_64 | 11 (source only) | jammy amd64/arm64, centos amd64 |
| Jazzy | 24.04 amd64/arm64 | 9, x86_64 | 12 (source only) | noble amd64/arm64, rhel9 amd64 |
| Kilted (EOL) | 24.04 | 9, x86_64 | 12 (source only) | noble, rhel9 |
| Lyrical | 26.04 amd64/arm64 | 10, x86_64 | 13 (source only) | ubuntu2604 x86_64/aarch64, rhel10 x86_64 |
| Rolling | packages still built for 24.04 | x86_64 | 13 (source only) | nightlies |

- **RHEL:** about 1,700 Jazzy RPMs, x86_64 only; the aarch64 repository
  directories exist but are empty.
- **Debian:** `packages.ros.org/ros2/ubuntu` has `bookworm` and `trixie`
  suites, but they hold only `ros-dev-tools` and `ros-build-essential`
  (colcon, rosdep, vcstool). Every ROS package has to be built from
  source, even though rosdistro lists Debian as a release platform (so
  `rosdep resolve rclcpp` there names `ros-jazzy-rclcpp`, which does not
  exist).
- **Repository setup packages:** `ros-infrastructure/ros-apt-source`
  publishes `ros2-apt-source_<v>.<codename>_all.deb` for Ubuntu and Debian
  codenames and `ros2-release-<v>-1.{el,fc}.noarch.rpm` for RHEL and
  Fedora. Both own the repository definition and its signing key and are
  updated by the package manager, so a key rotation reaches users without
  a rosup release. rosup only ever installs these packages (see
  `toolchain.md`).

## What in rosup is tied to apt

| Area | Today | Needed |
|---|---|---|
| Host detection | `/etc/os-release` `ID`, `ID_LIKE=ubuntu`, `UBUNTU_CODENAME` | a platform *family* (`debian`-like, `rhel`-like) and version |
| `distro install` | apt + `ros2-apt-source`; others get an error | dnf + `ros2-release` on RHEL/Fedora; Debian has nothing to install |
| Dependency resolution | `rosdep resolve` → installer per key | unchanged: rosdep already answers `dnf` on RHEL (verified: resolve, build and run work on AlmaLinux 9 x86_64) |
| Installed check | `dpkg-query`, `rpm -q`, `pip show`, `brew list` | unchanged |
| Install | direct `apt-get install` and `pip install`; other installers fall back to `rosdep install` per key | direct `dnf install` (batching, `-y`, clear errors) |
| ROS packages as binaries | rosdep binary first, rosdistro source second | on hosts without ROS binaries: source for every ROS package |
| Base distro | must exist (`/opt/ros/<d>`, archive, `distro-prefix`, or sourced) | optional: "no base" mode builds it into the artifact cache |
| `rosup package` | bloom → `.deb` | `.rpm` via `bloom-generate rosrpm` + `rpmbuild` (later) |
| Hints | point at `rosup distro install` everywhere | platform-aware |

## Design

### Platform model

`distro::Platform` gains a family and version:

```rust
pub enum Family { Debian, Rhel, Other }
pub struct Platform { os, codename, version, arch, family, ubuntu }
```

- `Debian` covers Debian, Ubuntu and derivatives (`ID` or `ID_LIKE`
  contains `debian`/`ubuntu`); package manager apt.
- `Rhel` covers RHEL, AlmaLinux, Rocky, CentOS Stream and Fedora (`ID_LIKE`
  contains `rhel`/`fedora`, or `ID=fedora`); package manager dnf. `version`
  is the major `VERSION_ID` (`9`), which is what the ROS repository path
  uses (`/ros2/rhel/9/x86_64`).

### ROS binaries available?

`platform_binaries(distro, platform) -> bool`: the ROS repository has
`ros-<d>-ros-base` for this host. Decided from the package manager once the
repository is set up (`apt-cache policy` / `dnf list --available`), so it
stays correct when the ROS project adds or drops a platform. It is false
on Debian (any release), RHEL aarch64, and Ubuntu releases a distro is not
built for.

### `rosup distro install` per family

| Family | Repository | Base package |
|---|---|---|
| Ubuntu | `ros2-apt-source` (done) | `apt-get install ros-<d>-ros-base` |
| RHEL / Fedora | `ros2-release` `.el` / `.fc` RPM, plus EPEL and CRB on RHEL (the ROS RHEL guide's prerequisites) | `dnf install ros-<d>-ros-base` |
| Debian, or no binaries for this host | `ros2-apt-source` for the tools only | none: explain "no base" mode (below) |

RHEL prerequisites change system repositories (EPEL, CRB), so rosup lists
them in the confirmation prompt and runs them only with consent, exactly
as for `ros2-apt-source`.

### "No base" mode: ROS from source

On a host without ROS binaries rosup builds the base itself. It already
has the pieces: rosdistro release repositories (source tier 6), the
artifact cache (`dependency-cache.md`, one build per hash, shared between
projects) and dependency-ordered builds. What is missing is the closure.

- **Trigger:** `[resolve] base = "source"` in `rosup.toml`, or
  automatically (with a notice) when no base distro is found *and*
  `platform_binaries` is false. `base = "installed"` (the default) keeps
  today's behaviour and error.
- **Closure:** every ROS package the project needs (direct dependencies
  that are in rosdistro) is planned as a release source, and so are its
  rosdistro release dependencies, transitively (`DistroCache::release_deps`,
  already used by `depending_on`). Keys not in rosdistro go to rosdep as
  today, which yields apt packages on Debian and dnf packages on RHEL.
- **Bootstrap set:** the packages every ament build needs before
  `package.xml` dependencies apply (`ament_cmake_core`, `ament_package`,
  `ros_environment`, the default RMW and its typesupport chain) come in
  through the closure, because `rclcpp` and the message packages depend
  on them. The default RMW (`rmw_fastrtps_cpp`) is added explicitly, since
  `rmw_implementation` selects it at build time without a `<depend>`.
- **Build:** the artifact cache builds the closure in dependency order with
  the `deps` profile; `.rosup/dep-prefixes` layers them, so the
  environment needs no base prefix (`ros_env` treats "no base" as an empty
  base instead of an error).
- **Cost:** a `rclcpp` + `std_msgs` project needs roughly 100–150
  packages; the first build takes minutes and is shared by every later
  project on the machine (cache keyed by build hash).
- **Lock:** `rosup.lock` already records release sources with their
  commits, so a no-base build is reproducible.

### Direct dnf installs

`install_direct` gains a `dnf` arm (`sudo dnf install -y …`, batched, with
the same error handling as apt), so RHEL stops paying one `rosdep install`
per key.

### Hints

`EnvError::DistroNotFound` and `distro install` errors name what works on
the host: `rosup distro install` on Ubuntu and RHEL x86_64,
`base = "source"` on Debian and on hosts without binaries, `distro-prefix`
everywhere.

## Out of scope

- Windows and macOS (bash setup scripts, `/opt/ros`, different toolchains).
- Yocto/OpenEmbedded (cross-builds; meta-ros owns that workflow).
- conda/RoboStack and pixi as installers (would be a further `installer`
  arm and a `distro install --conda` method).
- `.rpm` output from `rosup package` (bloom supports `rosrpm`; separate
  item).
