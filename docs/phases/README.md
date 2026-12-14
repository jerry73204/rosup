# Phases

Work items grouped by topic. Each phase doc has a **Done** part (what exists,
condensed) and an **Open** part (checkbox work items). The roadmap below
orders the open items across phases.

| Phase | Topic | Status |
|---|---|---|
| [1](1-project-and-manifest.md) | Project and manifest: config, discovery, `package.xml`, init/add/remove, members, excludes | Done |
| [2](2-dependency-resolution.md) | Dependency resolution: resolver, source checkouts, `.repos`, binary installs, release tags, version constraints, source cache, lockfile | Done |
| [3](3-build.md) | Build and test: colcon pipeline, native engine, plugins, profiles, artifact cache | Done |
| [4](4-environment-and-run.md) | Environment, run, launch: overlays, base distro, `env`/`shell` | Done |
| [5](5-cli-ux.md) | CLI discovery and ergonomics: search, clone, tree, list, completions | Done |
| [6](6-toolchain-and-registry.md) | Toolchain and registry: `rosup distro`, private rosdep keys, publish, private debs, metadata overlay | In progress |
| [7](7-testing.md) | Testing: harness, edge cases, native compatibility suite | Done |

## Roadmap

Open items in suggested order. Items on the same line are independent.

Open work: **3.8** native engine as the default, `cache gc --sources`;
**6.7** metadata overlay (registry direction B,
`docs/design/registry-overlay.md`).

Decided 2026-12-14:

1. `--native` becomes the default once a package whose build type has no
   native task falls back to colcon (3.8).
2. Support beyond Ubuntu stays future work.

Open: who owns the overlay and mirror organisations (6.6).

## Former phase numbers

Commit messages and older notes refer to the original 16 phases.

| Former | Now |
|---|---|
| 1 Foundation, 2 Init and manifest, 8 Workspace auto-discovery | 1 |
| 3 Dependency resolution, 12 Source repos, 13 Resolver improvements | 2.1–2.4 |
| 4 Build and test | 3.1 |
| 5 Search and clone | 5.1 |
| 6 Run and launch | 4.2 (was already implemented) |
| 7 Integration tests, 10 Edge-case tests | 7.1, 7.2 |
| 9 Bug fixes | 9.1, 9.4 → 1; 9.2, 9.5 → 2.1; 9.3 → 4.1; 9.6 → 5.1 |
| 11 Native build engine | 11.1–11.6 → 3.2; 11.7 → 3.3; 11.8 → 3.4; 11.9 → 3.5; 11.10 → 7 |
| 14 Cargo-like workflow | 14.1 → 2.5; 14.2 → 2.6; 14.3 → 2.7; 14.4 → 2.8; 14.5 → 4.3–4.5; 14.6 → 3.6; 14.7 → 3.7; 14.8 → done in the reorganisation |
| 15 Lockfile and UX | 15.1–15.2 → 2.9; 15.3 → 5.3; 15.4 → 5.5; 15.5 → 5.4; 15.6 → 5.6, 7.5 |
| 16 Toolchain and registry | 6 |
