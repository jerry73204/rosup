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

- [x] `Platform` gains `family` (Debian-like, RHEL-like, other) and
  `version` (`VERSION_ID` major) from `/etc/os-release`; tests for
  Ubuntu, Mint, Debian, Raspbian, AlmaLinux, Rocky, Fedora, Arch.
- [x] Binaries available: decided by the package manager once the
  repository is set up (apt candidate, `dnf repoquery --available`).
- [x] Platform-aware hints in `DistroNotFound` and `distro install`
  errors: hosts without binaries and unbuilt platforms are pointed at
  `rosup distro install <d> --source`.

### 10.2 RHEL and Fedora

**Files:** `distro.rs`, `resolver/rosdep.rs`, docs

- [x] `distro install` on RHEL-like hosts and Fedora: EPEL and CRB (not
  on Fedora), the `ros2-release` `.el` / `.fc` RPM of the latest
  `ros-apt-source` release, `dnf makecache -y` (imports the key), one
  `dnf install ros-<d>-ros-base ros-dev-tools`, rosdep init / update;
  every step skipped when done; one confirmation lists the repository
  commands; `--yes` skips it.
- [x] `install_direct` installs `dnf` packages directly (`sudo dnf install
  [-y]`), batched like apt.
- [x] RHEL on arm64 (no ROS RPMs) is pointed at `--source` before any
  change.
- [x] Test on a fresh AlmaLinux 9 x86_64 (emulated): `distro install jazzy
  --yes` from nothing in 16 min 25 s, rerun 0.14 s with nothing to do.
  `new`, `resolve` (rosdep → dnf), `build`, `run` checked earlier on the
  same platform.
- [x] Docs: installation guide, `distros.md`, CLI reference, README.

### 10.3 `rosup distro install --source`

**Files:** `distro_source.rs`, `distro.rs`, `rosup-cli/src/toolchain.rs`

Build a distro from source on any Linux into the managed prefix, so it
works like `/opt/ros/<d>` for rosup and for plain `ros2` / `colcon`.

- [x] Ref: newest final `ros2/ros2` release tag, else the distro branch;
  `ros2.repos` of that ref plus `ros2/variants` (missing from
  `ros2.repos`).
- [x] Parallel shallow clones into `<data>/distros/.src/<d>/src`; a
  checkout record keeps unchanged repositories on reruns.
- [x] Packages up to `--variant` (`ros_core`, `ros_base` default,
  `desktop`); system keys installed through `rosdep resolve` +
  `install_direct`; keys without a rule listed as a warning.
- [x] `colcon build --merge-install --packages-up-to <variant>` into the
  prefix; a building marker keeps a failed build from counting as
  installed; `.rosup-source.toml` records ref and variant; a rerun with
  the same ones does nothing, another variant rebuilds without cloning.
- [x] Tools: git, C++ compiler, cmake, python3, colcon, rosdep; on
  Debian-like hosts missing ones come from `ros-dev-tools` (with the ROS
  apt repository, which has it for Debian); rosdep init / update.
- [x] Hints on non-Ubuntu hosts and unbuilt platforms point at
  `--source`.
- [x] Test on Debian 12 arm64 (16 colcon workers): `distro install jazzy
  --source` built 230 packages (209 with `package.xml`, the rest plain
  CMake) up to `ros_base` in 12 min 48 s, no failures; rerun 1.1 s; plain
  `ros2` works from its `setup.bash`; a `rclcpp` project builds on top in
  8.6 s and runs. Found and fixed on the way: `ros2.repos` has no
  `ros2/variants`; rosdep maps `urdfdom_headers` to a ROS binary
  (skipped like the ROS guide does, and `ros-<d>-*` resolutions are never
  installed in a source build).
- [x] Test Humble on Ubuntu 24.04 arm64 (not built for noble): apt says
  so and points at `--source`; `--source` installed `ros-dev-tools`,
  cloned 105 repositories and built 221 packages up to `ros_base` in
  11 min 54 s; the rerun, with GitHub's API rate limit used up by the
  test runs, kept the build and said it could not check for a newer
  release.

### 10.4 Projects without a base (later)

**Files:** `resolver/mod.rs`, `config.rs`, `ros_env.rs`, `cache.rs`

- [ ] `[resolve] base = "source"`: plan the transitive closure of
  rosdistro release dependencies as release sources into the artifact
  cache, for one project without installing a distro. Only worth it if
  10.3 proves too coarse.

### 10.5 Shared builds (later)

- [ ] `rosup cache export/import` or an HTTP cache of artifact-cache
  entries and source-built prefixes, so a team builds once per platform.

### 10.6 Later

- [ ] `rosup package` produces `.rpm` (`bloom-generate rosrpm`,
  `rpmbuild`).
- [ ] CI jobs in Debian and AlmaLinux containers.
- [ ] conda/RoboStack (pixi) as a base and installer, for macOS and
  Windows.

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
