# Build Environment — automatic sourcing of the distro and external deps

Design for constructing the environment of every build, test, run, and launch
from `rosup.toml`, so the user never has to `source` a setup script by hand.

Related: `docs/dev/design/dependency-cache.md`, `docs/dev/design/native-builder.md`.

> **Status:** Implemented (Phase 4.3–4.5) in
> `crates/rosup-core/src/ros_env.rs`, except layer 3 per-dep cache prefixes
> (Phase 3.7; today the dep layer is `<project>/.rosup/install`) and
> `install/<profile>` (Phase 3.6). See "As implemented" at the end.

---

## Goals

1. `ros-distro = "humble"` is enough: rosup activates `/opt/ros/humble`
   without the user sourcing it.
2. External deps built into the cache are layered automatically, in
   dependency order.
3. One environment model shared by `build`, `test`, `run`, `launch`, and a new
   `env`/`shell` pair for tools outside rosup.

This replaces architecture principle 5 ("rosup does not attempt to source the
base environment").

---

## Layers

The environment is built bottom-up. Each layer is an ament prefix applied with
the DSV parser in `crates/rosup-core/src/build/dsv.rs`, not by spawning
`bash` — except for configured overlays, see below.

`dsv::build_package_env` today takes a list of `(package, install prefix)`
pairs (isolated installs). A merged prefix such as `/opt/ros/<d>` holds
hundreds of packages, so this design needs one new function: enumerate the
packages of a prefix (`share/colcon-core/packages/` or the ament index),
order them by their runtime deps, and apply each package's DSV files — the
same steps `_local_setup_util_sh.py` performs at `source` time.

```
0. Process environment, with ROS variables scrubbed (see "Clean base")
1. Base distro            /opt/ros/<distro>
2. [resolve] overlays     in listed order (underlay first)
3. External dep prefixes  <cache>/install/<distro>/<pkg>/<hash>, topological order
4. Workspace install      <project>/install[/<profile>]   (run, launch, test, env)
```

Layer 4 is not applied while building the workspace; the builder adds each
member's own prefix as it goes, as today.

### Base distro discovery

For `ros-distro = <d>`, the base prefix is the first that exists:

1. `[resolve] distro-prefix = "<path>"` in `rosup.toml` (explicit)
2. `/opt/ros/<d>`
3. A rosup-managed install `~/.local/share/rosup/distros/<d>/` (future
   `rosup distro install`, see below)

Missing base → error: `ROS 2 <d> not found at /opt/ros/<d>`, with the apt
command to install `ros-<d>-ros-base` as a hint.

If the user has already sourced a different distro (`ROS_DISTRO` set and not
equal to `<d>`), rosup errors instead of mixing distros. Same distro → the
already-sourced prefixes are kept below layer 1 so user-sourced overlays still
work.

### Clean base

Before layering, rosup removes from the inherited environment any
`AMENT_PREFIX_PATH`, `CMAKE_PREFIX_PATH`, `COLCON_PREFIX_PATH`, `PYTHONPATH`,
`LD_LIBRARY_PATH`, and `PATH` entries that point into a *different* ROS
install or into another project's `install/`. This avoids the common
"forgot I sourced another workspace" failure. `--inherit-env` disables the
scrub.

### Overlays

Configured `overlays` keep today's behaviour (`bash -c 'source
<prefix>/setup.bash && env'`) because third-party overlays may ship custom
shell hooks that the DSV builder does not model. Sourcing a large overlay
costs seconds (Python helper plus hundreds of hook scripts), so the result
is cached per (overlay path, mtime of its `setup.bash`) under the cache root
and paid once.

The base distro does not need this: `/opt/ros/<d>` is a pure ament/colcon
prefix and the DSV builder handles it in milliseconds.

### External dep prefixes

Every source dep built into the cache (see `dependency-cache.md`) is an
isolated install prefix. The environment includes only the prefixes the
project needs — the transitive closure of the workspace's external source
deps — in topological order. Prefixes for other projects in the same cache
are invisible.

---

## Commands

| Command | Layers |
|---|---|
| `rosup build` | 0–3 for the dep build and the workspace build |
| `rosup test` | 0–4 |
| `rosup run <pkg> <exe>` | 0–4, then `ros2 run` |
| `rosup launch <pkg> <file>` | 0–4, then `ros2 launch` |
| `rosup env [--shell bash\|zsh\|fish]` | 0–4, printed as `export` lines for `eval` |
| `rosup shell` | 0–4, spawns `$SHELL` with the environment applied |

`rosup env` exists for IDEs, `ros2 topic`, and other tools not run through
rosup:

```bash
eval "$(rosup env)"
```

`--profile` selects which `install/<profile>` is layer 4 (see
`build-profiles.md`).

---

## Distro management (future, `rosup distro`)

Not part of phase 14, recorded here so the environment model has a place for
it.

- `rosup distro list` — distros from the rosdistro `index.yaml`, with
  `distribution_status` (active / end-of-life / rolling) and which are
  installed.
- `rosup distro install <d>` — options, in order of preference:
  1. apt (`ros-<d>-ros-base`), when the host OS matches and sudo is available
  2. The official binary archive from the `ros2/ros2` GitHub release, unpacked
     to `~/.local/share/rosup/distros/<d>/` (no root; only some distro/OS
     pairs exist)
- `ros-distro` in `rosup.toml` plays the role of `rust-toolchain.toml`.

---

## As implemented (Phase 4.3–4.5)

- **Prefix interpretation.** `ros_env::apply_ament_prefix` ports ament's
  `_local_setup_util.py`: packages from the ament index, ordered by
  `package_run_dependencies` (alphabetical among ready packages), each
  package's `package.dsv` processed with the same rules (`source` lines
  grouped by basename, a `.dsv` sibling wins, `set` values joined to the
  prefix only if that path exists, multi-value prepends).
  `apply_colcon_prefix` ports colcon's `_local_setup_util_sh.py` for
  isolated and merged installs and adds `COLCON_PREFIX_PATH`. The ignored
  test `native_matches_bash_for_installed_distro` (`just test-ros`) checks
  that the result equals `source /opt/ros/<d>/setup.bash` exactly; it does
  for Humble. Applying Humble takes about 60 ms instead of about a second.
