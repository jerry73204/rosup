# Phase 5 — CLI Discovery and Ergonomics

Commands for finding packages and understanding a workspace, plus small
usability features.

Merged from former phases 5 (search and clone), 9.6, and 15.3–15.6
(tree, list, completions, implicit scoping, small fixes).

Feature designs: `docs/features/list.md`, `docs/features/shell-completion.md`,
`docs/features/manifest-discovery.md`; `rosup tree` is designed in
`docs/design/dependency-model.md`.

---

## Done

### 5.1 `rosup search` and `rosup clone` — DONE

- [x] `search <query> [--distro] [--limit]` — substring match over the
  rosdistro cache; prints name, repo, URL.
- [x] `clone <pkg> [--distro] [--destination <dir>]` — clones the source
  repo at its rosdistro branch into `<dir>/<repo>` and runs `rosup init`
  (workspace mode when the repo holds several packages).

### 5.2 Static shell completions — DONE

- [x] `rosup completions <shell> [--install | --print]` (bash, zsh, fish;
  `--print` for any `clap_complete` shell).

---

## Open

### 5.3 `rosup tree` and `rosup list`

**Files:** `main.rs`, `resolver/mod.rs` (`classify_all`), new `list.rs`

- [ ] `rosup tree` — members and direct deps annotated with resolution
  category and version; `-p <pkg>`, `-i <dep>` (inverted), `-d` (deps
  shared by members, by count), `--edges build|exec|test|doc`.
- [ ] `rosup list pkgs` — members with build type and path.
- [ ] `rosup list nodes [-p]` — executables from `CMakeLists.txt`
  (`add_executable`, `rclcpp_components_register_node`) and Python
  `console_scripts`, without building.
- [ ] `rosup list launches [-p]` — files under `launch/`.
- [ ] `--json` output. Closes KI-002.

### 5.4 Package-scoped commands

See `docs/features/manifest-discovery.md` section 4.

- [ ] `build` / `test` run from inside a member directory scope to that
  member (implicit `-p`); `--workspace` forces the whole workspace.
- [ ] Print the scope at the start of the command.

### 5.5 Dynamic shell completions

**Prerequisite:** 5.3 (`rosup list --json`).

- [ ] Package names for `-p`; nodes and launch files for `run` / `launch`;
  profile names for `--profile` (Phase 3.6). Closes KI-003.

### 5.6 Small fixes

- [ ] `rosup clean` prints "Nothing to clean." when nothing exists (KI-014).

---

Run `just ci` before marking any item complete.
