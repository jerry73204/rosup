# Phase 6 — Toolchain and Registry — DONE

The rustup half of rosup (installing and selecting ROS distros) and the
registry half (private indexes, publishing, private binaries). Everything
builds on existing ROS 2 formats and services — rosdistro, bloom, rosdep,
apt — rather than a new server or index format.

Formerly phase 16. Design: `docs/design/toolchain.md`,
`docs/design/registry.md`.

---

## 6.1 Design docs — DONE

- [x] `docs/design/toolchain.md`: distro discovery order, install methods,
  OS/arch matrix, `ros-distro` as the `rust-toolchain.toml` analogue,
  default distro, removal, data directory.
- [x] `docs/design/registry.md`: rosdistro index as the registry, private
  registry = rosdistro fork + `ROSDISTRO_INDEX_URL`, publish via bloom,
  private rosdep keys, private apt repo, namespace policy.
- [x] `docs/design/architecture.md`: rosdistro-as-registry model; cache
  layout brought up to date.

## 6.2 `rosup distro` — DONE

**Files:** `crates/rosup-core/src/distro.rs`, `crates/rosup-cli/src/toolchain.rs`

- [x] `rosup distro list` — distros from `index.yaml` with
  `distribution_status` and install state; the index is cached for 24 h
  and refreshed with the distribution cache.
- [x] `rosup distro install <d>` via apt (`ros-<d>-ros-base`) after an
  `apt-cache policy` check; TTY prompt or `--yes`.
- [x] `rosup distro install <d> --archive` — newest matching archive of
  the `ros2/ros2` releases, unpacked to `<data>/distros/<d>/`; the error
  lists the platforms that have archives.
- [x] Base distro discovery checks the rosup-managed location after
  `/opt/ros/<d>`.
- [x] `rosup distro default [<d>]`, used by `rosup init` / `rosup new`
  after `--ros-distro` and `ROS_DISTRO`; the first install sets it.
- [x] `rosup distro remove <d>` for rosup-managed installs only.
- [x] End-of-life warning from the cached index in every command that
  builds the environment.

## 6.3 Private rosdep keys — DONE

**File:** `crates/rosup-core/src/resolver/rosdep_sources.rs`

- [x] `[resolve] rosdep-sources` — URLs or project-relative paths; rosdep
  runs with `ROSDEP_SOURCE_PATH` and `ROS_HOME` pointing at a rosup-managed
  sources directory (`<cache>/rosdep/<hash>/`), private lists first, system
  lists copied after.
- [x] Rule files cached per URL; `rosdep update` re-run when the set
  changes, after 24 h, or on `--refresh`. Checked with real rosdep: a
  private key resolves to its apt package.

## 6.4 `rosup publish` — DONE

**File:** `crates/rosup-core/src/release.rs`

- [x] Preflight: `package.xml`, one version per repository, version newer
  than the index, `CHANGELOG.rst` section, clean git tree, tag.
- [x] `bloom-release --rosdistro <d> --track <d> [--new-track] <repo>` with
  the configured index in `ROSDISTRO_INDEX_URL`; install hint when bloom
  is missing. `--repo` for first releases.
- [x] `--dry-run` runs preflight only and prints the bloom command.

## 6.5 Private binary packages — DONE

- [x] `rosup package` — `.deb` per member (dependency order) with
  `bloom-generate rosdebian` + `dpkg-buildpackage` on a copy of the
  package, output to `target/deb/`. Checked with real bloom on Humble.
- [x] Pushing to a plain apt repository (aptly / reprepro) and the matching
  rosdep key documented in `registry.md`.
- [x] No hosted service is part of rosup.

## 6.6 Open questions

- **Non-Ubuntu hosts:** decided 2026-12-11 — only Ubuntu is supported for
  now; other Linux distributions, macOS and Windows (RoboStack/conda among
  the options) are future work. Such hosts can set `[resolve] distro-prefix`.
- **Registry server:** features ranked against existing ROS services in
  `docs/design/registry-server-study.md`; direction (existing services only,
  a metadata overlay, or a self-service registry) to be chosen.
- **pip deps:** decided in Phase 2.10 (`--user` install, PEP 668 hint).
- **`rosup cache gc` and source checkouts:** gc removes cached builds only;
  whether it should also prune `src/` checkouts no project links to is
  undecided.
- **Packaging members that depend on each other:** today each needs the
  other's `.deb` installed first. Building them in one pass (installing
  each deb into a scratch prefix) would need root or a chroot.

---

Run `just ci` before marking any item complete.
