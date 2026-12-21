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

`rosup distro install <d>` runs `sudo apt-get install ros-<d>-ros-base`
— like binary dependency installs it needs a TTY to prompt on, or `--yes`.
Before that it checks `apt-cache policy ros-<d>-ros-base`: without a
candidate (the ROS apt repository is not configured, or the host OS is not
a supported platform of the distro) it stops with a hint pointing at the
ROS install guide and at `--archive`.

Setting up the ROS apt repository itself (keyring, sources list) is left to
the user: it is a one-time, root-owned system change that the official
instructions (and the `ros2-apt-source` package) already cover.

### Binary archive (`--archive`, no root)

The `ros2/ros2` GitHub releases carry archives named
`ros2-<d>-<date>-linux-<codename>-<arch>.tar.bz2` under tags
`release-<d>-<date>`. rosup picks the newest one matching the host
(`/etc/os-release` `VERSION_CODENAME`, Debian architecture name), downloads
it, and unpacks its `ros2-linux/` directory to `<data>/distros/<d>/`. When
no archive matches, the error lists the platforms that do have one.

The archive has no system dependencies installed; rosup prints the
`rosdep install --from-paths <prefix>/share --ignore-src` command that
installs them.

### Matrix

| Host | apt | archive |
|---|---|---|
| Ubuntu, supported release of the distro (REP 2000) | yes | yes (amd64; arm64 for some releases) |
| Ubuntu, other release | no | only if an archive exists for that codename |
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
