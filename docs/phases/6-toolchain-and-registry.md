# Phase 6 — Toolchain and Registry

The rustup half of rosup (installing and selecting ROS distros) and the
registry half (private indexes, publishing, private binaries). Everything
builds on existing ROS 2 formats and services — rosdistro, bloom, rosdep,
apt — rather than a new server or index format.

Formerly phase 16. Depends on Phase 2.6 (index location), Phase 4.3 (build
environment), and Phase 2.9 (lockfile).

---

## 6.1 Design docs

- [ ] `docs/design/toolchain.md`: distro discovery order, install methods,
  OS/arch matrix, interaction with `ros-distro` in `rosup.toml` (the
  `rust-toolchain.toml` analogue), uninstall.
- [ ] `docs/design/registry.md`: rosdistro index as the registry, private
  registry = rosdistro fork + `ROSDISTRO_INDEX_URL`, publish via bloom,
  private rosdep keys, private apt repo, namespace policy for names that
  shadow public rosdistro packages.
- [ ] Update `docs/design/architecture.md`: replace "ROS does not have a
  central source registry" with the rosdistro-as-registry model.

## 6.2 `rosup distro`

**Files:** new `crates/rosup-core/src/distro.rs`, `crates/rosup-cli/src/main.rs`

- [ ] `rosup distro list` — distros from `index.yaml` with
  `distribution_status` (active / end-of-life / rolling) and install state.
- [ ] `rosup distro install <d>` via apt (`ros-<d>-ros-base`) when the host OS
  matches; prompt for sudo like binary dep installs.
- [ ] `rosup distro install <d> --archive` — official binary archive from the
  `ros2/ros2` GitHub release, unpacked to
  `~/.local/share/rosup/distros/<d>/` (no root). Error clearly for distro/OS
  pairs without an archive.
- [ ] Base distro discovery (Phase 4.3) checks the rosup-managed location.
- [ ] `rosup distro default <d>` — used by `rosup init` / `rosup new` when no
  `--ros-distro` and no `ROS_DISTRO`.
- [ ] `rosup distro remove <d>` for rosup-managed installs only.
- [ ] Warn when `ros-distro` in `rosup.toml` is end-of-life.

## 6.3 Private rosdep keys

- [ ] `[resolve] rosdep-sources = ["<url or path>.yaml"]` — extra rosdep
  YAML files, applied without editing `/etc/ros/rosdep/sources.list.d`
  (passed through `ROSDEP_SOURCE_PATH` to a rosup-managed sources dir).
- [ ] Rules are cached per URL under the cache root and refreshed with the
  rosdistro cache.

## 6.4 `rosup publish`

- [ ] Preflight: `package.xml` valid, version bumped vs the index, changelog
  present (`catkin_generate_changelog` format), clean git tree, tag exists.
- [ ] Delegate to `bloom-release --rosdistro <d> --track <d> <repo>` against
  the configured index (public or private); require bloom to be installed
  and print the install hint otherwise.
- [ ] `--dry-run` runs preflight only.

## 6.5 Private binary packages

For organisations that publish to a private rosdistro but do not run
ros_buildfarm.

- [ ] `rosup package` — build a `.deb` for a member with
  `bloom-generate rosdebian` + `dpkg-buildpackage`, output to
  `target/deb/` (or `<project>/debian-out/`).
- [ ] Document pushing to a plain apt repository (aptly / reprepro) and
  adding the matching rosdep key, so other rosup users resolve it as a
  binary dep (ladder step 4).
- [ ] No hosted service is part of rosup.

## 6.6 Open questions

- **Non-Ubuntu hosts:** apt-only installs leave Fedora / macOS / Windows with
  archive installs only. RoboStack (conda) is the other widely used binary
  source; decide whether `rosup distro install --conda` is in scope.
- **pip deps:** decided in Phase 2.10 (`--user` install, PEP 668 hint); a
  per-distro venv may return with the environment work in Phase 4.3.

---

Run `just ci` before marking any item complete.
