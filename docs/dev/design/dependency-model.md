# Dependency Model

How Colcon resolves dependencies, and how rosup layers on top.

---

## Colcon's Dependency Model

Colcon is a **build orchestrator**, not a package manager. It builds packages
in topological order based on declared dependencies, but it does not fetch or
install anything.

### What Colcon does

1. Discovers packages in the workspace (via `package.xml`).
2. Reads each package's `<depend>`, `<build_depend>`, `<exec_depend>`,
   `<buildtool_depend>`, `<test_depend>`, `<doc_depend>`.
3. Builds a dependency graph between workspace members.
4. Builds packages in topological order (deps first).
5. For each dep that is **not** a workspace member, Colcon assumes it is
   already available in the ament environment. If it isn't, the build fails.

### What Colcon does NOT do

- Does not install missing dependencies.
- Does not fetch source repositories.
- Does not know about rosdep, rosdistro, or apt.
- Does not distinguish between "this dep is a system library" vs "this dep
  is a ROS package I forgot to clone".

### The user's burden

Before `colcon build` works, the user must ensure every dependency exists:

1. **Source packages** — clone them into the workspace source tree.
2. **Binary packages** — install via `apt` (e.g. `ros-humble-rclcpp`) or
   `rosdep install`.
3. **System libraries** — install via `apt` (e.g. `libpcl-all-dev`, `cgal`).
4. **Custom/vendor packages** — clone from custom repos, or install from
   custom PPAs/debs.

This manual process is what rosup automates.

---

## Ament Environment

Ament is the build system and environment framework for ROS 2. The **ament
environment** is the union of all sourced overlays.

### How ament discovers installed packages

Each ament install prefix (e.g. `/opt/ros/humble`, `/opt/autoware/1.5.0`,
`./install/`) contains:

```
<prefix>/share/ament_index/resource_index/packages/<pkg_name>
```

A package is "installed" if this marker file exists in any prefix on
`AMENT_PREFIX_PATH`.

### Overlay layering (underlay → overlay)

When multiple overlays are sourced, `AMENT_PREFIX_PATH` is a colon-separated
list. Later overlays (higher priority) shadow earlier ones:

```
AMENT_PREFIX_PATH=/path/to/ws/install:/opt/autoware/1.5.0:/opt/ros/humble
```

For dependency checking, rosup scans all prefixes — a dep is "ament-installed"
if it exists in any of them.

### Typical prefix counts

| Prefix | Packages | Description |
|--------|----------|-------------|
| `/opt/ros/humble` | ~413 | Base ROS 2 distribution |
| `/opt/autoware/1.5.0` | ~453 | Autoware binary release |
| `./install/` | varies | Workspace-local build output |

---

## rosup's Resolution Categories

When rosup resolves a dependency name, it falls into exactly one of these
categories, checked in priority order:

### Category 1 — Workspace member (source package in the worktree)

**Check:** The dependency name matches the `<name>` in a `package.xml` of
another workspace member.

**Action:** None. Colcon builds it from source as part of the workspace.
These deps are excluded from the external resolver entirely.

**Example:** `autoware_utils` depending on `autoware_point_types` — both are
workspace members.

### Category 2 — User override (explicit source from rosup.toml)

**Check:** The dependency name appears in `[resolve.overrides.<dep_name>]`
in `rosup.toml`.

**Action:** Clone from the user-specified URL/branch/rev.

**Rationale for high priority:** If a user explicitly adds an override, they
want that version used — even if the package happens to be installed in ament
from a previous build or a system package. Common use cases:
- Patching a bug in an upstream package (fork with fix).
- Using a package not available in any public registry.
- Pinning to a specific commit for reproducibility.

**Example:**
```toml
[resolve.overrides.nav2_core]
git = "https://github.com/myfork/navigation2.git"
branch = "my-fix"
```

### Category 2b — Registered source (`[[resolve.sources]]`)

**Check:** The dependency name is provided by a `.repos` file or a direct git
repo registered in `[[resolve.sources]]` (see `source-repos.md` for how
package names are mapped to repos).

**Action:** Clone the repo at the version given by the source and build it in
the dep layer.

