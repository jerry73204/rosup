# Reproducible locks and shared builds

Phase 11. Extends `rosup.lock` (`lockfile.md`) in two ways taken from the
related-work survey (pixi.lock, the ROS snapshot repository), and records
whether the artifact cache (`dependency-cache.md`) can be shared between
machines and platforms.

## 1. One lock for several platforms

### Problem

The lock records each dependency once. How a dependency is satisfied can
legitimately differ by platform:

- `pcl_conversions` is a binary on Ubuntu, but on Debian (no ROS binaries,
  base built with `rosup distro install --source --variant ros_base`) it
  is a rosdistro release source;
- a rosdep key with no rule on one platform makes the dependency a source
  build or an error there;
- on RHEL the system packages behind a key have other names.

A team with Ubuntu and Debian developers today rewrites the lock on every
build (churn), and `--locked` fails on whichever platform did not write
it.

### Design (lock format version 2)

Like `pixi.lock`, one file holds a section per platform. Entries that are
the same on every recorded platform stay in the shared list; a platform
section holds only what differs there.

```toml
version = 2
ros-distro = "jazzy"
sync = "jazzy/2026-12-11"            # see 2.

[[package]]
name = "my_nav"
version = "0.1.0"

[[dependency]]                       # the same on every platform below
name = "nav2_core"
source = "release"
url = "https://github.com/ros2-gbp/navigation2-release.git"
ref = "release/jazzy/nav2_core/1.3.5-1"
commit = "4c90c4fd3c6c6cbec65172b600959e0ac34faa88"
version = "1.3.5"

[[platform]]
id = "ubuntu-noble-amd64"
[[platform.dependency]]
name = "pcl_conversions"
source = "system"
version = "2.6.1"
[platform.binaries]                  # see 2.
ros-jazzy-pcl-conversions = "2.6.1-1noble.20261203.071644"

[[platform]]
id = "debian-bookworm-arm64"
[[platform.dependency]]
name = "pcl_conversions"
source = "release"
url = "https://github.com/ros2-gbp/perception_pcl-release.git"
ref = "release/jazzy/pcl_conversions/2.6.1-1"
commit = "9d1c…"
version = "2.6.1"
```

- **Platform id:** `<os>-<codename or major version>-<arch>` from
  `distro::Platform` (`ubuntu-noble-amd64`, `debian-bookworm-arm64`,
  `almalinux-9-amd64`).
- **Reading:** the view of platform P is the shared list with P's entries
  replacing those of the same name.
- **Writing:** rosup resolves only for the platform it runs on. The new
  view of P replaces P's old view; the shared list is then recomputed as
  the entries equal in every recorded platform's view, and each platform
  keeps only its differences. Platforms that did not run are kept as
  they were. A dependency added to a package.xml is resolved on the
  current platform only; other platforms' views are marked stale (their
  section lacks it), which `--locked` on those platforms reports.
- **Drift and `--locked`:** compared against the view of the current
  platform. A platform with no section fails `--locked` with "rosup.lock
  has no entry for <id>; run `rosup resolve` on that platform", but
  without `--locked` its first build adds the section (applying the
  shared source pins).
- **Version 1 locks** read as version 2 with every entry shared and no
  platform sections; the next write produces version 2.

## 2. Snapshot-aware locking

### Facts (ROS documentation, "Installing from the snapshot repository")

- `snapshots.ros.org/<distro>/<date>/ubuntu` keeps the ROS apt repository
  as it was just after each sync, for Ubuntu LTS targets only; `final`
  after end of life. Snapshots get no fixes.
- Signed with their own key (fingerprint
  `4B63 CF8F DE49 746E 98FA 01DD AD19 BAB3 CBF1 25EA`), not the one
  `ros2-apt-source` installs.
- Every sync is tagged in `ros/rosdistro` as `<distro>/<date>`, the same
  name as its snapshot; rosdistro and rosdep can be pinned to that tag.

### Design

- **Record:** a new lock, or `resolve --update` of everything, records
  `sync`, the newest `<distro>/<date>` tag of `ros/rosdistro` (one `git
  ls-remote --tags`, no API limits); otherwise the recorded one is kept,
  so routine builds make no extra network call. On platforms with ROS binaries, the
  platform section records `binaries`: the exact package version of every
  ROS binary dependency (`dpkg-query` / `rpm -q` after install, else the
  candidate).
