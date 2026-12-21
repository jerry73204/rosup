# Real-World Edge Cases

Discovered by testing rosup against three production workspaces:

- **Autoware 1.5.0** — 455 packages, auto-discovery mode
- **AutoSDV** — 113 packages, nested sub-workspaces, sensor drivers
- **cuda_ndt_matcher** — 5 packages, mixed Rust + ROS workspace

All cases below are covered by tests (Phase 7.2) and the bugs in 9–11 are
fixed; the "current"/"fixed" notes record what was found at the time.

---

## Edge Cases

### 1. Nested test packages pollute auto-discovery

**Scenario:** A package contains a `tests/comparison/` directory with a full
copy of another project (66 `package.xml` files) for benchmarking. No
`COLCON_IGNORE` marker exists.

**Expected:** Colcon (and rosup) discovers all 66 packages. This matches
Colcon's behavior. The fix is for the user to add a `COLCON_IGNORE` marker
or use `exclude` patterns.

**Test:** `exclude` entries are concrete directory paths (globs and `**` are
not supported), so the nested copies are excluded by listing their
directories, e.g. `exclude = ["src/a/tests", "src/b/tests"]`
(`deep_exclude_*` tests in `project.rs`).

### 2. Packages-do-not-nest rule with sub-workspaces

**Scenario:** A workspace member `src/localization/cuda_ndt_matcher/` is
itself a ROS package (has `package.xml`). Inside it,
`src/cuda_ndt_matcher/src/cuda_ndt_matcher/` also has a `package.xml`.

**Expected:** Only the outer package is discovered. The
"packages do not nest" rule in `colcon_scan` stops recursion at the first
`package.xml`. The inner packages are invisible unless they are above the
outer package in the directory tree.

**Test idea:** Create a package with `package.xml` at depth 1, and another
`package.xml` inside a child directory. Verify only the outer is found.
(Already covered by `colcon_scan_does_not_recurse_into_packages`.)

### 3. `COLCON_IGNORE` protecting vendored/external directories

**Scenario:** `external/` contains vendored dependencies with their own
`package.xml` files and a `COLCON_IGNORE` at the `external/` root to prevent
Colcon from discovering them.

**Expected:** The marker prevents all packages under `external/` from
appearing in the scan, regardless of how many nested packages exist.

**Test idea:** Create `external/` with `COLCON_IGNORE` and several child
packages. Verify zero are discovered. Then remove the marker and verify they
appear. (Partially covered by existing tests, but not with nested packages.)

### 4. Non-ROS directories in `src/` (Rust, CUDA, Python)

**Scenario:** `src/` contains directories without `package.xml` — pure Rust
crates (`cuda_ffi/`), CUDA libraries (`ndt_cuda/`), or Python packages.

**Expected:** These are silently skipped by `colcon_scan` since only
directories containing `package.xml` are recorded as members.

**Test idea:** Add non-ROS directories alongside ROS packages in a test
workspace. Verify they don't appear in discovery results.

### 5. Interleaved repeated XML elements

**Scenario:** A `package.xml` has `<depend>` elements interspersed with other
dependency types:

```xml
<depend>rclcpp</depend>
<exec_depend>sensor_msgs</exec_depend>
<depend>tf2</depend>
```

**Expected:** Both `rclcpp` and `tf2` appear in `deps.depend`. The
event-based parser handles this correctly (the old serde parser did not).

**Status:** Already covered by `interleaved_repeated_depend_elements` test
and the `interleaved_depend.xml` fixture.

### 6. Workspace member depends on sibling package

**Scenario:** `pkg_launch` depends on `pkg_core`, and both are workspace
members. `Project::external_deps()` excludes `pkg_core` from the external
resolver because Colcon builds it from source.

**Expected:** `pkg_core` does not appear in the resolver's dependency list.

**Test idea:** Create a workspace with two packages where one depends on the
other. Verify the sibling dep is not sent to the resolver
(`workspace_sibling_deps_excluded_from_resolve`).

### 7. Large workspace discovery count (450+ packages)

**Scenario:** The Autoware workspace has 455 packages under `src/`.

**Expected:** `colcon_scan` discovers all of them in under a second. The
discovered members are sorted lexicographically.

**Status:** Performance is confirmed fast. No unit test needed for this
specific count, but the sorting guarantee should be tested.

### 8. `exclude` of deeply nested directories

**Scenario:** Packages nested several levels deep under a `tests/`
directory must be excluded.

**Expected:** An exclude entry for the directory
(`src/localization/cuda_ndt_matcher/tests`) prunes everything below it.
Glob patterns such as `src/**/tests/**` are **not** supported in
`exclude`; `rosup exclude` rejects `**` and expands a `*` in the last
segment into concrete paths.

### 9. HTTP 404 from rosdistro for invalid distro name

**Scenario:** `rosup search --distro nonexistent` downloads a 404 page and
tries to gunzip it.

**Found:** "failed to decompress cache: invalid gzip header" — misleading.

