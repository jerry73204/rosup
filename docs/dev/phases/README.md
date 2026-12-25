# Phases

Work items grouped by topic. Each phase doc has a **Done** part (what exists,
condensed) and an **Open** part (checkbox work items). The roadmap below
orders the open items across phases.

| Phase | Topic | Status |
|---|---|---|
| [1](1-project-and-manifest.md) | Project and manifest: config, discovery, `package.xml`, init/add/remove, members, excludes | Done |
| [2](2-dependency-resolution.md) | Dependency resolution: resolver, source checkouts, `.repos`, binary installs, release tags, version constraints, source cache, lockfile | Done |
| [3](3-build.md) | Build and test: native engine (default) with colcon fallback, plugins, profiles, artifact cache | Done |
| [4](4-environment-and-run.md) | Environment, run, launch: overlays, base distro, `env`/`shell` | Done |
| [5](5-cli-ux.md) | CLI discovery and ergonomics: search, clone, tree, list, completions | Done |
| [6](6-toolchain-and-registry.md) | Toolchain and registry: `rosup distro`, private rosdep keys, publish, private debs, metadata overlay | Done |
| [7](7-testing.md) | Testing: harness, edge cases, native compatibility suite | Done |
| [8](8-repositories.md) | Repositories: several package sources with priority, scope, pins, shadowing | Done |
| [9](9-real-world.md) | Real-world fixes: findings from Autoware, AutoSDV, a golf-cart stack and nav2 | Done |
| [10](10-platforms.md) | Platforms beyond Ubuntu: RHEL/Fedora via dnf, `distro install --source` for hosts without binaries | 10.1–10.3 done |
| [11](11-reproducible-locks.md) | Reproducible locks: per-platform sections, snapshot replay; shared cache deferred | 11.1–11.3 done |
| [12](12-repos-files.md) | `.repos` repositories at scale: fast discovery, dependencies, one checkout per repository, pinned files | Done |

## Roadmap

Open items in suggested order. Items on the same line are independent.

1. 11.5 ROS Central Registry checksums (optional).
2. 11.4 shared artifact cache: deferred until a supply-chain design exists.
3. 10.4–10.6 (later): projects without a base, `.rpm`, CI containers,
   conda.

Decided 2026-12-14:

1. Native engine is the default, with a per-package colcon fallback
   (3.8, done).
2. Support beyond Ubuntu stays future work (superseded 2026-12-23 by
   phase 10).

Decided 2026-12-19: the overlay lives at `rosup-index/index`, mirrors in the
`rosup-mirror` organisation (6.6).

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