**Rationale for high priority:** Like Cargo's `[patch]`, a registered source
is explicit user intent and wins over an installed copy.

### Category 3 — Ament-installed (exists in a sourced overlay)

**Check:** The ament index marker exists at
`<prefix>/share/ament_index/resource_index/packages/<dep_name>` for any
prefix on `AMENT_PREFIX_PATH`.

**Action:** None. Already available at build time.

**Note:** This includes packages from:
- `/opt/ros/<distro>` — the base ROS install
- `/opt/autoware/<ver>` — binary Autoware release
- `./install/` — previously built workspace packages
- Any other sourced overlay

**Example:** `rclcpp`, `sensor_msgs`, `ament_cmake` — all in `/opt/ros/humble`.

### Category 4 — rosdep binary (system package installable via apt/pip)

**Check:** `rosdep resolve <dep_name>` succeeds and returns an installer +
package name.

**Action:** `rosdep install` installs the system package.

**Covers two sub-types:**
- **ROS binary packages:** `ros-humble-rclcpp`, `ros-humble-nav2-core`
  (these are apt packages built from ROS source and published to the ROS apt
  repo).
- **System libraries:** `libpcl-dev`, `libcgal-dev`, `python3-flask`
  (mapped by rosdep YAML rules to apt/pip package names).

**Example:** `libpcl-all-dev` → `apt install libpcl-dev`.

### Category 5 — rosdistro source (clone from the ROS distribution index)

**Check:** The package name appears in the rosdistro distribution cache
(e.g. `humble-cache.yaml`, from the index configured by `[resolve] index` /
`ROSDISTRO_INDEX_URL`) with a source repository.

**Action:** Check out the package and build it in the rosup dep layer
(`.rosup/src/`, `.rosup/install/`). With `source-ref = "release"` (default)
the package comes from the bloom release repository at the release tag of
the distro's version — one package per tag, one worktree per package, one
bare clone per release repo (`ResolutionMethod::Release`). Repos without a
release, or `source-ref = "dev"`, use the development repository at its
branch, one worktree per repo with sparse checkout of the needed packages
(`ResolutionMethod::Source`).

A package built from its release tag brings the dependencies of its
released `package.xml` (from the distribution cache, conditions evaluated):
`Resolver::plan` classifies those too, round by round, until nothing new
turns up. Workspace members and `ignore-deps` are not planned.

Category 4 skips rosdep resolutions to `ros-<distro>-*` packages when the
base distro is not in the system root (a `--source` build, the archive,
`distro-prefix`): those binaries install under `/opt/ros` and do not fit
such a base, so the package falls through to this category.

**Example:** `nav2_core` → `https://github.com/ros2-gbp/navigation2-release.git`
@ `release/humble/nav2_core/1.1.18-1` (release), or
`https://github.com/ros-navigation/navigation2.git` @ `humble` (dev).

### Category 6 — Unresolved

**Check:** None of the above matched.

**Action:** Report as an error. The user must manually install or add an
override.

**Common causes:**
- Vendor-specific packages not in rosdistro (`blickfeld-scanner`,
  `isaac_ros_visual_slam`).
- ROS 1 packages referenced in ROS 2 manifests (`roscpp`, `catkin`).
- Typos in `package.xml`.
- Internal packages from a private/corporate registry.

---

## Resolution Order in rosup

This section is the single source of truth for resolution order; other docs
link here instead of repeating it.

Before the resolver runs, `Project::external_deps()` (`project.rs`) removes
workspace members (Category 1) and `[resolve] ignore-deps`. The resolver sees
only the remaining external deps. `Resolver::classify_all()` (used for the
full picture, e.g. `rosup tree`) adds Category 1 back.

`Resolver::resolve_one()` in `resolver/mod.rs` checks, in order:

```
1. [resolve.overrides]      → Category 2  (Override: `git`; `source` pins to one repository, `ros` skips 2)
2. [[resolve.sources]]      → Category 2b (ReposSource, or Release/Source from an index repository), in listed order
3. Ament installed?         → Category 3  (Ament)
4. rosdep binary?           → Category 4  (Binary)     skipped when source-preference = "source" or --source-only
5. rosdistro source?        → Category 5  (Source)     skipped when source-preference = "binary"
6. None                     → Category 6  (Unresolved)
```