**Now:** `distro "nonexistent" not found in rosdistro index (HTTP 404)`
(KI-008, fixed).

**Test idea:** Unit test `fetch_and_store` with a mock HTTP response
returning 404. Verify a clear error, not a gzip error.

### 10. Overlay path does not exist on this machine

**Scenario:** `rosup.toml` has `overlays = ["/opt/autoware/1.5.0"]` but
the binary is not installed on this dev machine.

**Found:** Every rosup command failed (even `search`, `sync`).

**Now:** Only `resolve`, `build`, `test`, `run`, and `launch` apply overlays
(KI-009, fixed).

**Test idea:** Configure an overlay pointing to a non-existent path. Verify
`sync`, `search`, and `add` still work (or produce a warning, not a hard
error). Verify `build` and `test` do fail (they need overlays).

### 11. `find_member_xml` in auto-discovery mode

**Scenario:** Workspace uses auto-discovery (`members` absent). User runs
`rosup add dep -p pkg_name`.

**Found:** Always failed — `find_member_xml` skipped auto-discovery.

**Now:** Discovers the package via `colcon_scan` (KI-007, fixed).

**Test idea:** Create an auto-discovery workspace. Call the equivalent of
`find_member_xml` with a valid package name. Verify it finds the package.

### 12. `rosup clone` destination

**Scenario:** User runs `rosup clone nav2_core` from the workspace root.
The repository is cloned into `$CWD/nav2_core/`. Colcon does not mandate
`src/` — packages can live anywhere in the workspace tree.

**Expected:** Clone lands at `$CWD/<repo_name>`. This is correct behavior.
Users who prefer `src/` use `--destination src/` (KI-005, fixed).

---

## 2026-12-21: four workspaces next to rosdep and colcon (phase 9)

Humble host, no packages installed during the runs. The scenarios behind
the findings, for the next round:

| Workspace | Scenario | Before | After |
|---|---|---|---|
| Autoware 2025.02 (419 packages) | rosdep keys with several packages (`protobuf-dev`, `libnl-3-dev`) | `resolve` fails, installed packages reported missing | nothing to install, lock written |
| Autoware | `rosup tree` | 36–44 s | 0.8 s, 0.1 s cached |
| Autoware | `build -p autoware_vehicle_cmd_gate --deps`, no-op | resolves the whole workspace, about 40 s | 0.3 s |
| Golf cart (39 packages, Rust) | `ament_cargo` with `profile-dirs = true` | 2 failed, 18 never started | 39 built in 190 s (colcon 189 s), cargo in release |
| AutoSDV (49 packages in `src/`) | package copies under `tmp/`, MCU packages under `firmware/` | copies built into one directory | `init` writes `base-paths = ["src"]` |
| AutoSDV, golf cart | `condition="$ROS_DISTRO >= jazzy"` | false unresolved dependency | condition is false on humble |
| navigation2 | GraphicsMagick not installed | cause buried in interleaved output | 35 lines, cause shown, 5 packages listed as not started |

Still unresolved on AutoSDV, as with rosdep: `blickfeld-scanner`, a vendor
key (`rosup ignore`).

---

## 2026-12-21: Autoware 2.1.1 from a clean Ubuntu 22.04 container

arm64, no CUDA, a non-root user with passwordless sudo, rosup 0.3.0 from
crates.io. Setup followed `docs/guide/installation.md`.

| Step | Result |
|---|---|
| Plan | the same apt packages as `rosdep install -s`, 2 s |
| `rosup resolve --yes` | 1,077 new packages, 803 s |
| `rosup build --release --continue-on-error`, 48 cores | 484 of 504 packages in 1,876 s; 11 failed, 9 skipped after them |
| The 11 with colcon | the same 11 fail with the same errors |
| After the two workarounds below | the other 20 build; 504 of 504 |
| No-op build of the 484 | 0.4 s |

The failures were in the environment, not in rosup:

- 10 packages: `tinyxml2_vendor` reads `TINYXML2_LIBRARY`, but the
  `FindTinyXML2.cmake` of `mrt_cmake_modules` sets `TinyXML2_LIBRARY`.
  Workaround: `--cmake-args -DTINYXML2_LIBRARY=/usr/lib/<arch>/libtinyxml2.so
  -DTINYXML2_INCLUDE_DIR=/usr/include`.
- `autoware_path_optimizer`: needs acados, which Autoware's Ansible playbook
  installs and no `package.xml` declares.

Fixed in rosup after this run:

| Scenario | Before | After |
|---|---|---|
| `condition="$ROS_DISTRO &gt;= iron"` (`agnocastlib`) | entity not decoded, false unresolved dependency | condition is false on humble |
| rosdep installed, `rosdep init` never run | 43 s of warnings, everything "unresolved" | one error naming the commands |
| `rosup distro install --yes` on a system without tzdata | hangs at the time zone prompt | no prompt |
| `colcon list` while rosup builds, or after an interrupted build | 773 packages, installed copies included | 504 |

Open: `rosup distro install` needs the ROS apt repository to be set up by
hand first.