- **Shell-only hooks** (no `.dsv` sibling) are skipped and logged at debug
  level. In Humble these are `ros2-argcomplete.sh`,
  `rosidl-argcomplete.sh` (interactive completion) and
  `0.ros_distro_check.sh` (a warning) — none affect the environment.
- **Clean base.** The sourced prefixes are exactly the entries of the
  inherited `AMENT_PREFIX_PATH` and `COLCON_PREFIX_PATH`. Every entry of
  the path-list variables at or below one of them is removed, and
  `ROS_DISTRO`, `ROS_VERSION`, `ROS_PYTHON_VERSION`,
  `AMENT_CURRENT_PREFIX`, `COLCON_CURRENT_PREFIX` are unset. User settings
  (`ROS_DOMAIN_ID`, `RMW_IMPLEMENTATION`, ...) stay. This replaces the
  "different distro → error" rule: a foreign distro is simply replaced.
  With `--inherit-env` nothing is removed, and a different sourced distro
  is an error.
- **Distro not at the default location.** If the base prefix is missing
  but the shell has the same distro sourced (a source build, say), the
  sourced environment is used as is. Otherwise: error with the apt hint.
  `ROSUP_DISTRO_ROOT` replaces `/opt/ros` as the default root (used by the
  integration tests).
- **Overlay cache.** `<cache>/env/<key>.env`, key = SHA-256 of the
  environment the overlays are sourced on, the overlay paths, and the
  modification times of each overlay's `setup.bash`, `local_setup.bash`,
  root directory, and package index directories.
- **Layers per command.** `resolve`, `build`, and `tree` (to classify
  ament-installed deps) use layers 0–3; `test`,
  `run`, `launch`, `env`, and `shell` add `install/`. Before this change,
  `install/setup.bash` was sourced for every command when no overlays were
  configured.
