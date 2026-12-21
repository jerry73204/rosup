# Build Profiles

Design for named build profiles in `rosup.toml`, so a user stores build
options once and runs `rosup build` with at most a few overriding flags.

Related: `docs/reference/rosup-toml.md`, `docs/dev/design/dependency-cache.md`.

> **Status:** Implemented (Phase 3.6) in `crates/rosup-core/src/profile.rs`.
> Deviations: `-j` does not exist on `run`/`launch`/`env`/`shell` (they
> only pick an install tree); `install/setup.*` forwarders are not written
> over a flat colcon install already in `install/`; `rosup init` writes
> `profile-dirs = true` only when the directory has no `install/` yet. With
> colcon, packages with their own settings are built a second time in a
> `--packages-select` call (colcon has no per-package CMake arguments); the
> native engine applies them directly.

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

Current semantics worth keeping in mind for migration (`builder.rs`):

- `--release` / `--debug` append `-DCMAKE_BUILD_TYPE=Release|Debug` after the
  configured and CLI cmake args. Without either flag, no build type is
  injected.
- A package listed in `[build.overrides]` is built in its own
  `colcon build --packages-select` call whose cmake args are the override's
  `cmake-args` **instead of** `[build] cmake-args` (they replace, not
  append). Its `parallel-jobs`, if set, replaces `[build] parallel-jobs`.
- `parallel-jobs` is passed to colcon as `--parallel-workers`, i.e. the number
  of packages built at the same time.

---

## Design

### Manifest

```toml
[build]                         # base settings shared by every profile
symlink-install = true
profile-dirs = true             # written by `rosup init`; unset means false
parallel-jobs = 8               # packages built concurrently
compile-jobs = 4                # compiler jobs within one package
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
| `compile-jobs` | integer | Parallel compile jobs within one package (see below) |
| `parallel-jobs` | integer | Max packages built concurrently (not valid per package) |
| `symlink-install` | bool | Symlink install (not valid per package) |
| `inherits` | string | Base profile (only on `[profile.<name>]`) |
| `profile-dirs` | bool | Per-profile output directories (only in `[build]`; default `false`) |

### Parallelism: `parallel-jobs` vs `compile-jobs`

There are two independent kinds of parallelism, and each has its own field:

- **`parallel-jobs`** is package-level parallelism: how many packages are
  built at the same time. With colcon it maps to `--parallel-workers` (as it
  does today); in the native engine it is `Executor::max_workers`. It is a
  property of the whole build, so it is not valid per package.
- **`compile-jobs`** is compile-level parallelism inside one package. In the
  native engine it is passed to `cmake --build --parallel <N>` (the field
  currently named `BuildContext::parallel_jobs` in `build/task/mod.rs`,
  which should be renamed to match). With colcon it is passed as the
  `CMAKE_BUILD_PARALLEL_LEVEL` environment variable. It is valid per
  package, so a heavy package can be limited without slowing the rest.

When unset, `parallel-jobs` defaults to the number of CPUs and
`compile-jobs` is left to the build tool's default.

### Built-in profiles

`dev` (`build-type = "Debug"`), `release` (`build-type = "Release"`), and
`deps` (`build-type = "Release"`) exist even when not declared. Declaring
them in `rosup.toml` overrides fields on top of the built-in values.

`dev` is the default profile only for projects that use profiles, i.e. that
declare at least one `[profile.*]` section or set `profile-dirs = true`
(which `rosup init` does for new projects). A project with neither keeps
today's behaviour: no profile is applied and no build type is injected
unless `--release` or `--debug` is given (see Migration).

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
rosup build                     # profile dev (in a project that uses profiles)
rosup build --release           # profile release
rosup build --profile asan      # any profile
rosup build -p my_nav -j 4 --cmake-args -DFOO=ON
```

- `-j, --jobs <N>` overrides `parallel-jobs` (packages built concurrently)
  for this invocation. There is no short flag for `compile-jobs`; use
  `--compile-jobs <N>`.
- `--cmake-args` appends to the merged `cmake-args` (merge order step 5).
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

This per-profile layout is enabled by `[build] profile-dirs = true`. When
`profile-dirs` is unset, the default is `false`: the flat `build/` +
`install/` layout (one profile at a time, reconfigure on switch), which is
also what users who need exact colcon layout compatibility should keep.
`rosup init` writes `profile-dirs = true` for new projects, so only existing
projects stay flat by default.

### colcon mixins

`mixins = ["ccache", "lld"]` reuses the existing colcon-mixin format: rosup
reads mixin YAML files from `~/.colcon/mixin/` (populated by `colcon mixin
add` / `colcon mixin update`) and applies the `build` verb arguments that map
to rosup fields (`cmake-args`, `symlink-install`, and `parallel-workers`
→ `parallel-jobs`). Unknown
mixin keys are a warning. No mixin repository is bundled with rosup.

### External deps

External deps in the cache always build with `profile.deps`, never with the
user's selected profile. This keeps cache hits high: a `dev` and a `release`
build of the workspace share the same dep prefixes. `profile.deps` settings
are part of the dep build hash (`dependency-cache.md`).

`[profile.deps.package.<dep>]` sets options for one external dep.

### Migration

- **Per-package overrides.** `[build.overrides.<pkg>]` is read as
  `[profile.*.package.<pkg>]` applied to every profile, with a deprecation
  warning. `rosup` does not rewrite the file.
- **Override `cmake-args` now append.** Today a package's
  `[build.overrides] cmake-args` *replace* `[build] cmake-args` for that
  package (`builder.rs` passes only the override's args). Under the merge
  order above, per-package `cmake-args` *append* to `[build]` and profile
  args. A project whose override relied on dropping a base argument must
  counter it explicitly (CMake takes the last `-D` definition of a
  variable).
- **Per-package `parallel-jobs` is dropped.** `BuildOverride` allows
  `parallel-jobs` per package, but `parallel-jobs` is package-level
  parallelism and is not valid per package. When migrating an override,
  rosup ignores its `parallel-jobs` and prints a warning suggesting
  `compile-jobs` for that package instead.
- **Default build type.** Making `dev` (Debug) the default would change the
  build type of existing projects that set none or relied on
  `-DCMAKE_BUILD_TYPE` in `cmake-args`. Two rules keep that safe:
  an explicit `-DCMAKE_BUILD_TYPE` in `cmake-args` always wins over
  `build-type`, because `build-type` is placed before `cmake-args`; and a
  project without any `[profile.*]` section and without `profile-dirs = true`
  keeps the old behaviour, with no profile applied and no build type
  injected unless `--release` / `--debug` is passed.
- **Output layout.** With `profile-dirs` unset (default `false`), a project
  created before this change keeps the flat layout until the user opts in,
  so an existing `install/` is not moved under them. `rosup init` writes
  `profile-dirs = true` for new projects.
