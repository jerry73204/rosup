# Toolchain: ROS distros

rosup's rustup half: finding, installing and selecting the ROS 2 distro a
project builds against. Implemented in `crates/rosup-core/src/distro.rs`
and `crates/rosup-cli/src/toolchain.rs` (Phase 6.2).

## Concepts

| rustup | rosup |
|---|---|
| toolchain (`stable`, `1.80`) | ROS distro (`humble`, `jazzy`) |
| `rust-toolchain.toml` | `[resolve] ros-distro` in `rosup.toml` |
| `rustup toolchain list` | `rosup distro list` |
| `rustup toolchain install` | `rosup distro install` |
| `rustup default` | `rosup distro default` |
| `rustup toolchain uninstall` | `rosup distro remove` |
| `$RUSTUP_HOME` | `$ROSUP_DATA_DIR` (`~/.local/share/rosup`) |

A project always names its distro in `rosup.toml`, so a checkout builds the
same way on every machine. The default distro only fills that field when a
project is created.

## Which distro a command uses

- `rosup init` / `rosup new`: `--ros-distro` → `ROS_DISTRO` → the default
  distro → interactive prompt. The result is written to `rosup.toml`.
- Every other command: `ros-distro` in `rosup.toml` (then `ROS_DISTRO` for
  the commands that also run outside a project, like `search`).

## Where a distro is found

The base prefix of the environment (`build-environment.md`) is the first
that exists of:

1. `[resolve] distro-prefix` in `rosup.toml` (only this one when set);
2. `$ROSUP_DISTRO_ROOT/<distro>`, default `/opt/ros/<distro>` — where the
   apt packages install;
3. `<data>/distros/<distro>` — where `rosup distro install --archive`
   unpacks.

The "not found" error lists every location tried and suggests
`rosup distro install`.

## The distro list

`rosup distro list` reads the rosdistro `index.yaml` (the public index-v4,
or the custom index of `[resolve] index` / `ROSDISTRO_INDEX_URL`) and
prints every ROS 2 distro with its `distribution_status` (`active`,
`end-of-life`, `rolling`, `prerelease`), its install state, and a `*` on
the default. The index is cached beside the distribution caches
(`<cache>/index/index.yaml`) for 24 hours; the resolver refreshes it
whenever it refreshes a distribution cache, so no extra network call is
needed for the end-of-life check.

**End-of-life warning:** commands that build the ROS environment (build,
test, run, launch, env, shell, resolve) print a warning when the project's
distro is `end-of-life` in the cached index. Without a cached index there is
no warning (no network call is made for it).

## Install methods

### apt (default)

`rosup distro install <d>` first looks for the distro (`find_install`):
`[resolve] distro-prefix` of the current project when it builds on `<d>`,
`/opt/ros/<d>`, the archive install, and the distro sourced in the shell
(`ROS_DISTRO == <d>` and an `AMENT_PREFIX_PATH` entry holding
`share/ros_environment`). Found anywhere, it does nothing; `rosup distro
list` shows the same locations.

The command is idempotent: each step checks the host first and is skipped
when done, so a second run prints one status line and needs no sudo.

| Step | Skipped when |
|---|---|
| `ros-<d>-ros-base` | the distro is found (above) |
| `ros-dev-tools` | it is installed, or `colcon` and `rosdep` are both on `PATH` |
| ROS apt repository | neither package above needs it |
| `sudo rosdep init` | the system source lists (`/etc/ros/rosdep/sources.list.d`) have files |
| `rosdep update` (as the user) | `$ROS_HOME/rosdep/sources.cache` (default `~/.ros`) exists |

Packages are installed in one `sudo apt-get install`, which like binary
dependency installs needs a TTY to prompt on, or `--yes`. `--no-tools`
skips the tools and rosdep steps; they run on Ubuntu hosts only. Before that,
`plan_apt` checks `apt-cache policy ros-<d>-ros-base`. Without a candidate:

| Host state | Action |
|---|---|
| Not Ubuntu or a derivative (`ID`/`ID_LIKE`) | error pointing at `distro-prefix` |
| `ros2-apt-source` installed | `sudo apt-get update`, look again |
| Another source file names `packages.ros.org/ros2` | error: the pre-2025 setup with the expired key; print the `sudo rm <file>` step |
| No ROS source | install `ros2-apt-source`, `sudo apt-get update`, look again |

Still no candidate after that: the distro is not built for this Ubuntu
release or architecture (REP 2000); the error suggests `--archive`.

