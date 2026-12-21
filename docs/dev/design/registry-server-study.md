# Registry server study: a crates.io experience for ROS 2

Question: which crates.io features does rosup need, which do existing ROS
services already provide, and what would we have to host ourselves?

Scope: Ubuntu hosts only (decided 2026-12-11). Other Linux distributions,
macOS and Windows are future work and are not weighed below.

Status of each ROS service was checked on 2026-12-11 (snapshots.ros.org
listing, index.ros.org package pages, docs.ros.org package docs, the
packages.ros.org `Packages` index).

## The existing ROS services

| Service | What it is | crates.io counterpart |
|---|---|---|
| rosdistro (`ros/rosdistro`, index-v4, distribution caches) | per-distro list of repositories: source URL/branch, release repo, released version | index |
| bloom + release repos (`ros2-gbp/*-release`) | release tooling; release tags per package and distro | `cargo publish`, `.crate` files |
| ROS buildfarm (build.ros2.org) | builds every released package into debs for every Tier-1 platform | (none; docs.rs is the closest) |
| packages.ros.org (`ros2`, `ros2-testing`) | signed apt repositories; `main` holds only the **latest** version of each package | static.crates.io downloads |
| snapshots.ros.org | a frozen copy of the apt repo per sync, about monthly (`humble/2026-11-16/`) | old versions |
| rosdep (`rosdistro/rosdep/*.yaml`) | key → system package mapping | (none needed in Cargo) |
| index.ros.org | package and repository pages, search, README, dependencies and dependants | crates.io website |
| docs.ros.org/en/<d>/p/<pkg> | API docs built by rosdoc2 on the buildfarm | docs.rs |
| ROS Discourse, REP process | announcements, policy | (blog, RFCs) |

## Features ranked

Rank is how much a feature contributes to "works like Cargo" for a rosup
user, highest first. Status: **Full** (works today, rosup uses it),
**Partial** (exists with a real gap), **None** (no ROS service does it).
"Host?" is what we would have to run to close the gap on Ubuntu.

### Tier 1 — without these it is not a package manager

| # | Feature | ROS status | Gap | Host? | rosup today |
|---|---|---|---|---|---|
| 1 | **Index lookup**: name → source, versions, deps | Full (rosdistro cache) | One version per distro; deps not in the index (read from `package.xml` after checkout) | No | Uses it (resolution step 6, `search`, `tree`) |
| 2 | **Fast binary install** of released packages | Full on Ubuntu (packages.ros.org) | Only the latest version in `main` | No | Uses it via rosdep + apt |
| 3 | **Source fetch at an exact released version** | Full (release repo tags `release/<d>/<pkg>/<ver>`) | Tags live in git, no checksum in the index | No | Uses it; `rosup.lock` pins the commit SHA |
| 4 | **Dependency resolution** with version requirements | Partial (REP-140 constraints exist; one version per distro, so nothing to choose from) | No multi-version choice | No — a distro is a curated set, by design | Checks constraints, reports violations |
| 5 | **Private / alternative registries** | Full but heavy (fork rosdistro + `ROSDISTRO_INDEX_URL`; private apt; custom rosdep keys) | Each piece set up by hand; a private buildfarm is a large deployment | Optional (tooling, not a server) | Index, `rosdep-sources`, `rosup package` done |
| 6 | **Publish** a new release | Partial (bloom-release → rosdistro PR → human review → buildfarm → sync) | Latency: review in days, debs in `ros2-testing` within about a day, `main` at the next sync (weeks). Needs maintainer access to the release repo | **Yes, for self-service** | `rosup publish` drives bloom |
| 7 | **Search** | Full (index.ros.org, rosdistro cache) | Search by name only from the CLI; no keywords or categories | No | `rosup search` (name substring) |

### Tier 2 — expected by Cargo users