Explicit configuration (overrides, registered sources) wins over anything
installed: if you configure a fork, it is used even when the package is
already in `/opt/ros`. After classification, `Resolver::finish_plan()`
records packages a repository shadows and switches ROS binary deps that
depend on them to release-tag builds (`repositories.md`, R4 and R5). `ignore-deps` applies only to external deps; members
are excluded with `[workspace] exclude`.

Which of the planned deps still need work on this machine is decided by
`Resolver::missing()` (see `dependency-cache.md`, "Plan vs. satisfied").

### Implementation layers

(Merged from the former `resolution-ssot.md`.)

| Layer | API | Role |
|---|---|---|
| `Project` | `external_deps()` | External dep names (members and `ignore-deps` removed) |
| `Project` | `all_dep_names()` | All dep names including members (for `tree`) |
| `Resolver` | `plan()` | Classify external deps (categories 2–6) |
| `Resolver` | `classify_all()` | Classify all deps (categories 1–6) |
| `Resolver` | `missing()` | Subset of a plan not yet satisfied on this machine |
| `Resolver` | `execute()` | Install binary packages, fetch source repos |
| `Resolver` | `resolve()` | `plan()` → `missing()` → `execute()`; errors on unresolved |

| Command | Uses |
|---|---|
| `resolve --dry-run` | `external_deps()` → `plan()` (prints everything, then unresolved) |
| `resolve` | `external_deps()` → `resolve()` |
| `build`, `test` | `external_deps()` → `plan()` → `missing()` → `execute()` (`ensure_deps` in `main.rs`) |
| `tree` | each member's direct deps → `classify_all()` (`tree.rs`; plans only) |

`format_method()` in `main.rs` renders a `ResolutionMethod` for output.

---

## What `rosup tree` needs

The tree command needs to classify every dependency of every workspace member
into one of the 6 categories. This requires:

1. **Package discovery** — same as `project.members()` (already implemented).
2. **Dep extraction** — parse `package.xml` for each member, preserving dep
   type (`depend`, `build_depend`, etc.) and the dep name.
3. **Classification** — for each dep name, determine which category it falls
   into. This is the same logic as `resolve_one` but with category 1 added.
4. **Display** — format the tree with category annotations.

### `rosup tree` (default)

Shows each workspace member and its direct deps, annotated with category:

```
autoware_pointcloud_preprocessor
├── autoware_utils [workspace]
├── rclcpp [ament]
├── cv_bridge [ament]
├── cgal [rosdep: libcgal-dev]
├── libpcl-all-dev [rosdep: libpcl-dev]
└── managed_transform_buffer [workspace]
```

### `rosup tree -p <pkg>`

Shows deps for a single package.

### `rosup tree -d`

Shows deps that are used by 2+ workspace members, sorted by usage count:

```
rclcpp                      312 packages  [ament]
ament_cmake_auto            298 packages  [ament]
autoware_cmake              287 packages  [ament]
autoware_utils              145 packages  [workspace]
rclcpp_components            89 packages  [ament]
```

### `rosup tree -i <dep>`

Inverted: shows which workspace members depend on a given dep:

```
rclcpp [ament]
├── autoware_pointcloud_preprocessor
├── autoware_ndt_scan_matcher
├── autoware_ekf_localizer
└── ... (312 total)
```

---

## Dependency types in package.xml

| Tag | Meaning | When needed |
|-----|---------|-------------|
| `<depend>` | build + build_export + exec | Always |
| `<build_depend>` | Needed at build time only | Compile |
| `<build_export_depend>` | Needed by downstream build consumers | Compile |
| `<buildtool_depend>` | Build tool (e.g. `ament_cmake`) | Compile |
| `<exec_depend>` | Needed at runtime only | Run |
| `<test_depend>` | Needed for testing only | Test |
| `<doc_depend>` | Needed for documentation only | Doc |

For `rosup tree`, all types are shown by default. Flags like `--build-only`,
`--exec-only`, `--test-only` could filter by type.