**Why `ros2-apt-source`:** the ROS signing key expired on 2025-06-01 and
broke every hand-written setup. Since then the ROS project ships the
repository as a package (`ros-infrastructure/ros-apt-source`) that owns the
key and the source file and is updated by apt, so a future key rotation
reaches users through `apt upgrade`. rosup never embeds a key or a
repository URL in its own code; it only downloads that package:
`releases/latest` of the GitHub repository is resolved through its redirect
(no API call, so no API rate limit), then
`<version>/ros2-apt-source_<version>.<UBUNTU_CODENAME>_all.deb` is
installed with `sudo dpkg -i`. A missing package for the codename fails
before anything is changed. Adding the repository asks for confirmation
unless `--yes` is given. rosup never deletes a user's source file.

Tests point `ROSUP_APT_DIR` (`/etc/apt`), `ROSUP_ROS_APT_SOURCE_URL` and
`ROSUP_ROS_APT_SOURCE_VERSION` at fixtures.

### Binary archive (`--archive`, no root)

The `ros2/ros2` GitHub releases carry archives under tags
`release-<d>-<YYYYMMDD>`, named in one of two styles:

- `ros2-<d>-<YYYYMMDD>-linux-<codename>-<arch>.tar.bz2` with Debian
  architecture names (`amd64`, `arm64`), up to Kilted;
- `ros2-<d>-<YYYY-MM-DD>-ubuntu<version>-<arch>.tar.bz2` with kernel
  architecture names (`x86_64`, `aarch64`), from Lyrical on.

rosup reads the platform and architecture from the last two `-` fields of
the name, maps `ubuntu2604` to `resolute` (and so on) and `x86_64` /
`aarch64` to `amd64` / `arm64`, and picks the newest final release matching
the host (`UBUNTU_CODENAME`, else `VERSION_CODENAME`, and the Debian
architecture name). Prereleases and beta tags (`release-<d>-beta-…`) are
skipped: their tags would sort after the dated ones. Only `.tar.bz2` assets
count. It downloads the archive and unpacks its single top directory to
`<data>/distros/<d>/`. When no archive matches, the error lists the
platforms that do have one.

The release list comes from the GitHub API with a `User-Agent` (GitHub
refuses requests without one). Unauthenticated requests are limited to 60
an hour; `GITHUB_TOKEN` or `GH_TOKEN` is sent when set, and a used-up limit
gets its own error.

The archive has no system dependencies installed; rosup prints the
`rosdep install --from-paths <prefix>/share --ignore-src` command that
installs them.

### Matrix

| Host | apt | archive |
|---|---|---|
| Ubuntu, supported release of the distro (REP 2000) | yes | yes (amd64; arm64 for some releases) |
| Ubuntu, other release | no | only if an archive exists for that codename |
| Ubuntu derivative (Mint, Pop!_OS, ...) | yes, for its `UBUNTU_CODENAME` | same |
| Debian, Fedora, RHEL | no | no (archives are built for Ubuntu) |
| macOS, Windows | no | no |

Only Ubuntu is supported for now; the other rows are future work.
Hosts without either method set `[resolve] distro-prefix` to a distro built
from source or installed another way (for example RoboStack/conda; whether
rosup should install those itself is an open question in Phase 6).

## Default and removal

`rosup distro default <d>` writes `default-distro` to
`<data>/settings.toml`; with no argument it prints the current default. The
first successful `rosup distro install` sets the default when none is set.

`rosup distro remove <d>` deletes `<data>/distros/<d>` (and clears the
default if it pointed there). Distros under `/opt/ros` belong to apt;
rosup refuses to remove them and prints the `apt remove` command instead.

## Data directory

```
$ROSUP_DATA_DIR (default $XDG_DATA_HOME/rosup or ~/.local/share/rosup)
├── settings.toml          # default-distro = "humble"
└── distros/
    └── jazzy/             # unpacked binary archive (setup.bash, share/, ...)
```

Unlike the cache (`~/.cache/rosup`), nothing here can be recreated
without a download and the user's intent, so `rosup cache clean` never
touches it.

## Environment variables

| Variable | Use |
|---|---|
| `ROSUP_DATA_DIR` | data directory |
| `ROSUP_DISTRO_ROOT` | system distro root (default `/opt/ros`) |
| `ROSUP_ARCHIVE_RELEASES_URL` | release list location (tests) |
| `ROSUP_HOST_PLATFORM` | `<os>:<codename>:<arch>` override (tests) |
| `ROSUP_APT_DIR` | apt configuration scanned for ROS sources (tests) |
| `ROSUP_ROS_APT_SOURCE_URL` | where `ros2-apt-source` packages come from (tests) |
| `ROSUP_ROS_APT_SOURCE_VERSION` | `ros2-apt-source` version instead of the latest (tests) |
