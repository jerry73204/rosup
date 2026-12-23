# Phase 10 — Platforms beyond Ubuntu

Debian and RHEL support, from the container tests of 2026-12-23. Design:
`docs/dev/design/platforms.md`. Supersedes the 2026-12-14 decision that
support beyond Ubuntu stays future work.

## Done

- Ubuntu derivatives (`ID_LIKE=ubuntu`) are treated as their Ubuntu base
  release; other hosts get an error pointing at `distro-prefix`
  (`distro.rs`, `unsupported_host`).
- `distro list` / `install` / `default` find a base distro in
  `distro-prefix` or sourced in the shell, so a source build on any
  platform is recognised.
- `distro install` sets up the ROS apt repository with `ros2-apt-source`.

---

## Open

### 10.1 Platform model and hints

**Files:** `distro.rs`, `ros_env.rs`, `rosup-cli/src/toolchain.rs`

- [ ] `Platform` gains `family` (Debian-like, RHEL-like, other) and
  `version` (`VERSION_ID` major) from `/etc/os-release`; tests for
  Ubuntu, Mint, Debian, AlmaLinux, Rocky, Fedora `os-release` fixtures.
- [ ] `platform_binaries(distro, platform)`: whether the ROS repository
  has `ros-<d>-ros-base` for this host (apt candidate / dnf available).
- [ ] Platform-aware hints in `DistroNotFound` and `distro install`
  errors: on Debian and hosts without binaries suggest `base = "source"`,
  not `rosup distro install`.

### 10.2 RHEL and Fedora

**Files:** `distro.rs`, `resolver/rosdep.rs`, docs

- [ ] `distro install` on RHEL-like hosts: enable EPEL and CRB (RHEL
  only), install the `ros2-release` `.el` / `.fc` RPM of the latest
  `ros-apt-source` release, `dnf makecache`, `dnf install
  ros-<d>-ros-base`. One confirmation lists every step; `--yes` skips it.
- [ ] `install_direct` installs `dnf` packages directly (`sudo dnf install
  -y`), batched like apt.
- [ ] RHEL aarch64 (no ROS RPMs) behaves like Debian: no-base mode.
- [ ] Test on AlmaLinux 9 x86_64: `distro install jazzy`, `new`, `build`,
  `run`, and a medium workspace with system dependencies (rosdep → dnf).
- [ ] Docs: installation guide per platform, `distros.md`, CLI reference.

### 10.3 No-base mode (ROS from source)

**Files:** `resolver/mod.rs`, `config.rs`, `ros_env.rs`, `cache.rs`

- [ ] `[resolve] base = "installed" | "source"`; `source` is chosen
  automatically, with a notice, when no base distro is found and
  `platform_binaries` is false.
- [ ] Plan the transitive closure of rosdistro release dependencies of
  every ROS dependency as release sources; non-ROS keys to rosdep.
- [ ] Add the default RMW (`rmw_fastrtps_cpp`) to the closure.
- [ ] `ros_env`: an absent base is an empty base in this mode.
- [ ] Test on Debian 12: `rosup new demo --dep rclcpp --dep std_msgs`,
  `build`, `run demo talker`; record package count and cold/warm times.
  Then a second project reusing the cache.
- [ ] Fake-shim integration test: a rosdistro fixture with a three-level
  dependency chain builds all three from source with no base.

### 10.4 Later

- [ ] `rosup package` produces `.rpm` (`bloom-generate rosrpm`,
  `rpmbuild`).
- [ ] CI jobs in Debian and AlmaLinux containers.

## Findings (2026-12-23)

- Debian 12 arm64: `ros2-apt-source` (bookworm) works and gives
  `ros-dev-tools`; no ROS packages exist. rosup today: `distro install`
  errors correctly; `resolve`/`build` stop at "ROS 2 jazzy not found" with
  a hint suggesting `rosup distro install` (wrong on Debian). With an
  empty `distro-prefix` and `source-preference = "source"`, rosup fetched
  only the five direct dependencies, and the build failed at
  `find_package(ament_cmake_core)`: the closure is missing (10.3).
- AlmaLinux 9 arm64: the ROS RPM repository for aarch64 is empty.
- AlmaLinux 9 x86_64 (qemu, `QEMU_CPU=max` needed for x86-64-v2):
  `ros2-release` RPM installs and the repository works once dnf may
  import the key; `dnf install ros-jazzy-ros-base` took 14 min under
  emulation. distrobox cannot run emulated images (its `passwd` step
  fails), so the test used plain podman.
- rosup 0.3.2 on that RHEL host, unchanged, already works on top of the
  dnf-installed distro: `distro list` shows jazzy installed, `distro
  install` reports it installed; `rosup new demo --dep rclcpp --dep
  std_msgs --dep pcl_conversions`, `resolve` planned `sudo dnf install
  ros-jazzy-pcl-conversions` (rosdep answered `dnf`; the install went
  through the `rosdep install` fallback), `build` succeeded and `run`
  started the node. So 10.2 is about `distro install` and direct dnf
  installs, not about resolution.
