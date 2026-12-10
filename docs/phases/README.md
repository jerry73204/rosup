# Phases

Work items grouped by topic. Each phase doc has a **Done** part (what exists,
condensed) and an **Open** part (checkbox work items). The roadmap below
orders the open items across phases.

| Phase | Topic | Status |
|---|---|---|
| [1](1-project-and-manifest.md) | Project and manifest: config, discovery, `package.xml`, init/add/remove, members, excludes | Done |
| [2](2-dependency-resolution.md) | Dependency resolution: resolver, source checkouts, `.repos`, binary installs, release tags, version constraints, source cache, lockfile | In progress |
| [3](3-build.md) | Build and test: colcon pipeline, native engine, plugins, profiles, artifact cache | In progress |
| [4](4-environment-and-run.md) | Environment, run, launch: overlays, base distro, `env`/`shell` | In progress |
| [5](5-cli-ux.md) | CLI discovery and ergonomics: search, clone, tree, list, completions | In progress |
| [6](6-toolchain-and-registry.md) | Toolchain and registry: `rosup distro`, private rosdep keys, publish, private debs | Planned |
| [7](7-testing.md) | Testing: harness, edge cases, native compatibility suite | In progress |

## Roadmap

Open items in suggested order. Items on the same line are independent.

1. ~~**2.6** release tags and index location~~ · ~~**2.7** version constraints~~ (done)
2. ~~**2.8** shared source cache~~ (done) · **4.3** base distro and environment layers
   · **4.4** `env` / `shell`
3. **3.6** build profiles · **4.5** `run` / `launch` on the shared environment
4. **3.3** PyO3 bridge · **3.4** subprocess plugins · **3.5** native engine
   in `rosup build` · **7.3** compatibility suite · **7.4** smoke tests
5. **3.7** shared artifact cache (needs 2.8 and 3.5)
6. ~~**2.9** lockfile~~ (done)
7. **5.3** `tree` / `list` · **5.4** package-scoped commands · **5.5** dynamic
   completions · **5.6**, **7.5** small items
8. **6.x** toolchain and registry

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
