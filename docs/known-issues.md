# Known Issues

## ~~KI-001 — Workspace member list drifts in large workspaces~~ CLOSED

**Fixed** (Phase 1.6). `members` is now optional in `[workspace]`. When omitted,
rosup uses Colcon's auto-discovery rules. When an explicit list is desired, use
`rosup init --workspace --lock` to generate it or `rosup sync` to keep it
up to date.

See `docs/reference/rosup-toml.md` and `docs/reference/cli.md`.

---

## KI-002 — No pre-build package/node introspection

**Symptom:** There is no way to list the packages, executable nodes, or launch
files in a workspace without building it first. Users must either build the
workspace or manually inspect `CMakeLists.txt` and `setup.py` files.

**Impact:** Medium. Affects discoverability, especially in large workspaces.

**Workaround:** Inspect source files manually or use `colcon list`.

**Planned fix:** Phase 5.3 — `rosup list pkgs|nodes|launches`, see
`docs/features/list.md`.

---

## KI-003 — Shell completion is static only

**Status:** Partially fixed. `rosup completions <shell> [--install|--print]`
generates static completions (subcommands and flags) for Bash, Zsh, and Fish.

**Remaining:** Dynamic completions — package names for `-p`, node names and
launch files for `rosup run` / `rosup launch`, profile names for `--profile`.

**Impact:** Low.

**Planned fix:** Phase 5.5 — see `docs/features/shell-completion.md`
("Dynamic Completions").

---

## ~~KI-004 — No `--manifest-path` flag~~ CLOSED

**Fixed.** Added `--manifest-path` global flag and filesystem boundary
detection (stops at home directory and filesystem mount boundaries).

```bash
rosup --manifest-path ~/my_ws/rosup.toml sync --lock --dry-run
```

---

## ~~KI-005 — `rosup clone` always clones into `$CWD`~~ CLOSED

**Fixed** (Phase 5.1). Added `--destination <dir>` flag to `rosup clone`.

---

## ~~KI-006 — `rosup run` and `rosup launch` are not yet implemented~~ CLOSED

**Fixed** (Phase 4.2). Both commands build the environment from the overlays,
`.rosup/install/`, and `install/`, then delegate to `ros2 run` /
`ros2 launch`. Moving them onto the shared environment model is Phase 4.5.

---

## ~~KI-007 — `rosup add -p` / `rosup remove -p` broken in auto-discovery workspaces~~ CLOSED

**Fixed** (Phase 1.5). `find_member_xml()` now uses `colcon_scan` to
discover packages in auto-discovery mode, matching the behavior of
`discover_members` in `project.rs`.

---

## ~~KI-008 — Invalid distro name produces a misleading "invalid gzip" error~~ CLOSED

**Fixed** (Phase 2.1). `fetch_and_store()` now checks the HTTP status code
before decompressing. A 404 produces:
`distro "nonexistent" not found in rosdistro index (HTTP 404)`.

---

## ~~KI-009 — Overlay validation is fatal for all commands~~ CLOSED

**Fixed** (Phase 4.1). Overlay activation moved out of startup into the
commands that need it: `resolve`, `build`, `test`, `run`, and `launch`. Other
commands (`search`, `sync`, `add`, `remove`, `clean`, `init`, `clone`, ...)
no longer trigger overlay validation.

---

## ~~KI-010 — `rosup init` prompts before checking if `rosup.toml` exists~~ CLOSED

**Fixed** (Phase 1.4). The existence check now runs before the distro
prompt in `cmd_init`.

---

## ~~KI-011 — `rosup clone` clones into `$CWD`, no `--destination` flag~~ CLOSED

Duplicate of KI-005. Example: `rosup clone nav2_core --distro humble
--destination src/`.

---

## ~~KI-012 — `search` and `clone` do not fall back to `ROS_DISTRO` env~~ CLOSED

**Fixed** (Phase 2.1). `resolve_distro()` now falls back to `ROS_DISTRO`
env after checking `--distro` and `rosup.toml`. All commands now have
consistent distro resolution.

---

## ~~KI-013 — `resolve --dry-run` hides successful resolutions on partial failure~~ CLOSED

**Fixed.** `--dry-run` now calls `resolver.plan()` directly and prints all
resolved deps first, then lists unresolved deps as warnings. Exits non-zero
if any are unresolved, but the full plan is always visible.

---

## KI-014 — `rosup clean` produces no output when nothing to clean

**Symptom:** `rosup clean` exits 0 with empty stdout when there are no build
artifacts. The user gets no confirmation the command ran.

**Impact:** Low. Minor UX annoyance.

**Workaround:** None.

**Planned fix:** Phase 5.6 — print "Nothing to clean." when no artifacts
are found.
