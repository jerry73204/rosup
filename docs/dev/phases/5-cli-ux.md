# Phase 5 — CLI Discovery and Ergonomics

Commands for finding packages and understanding a workspace, plus small
usability features.

Merged from former phases 5 (search and clone), 9.6, and 15.3–15.6
(tree, list, completions, implicit scoping, small fixes).

Feature designs: `docs/dev/features/list.md`, `docs/dev/features/shell-completion.md`,
`docs/dev/features/manifest-discovery.md`; `rosup tree` is designed in
`docs/dev/design/dependency-model.md`. Command reference: `docs/reference/cli.md`.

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
  `--print` for any `clap_complete` shell). `--static` keeps this script.

### 5.3 `rosup tree` and `rosup list` — DONE

**Files:** `tree.rs`, `list.rs` (rosup-core), `inspect.rs` (rosup-cli)

- [x] `rosup tree` — members and direct deps labelled with their category
  (`workspace`, `ament`, `rosdep: …`, `source: …`, `release: …`,
  `repos: …`, `override: …`, `unresolved`, `ignored`) and known version,
  via `Resolver::classify_all` (plans only). `-p`, `-i <dep>`, `-d`,
  `--edges build,exec,test,doc`, `--source-only`, `--offline`.
- [x] `rosup list pkgs|nodes|launches [-p] [--json | -q]` — static: CMake
  `add_executable` / `ament_auto_add_executable` /
  `rclcpp_components_register_node(... EXECUTABLE)`, `console_scripts` in
  `setup.py` / `setup.cfg`, launch files under `launch/`. Closed KI-002.

### 5.4 Package-scoped commands — DONE

- [x] `build` / `test` from inside a member directory scope to that member
  (`Project::member_at`); `--workspace` forces the whole workspace; `-p`
  wins. The scope is printed to stderr first.

### 5.5 Dynamic shell completions — DONE

**Files:** `complete.rs` (rosup-cli)

- [x] `clap_complete` `CompleteEnv` (`unstable-dynamic`): the script
  `rosup completions` writes calls `COMPLETE=<shell> rosup -- <words>`.
  Package names for `-p`, executables / launch files for `run` / `launch`
  (of the package already typed), profile names for `--profile`
  (`profile::names`). Closed KI-003.

### 5.6 Small fixes — DONE

- [x] `rosup clean` prints "Nothing to clean." when nothing was removed
  (KI-014).