| # | Feature | ROS status | Gap | Host? | rosup today |
|---|---|---|---|---|---|
| 8 | **Reproducible installs of old versions** (lockfile replay) | Partial (snapshots.ros.org per sync, monthly) | Versions between syncs and `ros2-testing` builds are lost; snapshots are not indexed by package version | Maybe: a version → snapshot map (metadata only) | Lock pins source commits; binary versions recorded but not replayable |
| 9 | **Package pages**: README, versions, deps, dependants, license, repo | Full (index.ros.org) | No version history; no rosup-specific info | No | Links could be printed by `search` |
| 10 | **Hosted API docs** | Full for released packages (docs.ros.org/en/<d>/p/<pkg>, rosdoc2) | Only packages with docs jobs; nothing for private packages | No (private: run rosdoc2 in CI) | None |
| 11 | **Yank** (stop new users without breaking locks) | None (remove or revert in rosdistro; old debs vanish from `main`) | No yank flag | Yes, if needed: a yank list in our metadata | None |
| 12 | **Ownership and access control** | Partial (GitHub permissions on release repo; maintainers in `package.xml`; rosdistro reviewers) | No per-package owners, no API tokens | Only with self-service publish (#6) | None |
| 13 | **Publish-time checks** (manifest valid, version bump, builds) | Partial (rosdistro PR CI; buildfarm pre-release jobs) | Checks run after the PR, not before | No | `rosup publish` preflight |
| 14 | **Name policy / squatting** | Partial (REP-144 naming; reviewers) | Human-only | No | Documented in `registry.md` |

### Tier 3 — nice to have

| # | Feature | ROS status | Gap | Host? |
|---|---|---|---|---|
| 15 | **Download statistics** per package | None (only the yearly aggregate ROS metrics report) | No per-package numbers | Yes (opt-in rosup telemetry, or apt mirror logs) |
| 16 | **Security advisories** (RustSec / `cargo audit`) | None ROS-specific (Ubuntu USNs cover system deps) | No advisory DB for ROS packages | Yes (a git repo of advisories is enough) |
| 17 | **Trusted publishing** (CI publishes without a personal token) | None | — | Only with self-service publish |
| 18 | **Keywords, categories, badges** | None (`package.xml` has no keywords) | — | Yes, small metadata service |
| 19 | **Reverse-dependency queries from the CLI** | Partial (index.ros.org pages only) | No API | No — computable from the rosdistro cache plus `package.xml` files |

## What must be hosted by us

Nothing in Tier 1 needs a server of ours, except **fast self-service
publishing (#6)**. Everything else that needs hosting is Tier 2–3, and
all of it is metadata, not artifacts:

| Need | Smallest hosted thing that closes it |
|---|---|
| Self-service publish in minutes (#6), ownership (#12), trusted publishing (#17) | Our own rosdistro-format index with an auto-merge bot, plus a build service that turns releases into debs in our own apt repository. This is a buildfarm-lite (`rosup package` per release, run in CI), not a new format |
| Old-version replay (#8) | A small index mapping `<pkg>/<version>` to the snapshot or apt repository that holds the deb |
| Yank (#11), keywords (#18) | A metadata overlay keyed by `(distro, package, version)` |
| Download stats (#15) | Opt-in counter endpoint, or logs of our apt mirror |
| Advisories (#16) | A git repository of advisory files, read by a `rosup audit` command |

Artifact storage stays with what exists: git hosts for source (commit SHA
in `rosup.lock` gives integrity), packages.ros.org and snapshots.ros.org
for public debs, an ordinary apt repository for our own debs.

## Directions

**A. Existing services only (current state).** No hosting. Tier 1 is
covered except publish latency; Tier 2 partly (pages, docs); Tier 3 not at
all. Publishing a package for others still takes the rosdistro review and
the next sync.

**B. A. plus a metadata overlay.** One small read-mostly service (or a
static git-hosted index like crates.io's sparse index) that adds what ROS
lacks without taking over anything: version → snapshot map (#8), yank list
(#11), keywords (#18), advisories (#16), optional stats (#15). rosup reads
it next to the rosdistro cache. Low cost; no artifacts; no accounts.

**C. A community registry with self-service publish.** A rosdistro fork
we run as the default index on top of the public one, an auto-merge bot
with owner checks and tokens or trusted publishing (#6, #12, #17), and CI
that builds debs into our apt repository (Ubuntu only). This is the only
direction that gives "publish and others can install it in minutes".
Cost: accounts, abuse handling, build capacity, storage, and a second
namespace next to the public one (the shadowing policy in `registry.md`
applies).

**Update (2026-12-12):** snapshots.ros.org covers only long-term-support
distros, months apart, binaries only; #8 is met by building from release
tags instead of a snapshot map (`registry-overlay.md`).

**Decision (2026-12-12): B.** Design in `registry-overlay.md`.

A → B → C is incremental: each step keeps the formats of the previous one,
so B can ship without committing to C.