- **Replay (`--locked`):**
  - not done: pinning the rosdistro index to the sync tag. The tagged
    `index-v4.yaml` still points `distribution_cache` at the live cache
    (`repo.ros2.org/rosdistro_cache/<d>-cache.yaml.gz`), so it would not
    pin package data, and the lock already pins every source dependency
    exactly. `sync` is used to find the snapshot;
  - a ROS binary whose installed or candidate version differs from the
    locked one is installed as `<pkg>=<version>` (with
    `--allow-downgrades` under `--yes`) from the snapshot of the locked
    date, or the first later snapshot whose `Packages` index has every
    wanted version: a sync is tagged in rosdistro before its snapshot is
    published (on 2026-12-23 the newest Jazzy tag was 2026-12-22, the
    newest snapshot 2026-11-16). rosup adds that snapshot as a *second* apt source
    (`/etc/apt/sources.list.d/ros2-snapshot-<distro>.sources` plus the
    snapshot key), asking first like any repository change. It does not
    remove `ros2-apt-source` or pin priorities: an explicit `=version`
    install takes the version from whichever source has it, so other
    projects keep following the main repository.
  - where no snapshot exists (not Ubuntu LTS, or the platform has no
    binaries) the existing fallback stays: drifted ROS binaries and the
    ROS packages between them are built from their release tags
    (`Resolver::pin_locked_binaries`).
- **Update:** `rosup resolve --update` moves `sync` to the newest tag and
  refreshes `binaries`.
- **Security:** a snapshot gets no fixes. The lock pins what was tested;
  `rosup resolve --update` is how fixes come in, and `rosup audit`
  (advisories in the registry overlay) flags locked versions with known
  advisories. The docs say this plainly, answering the objection in the
  ROS community that pinning blocks security updates.

Non-ROS system packages (Ubuntu's own `libeigen3-dev`, ...) are recorded by
key only, as today. Ubuntu's own snapshot service could pin them later;
out of scope.

## 3. Sharing the artifact cache between machines (study)

### Question

Can artifact-cache prefixes (source dependencies built once per build
hash) and source-built distros be shared between machines, through an HTTP,
S3 or OCI cache like Nix's Cachix or Bazel's remote cache?

### Findings (2026-12-23)

1. **Not between OS releases.** A Jazzy `ros_base` built on Debian 12
   links `libpython3.11`, `libspdlog.so.1.10`, `libtinyxml2.so.9`,
   `libyaml-cpp.so.0.8`, `liborocos-kdl.so.1.5`, and its `rclpy` extension
   is `cpython-311`. Ubuntu 24.04 has Python 3.12, spdlog 1.12, tinyxml2
   10. A prefix is only valid on the platform (OS release + architecture)
   and compiler it was built with. nix-ros-overlay avoids this only
   because Nix pins every library itself.
2. **The build hash is machine-specific today.** It hashes the source
   checkout's *absolute path* (which contains the user's cache directory),
   so two users on identical machines never share a hash. Its target is
   only `<arch>-<os>` (`aarch64-linux`): no OS release, compiler, or system
   library versions. System libraries contribute nothing unless they are
   ament packages.
3. **Prefixes embed their location, but only in a few places.** In a
   20,221-file source-built prefix, 406 text files contain the absolute
   prefix path: 402 colcon `.sh` setup scripts, 2 pkg-config `.pc`, 2 CMake
   files. 1,002 shared libraries contain it only in `__FILE__` strings of
   log macros (not used for loading); none has an RPATH to it. So
   relocation is practical: rewrite the text files on download (conda's
   approach) and build with `-ffile-prefix-map` to drop the strings.

### What sharing needs

- A **portable key**: platform id (`debian-bookworm-arm64`), compiler and
  version, source URL + commit instead of the local path, the versions of
  the system packages behind the package's rosdep keys, the dependencies'
  portable keys, and the profile settings.
- **Relocation** on download (text rewrite of the prefix path) and
  `-ffile-prefix-map` at build time.
- A **transport**: content-addressed tarballs (`<key>.tar.zst` plus a
  signed manifest) on plain HTTP/S3, or an OCI registry; `rosup cache
  push/pull`, and a `[cache] remote = "..."` setting for CI.

### Verdict

Feasible **per platform**, not across platforms: a team or CI on the same
OS release and architecture could share builds, and a published cache of
`--source` distros for the common non-Ubuntu platforms (Debian 12/13,
Fedora, RHEL arm64) would remove the 10–15 minute first build there. It
needs the portable key and relocation first; until then the cache stays
local.

**Deferred (2026-12-23)** until a complete design addresses the
supply-chain risk: who may publish entries, signing and how trusted keys
are distributed and rotated, verifying entries against their sources
(reproducible rebuilds), revoking a bad entry, and mirroring.
