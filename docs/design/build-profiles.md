# Build Profiles

Design for named build profiles in `rosup.toml`, so a user stores build
options once and runs `rosup build` with at most a few overriding flags.

Related: `docs/reference/rosup-toml.md`, `docs/design/dependency-cache.md`.

---

## Today

```toml
[build]
cmake-args = ["-DCMAKE_BUILD_TYPE=Release"]
parallel-jobs = 8
symlink-install = true

[build.overrides.my_msgs]
cmake-args = ["-DCMAKE_BUILD_TYPE=Debug"]
```

CLI: `--release`, `--debug`, `--cmake-args`. There is one implicit
configuration; switching between Debug and Release reconfigures every package
in place.

---

## Design

### Manifest

```toml
[build]                         # base settings shared by every profile
symlink-install = true
parallel-jobs = 8
cmake-args = ["-DCMAKE_EXPORT_COMPILE_COMMANDS=ON"]

[profile.dev]                   # default profile
build-type = "Debug"

[profile.release]
build-type = "Release"
cmake-args = ["-DCMAKE_INTERPROCEDURAL_OPTIMIZATION=ON"]

[profile.asan]
inherits = "dev"
cmake-args = ["-DCMAKE_CXX_FLAGS=-fsanitize=address"]
env = { ASAN_OPTIONS = "detect_leaks=0" }

[profile.release.package.my_msgs]
build-type = "RelWithDebInfo"

[profile.deps]                  # used for external deps in the cache
build-type = "Release"
```

### Fields

Valid in `[build]`, `[profile.<name>]`, and `[profile.<name>.package.<pkg>]`:

| Field | Type | Description |
|---|---|---|
| `build-type` | string | `CMAKE_BUILD_TYPE` (`Debug`, `Release`, `RelWithDebInfo`, `MinSizeRel`) |
| `cmake-args` | string[] | Extra CMake arguments |
| `env` | table | Extra environment variables for the build |
| `mixins` | string[] | colcon mixin names (see below) |
| `parallel-jobs` | integer | Max parallel package jobs (not valid per package) |
| `symlink-install` | bool | Symlink install (not valid per package) |
| `inherits` | string | Base profile (only on `[profile.<name>]`) |

### Built-in profiles

`dev` (`build-type = "Debug"`), `release` (`build-type = "Release"`), and
`deps` (`build-type = "Release"`) exist even when not declared. Declaring
them in `rosup.toml` overrides fields on top of the built-in values.

### Merge order

Lowest to highest precedence:

1. `[build]`
2. `[profile.<inherits>]` chain (recursive, cycle → error)
3. `[profile.<name>]`
4. `[profile.<name>.package.<pkg>]`
5. CLI flags

Merge rules: scalars replace; `cmake-args` and `mixins` append; `env` merges
by key (later wins).

`build-type` is turned into `-DCMAKE_BUILD_TYPE=<value>` and placed before
`cmake-args`, so an explicit `-DCMAKE_BUILD_TYPE` in `cmake-args` still wins
(CMake takes the last definition).

### CLI

```
rosup build                     # profile dev
rosup build --release           # profile release
rosup build --profile asan      # any profile
rosup build -p my_nav -j 4 --cmake-args -DFOO=ON
```

- `--debug` is kept as an alias for `--profile dev`.
- `--release` is an alias for `--profile release`.
- `--profile`, `--release`, and `--debug` are mutually exclusive.
- `rosup test`, `run`, `launch`, `env`, and `shell` accept `--profile` /
  `--release` to pick which install tree to use.

### Output directories

Each profile gets its own build and install trees so switching profile does
not reconfigure:

```
build/dev/<pkg>/      install/dev/
build/release/<pkg>/  install/release/
log/
```

`install` is otherwise the conventional location users and scripts source
(`install/setup.bash`). To keep that working, rosup maintains
`install/setup.bash`, `install/local_setup.bash` (and zsh/sh/ps1 variants)
as thin forwarders to the last profile built, and prints which profile they
point to after each build.

`[build] profile-dirs = false` keeps the flat `build/` + `install/` layout
(one profile at a time, reconfigure on switch) for users who need exact colcon
layout compatibility.

### colcon mixins

`mixins = ["ccache", "lld"]` reuses the existing colcon-mixin format: rosup
reads mixin YAML files from `~/.colcon/mixin/` (populated by `colcon mixin
add` / `colcon mixin update`) and applies the `build` verb arguments that map
to rosup fields (`cmake-args`, `symlink-install`, `parallel-workers`). Unknown
mixin keys are a warning. No mixin repository is bundled with rosup.

### External deps

External deps in the cache always build with `profile.deps`, never with the
user's selected profile. This keeps cache hits high: a `dev` and a `release`
build of the workspace share the same dep prefixes. `profile.deps` settings
are part of the dep build hash (`dependency-cache.md`).

`[profile.deps.package.<dep>]` sets options for one external dep.

### Migration

- `[build.overrides.<pkg>]` is read as `[profile.*.package.<pkg>]` applied to
  every profile, with a deprecation warning. `rosup` does not rewrite the file.
- Without any `[profile.*]` section and with `profile-dirs` unset, a project
  created before this change keeps the flat layout until the user opts in, to
  avoid moving an existing `install/` under them. `rosup init` writes
  `profile-dirs = true` for new projects.
