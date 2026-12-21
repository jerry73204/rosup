# Registry overlay (Direction B)

Decision (2026-12-12): rosup takes direction **B** of
`registry-server-study.md`: the existing ROS services stay the registry,
and rosup adds a small **metadata overlay** for what they lack. This
document says which needs rosup sends to an existing service, which it
provides itself, and the single source of truth (SSOT) of every piece of
registry data.

Scope: Ubuntu hosts (see `toolchain.md`). Feature numbers (#n) refer to
the ranking in `registry-server-study.md`.

## Principles

1. **Redirect by default.** If a ROS service holds the data or does the
   job, rosup reads it or links to it. rosup never copies authoritative
   data into the overlay.
2. **Provide only metadata.** The overlay holds no artifacts (no source
   archives, no debs) and no accounts. One narrow exception, kept in a
   separate place: git mirrors of the release repositories hosted outside
   `ros2-gbp` (see "Source availability"). No tarballs, no binaries.
3. **No server to run.** The overlay is a git repository served as static
   files (like crates.io's index and RustSec's advisory-db). Maintenance is
   one scheduled job and pull-request review.
4. **Optional.** Without the overlay, rosup behaves as today
   (direction A). An unreachable overlay is a warning, never an error.
5. **Derived data is regenerable.** Every derived file the scheduled
   job writes can be deleted and rebuilt from its SSOT. The tag record is
   the one exception: it is append-only history the job collects, kept
   in its own directory. Curated data (written by people) is kept apart
   from both.
6. **Overlay never widens the registry.** It annotates
   `(distro, package, version)` triples that a ROS service knows about. It
   does not add packages, sources or versions.

## Architecture

Three parties, no server of ours:

```
 ROS services (upstream, SSOT)                rosup overlay (ours, static)
 ─────────────────────────────                ────────────────────────────
 ros/rosdistro (GitHub)                       rosup-index (git repository)
   distribution.yaml, rosdep/*.yaml             derived/keywords/
   └─ cache: repo.ros2.org/rosdistro_cache      recorded/tags/
 release repos (ros2-gbp/*, third party)        curated/yanks/
   release/... and debian/... tags              curated/advisories/
 packages.ros.org  (main; testing opt-in)     overlay CI (scheduled, daily)
 index.ros.org, docs.ros.org (links only)     maintainer pull requests
 bloom ─► rosdistro PR ─► ros_buildfarm       rosup-mirror (git organisation)
 Software Heritage (archive of git repos)       third-party release repos
          │                       ▲
          │  read only            │ read only (HTTPS, cached 24 h)
          ▼                       │
 ┌────────────────────────── rosup (client) ──────────────────────────┐
 │ resolver: plan / missing / execute     lockfile (rosup.lock)       │
 │ source store  <cache>/git, <cache>/src  (pinned by commit)         │
 │ artifact cache <cache>/install/<distro>/<pkg>/<hash>               │
 │ index cache   <cache>/index          overlay cache <cache>/overlay │
 │ commands: build, resolve, search, audit, publish, package, distro  │
 └────────────────────────────────────────────────────────────────────┘
          │ apt (signature-checked)        │ git (HTTPS), in order:
          ▼                                ▼ release repo, source store,
   /opt/ros/<distro> + system packages       rosup-mirror, Software Heritage
```

`<cache>` is `$ROSUP_CACHE_DIR`, else `~/.cache/rosup`. rosup writes to no
ROS service; only `rosup publish` (through bloom) does, under the
maintainer's own credentials. The overlay and the mirror are written
only by their CI job and by reviewed pull requests.

## Data flow

**1. Publishing (upstream, unchanged).**

```
author ─ rosup publish ─► preflight ─► bloom ─┬─► release repo: release/… and debian/… tags
                                              └─► rosdistro PR ─(merge)─► distribution.yaml
distribution.yaml ─► ros_buildfarm: source job (debian/… tag ─► .dsc)
                   ─► binary jobs ─► building ─► testing ─(manual sync, weeks)─► main
```

**2. Overlay generation (daily CI, ours).**

```
rosdistro cache ──► list of (distro, repository, release tag)
release repos ──git ls-remote──► tag ─► commit ──append new──► recorded/tags/
package.xml at release tags ──<export><rosup><keyword>──► derived/keywords/
third-party release repos ──git fetch──► rosup-mirror ──push, never prune──►
new release tags ──Save Code Now──► Software Heritage
maintainer PR ──review──► curated/yanks/, curated/advisories/
```

**3. Resolve and build (client).**

```
rosup.toml + package.xml ─► resolver.plan()
   reads: rosdistro cache, rosdep, overlay (yanks), rosup.lock
   ├─ binary dep, version == apt's ─► apt install (rosdep)
   ├─ binary dep, locked version ≠ apt's ─┐
   └─ source dep ─────────────────────────┴─► git fetch release tag
         (release repo ─► source store ─► rosup-mirror ─► Software Heritage)
         ─► tag check (rosup.lock, recorded/tags/) ─► <cache>/src/<pkg>/<sha>
         ─► build into <cache>/install/<distro>/<pkg>/<hash>
         ─► .rosup/dep-prefixes
   ─► build workspace (colcon or native) ─► install/
   ─► write rosup.lock (tags, commits, binary versions)
```

**4. Query (client).**

```
rosup search ─► rosdistro cache + derived/keywords ─► results + index.ros.org / docs.ros.org links
rosup audit  ─► rosup.lock × curated/advisories   ─► findings (also a one-line notice in build)
```

## Redirect: what existing ROS services do

| Need | Service (SSOT) | How rosup uses it |
|---|---|---|
| Package index: name → source repo, release repo, released version (#1) | rosdistro (`ros/rosdistro`, `<distro>-cache.yaml.gz`) | Reads the cache (resolution step 6, `search`, `clone`, `tree`) |
| Dependencies of a version | `package.xml` at the release tag | Reads it from the checkout |
| Key → system package | rosdep YAML (`rosdistro/rosdep/*.yaml`) | Runs rosdep |
| Current binaries (#2) | packages.ros.org | apt, via rosdep |
| Old versions (#8) | release repo tag `release/<distro>/<pkg>/<version>` | built from source into the artifact cache (see "Old versions" below) |
| Exact source of a version (#3) | release repo tag `release/<distro>/<pkg>/<version>` | git; `rosup.lock` pins the commit SHA |
| Publishing (#6) | bloom → rosdistro pull request → buildfarm | `rosup publish` runs bloom |
| Publish checks (#13) | rosdistro CI, buildfarm pre-release | `rosup publish` preflight runs earlier, locally |
| Package pages, README, dependants (#9) | index.ros.org | `rosup search` prints the link |
| API documentation (#10) | docs.ros.org/en/<distro>/p/<pkg> | printed link |
| Maintainers and ownership (#12) | `package.xml` `<maintainer>` + release repo permissions | read from `package.xml` |
| Naming policy (#14) | REP-144, rosdistro reviewers | documented, not enforced |
| Distro list and end-of-life (`rosup distro`) | rosdistro `index-v4.yaml` | already used |
| Announcements | ROS Discourse | none |

snapshots.ros.org is **not** on this list. Checked on 2026-12-12, it
takes dated snapshots only of long-term-support distros (humble, jazzy,
lyrical), with gaps of up to five months; kilted and rolling have none and
ended short-term distros (iron, galactic) have only a `final/` copy. Each
snapshot holds one binary version per package and no source packages, so
a version released between two syncs is in no snapshot. rosup does not
depend on it. A user can still add a snapshot as an ordinary apt source;
rosup treats it like any other apt repository.

rosup adds no copy of any of these. Where a service is slow (publish
latency) or missing a feature, the overlay does not replace it; it is
direction C's job.

## Provide: the overlay

| Need | Data | SSOT | Kind | Written by |
|---|---|---|---|---|
| Detect moved or deleted release tags (#8, #3) | `(distro, repository, release tag)` → commit SHA first seen | the release repo (the record is a witness, not the source) | **Recorded** (append-only) | scheduled job |
| Source availability when a third-party release repo disappears (#3) | git mirror of each release repo outside `ros2-gbp`; Software Heritage archive requests | the release repo (the mirror is a copy) | **Mirror** (never pruned) | scheduled job |
| Yank (#11) | `(distro, package, version)` → reason, date | **overlay** (`curated/yanks/`) | Curated | pull request by a package maintainer, reviewed |
| Security advisories (#16) | OSV records: id, affected packages and versions, fix, description | **overlay** (`curated/advisories/`) for ROS-specific ones; GitHub Advisory Database (GHSA) for advisories already filed on a release or source repository | Curated (OSV format) + imported | pull request, reviewed; GHSA import by the job |
| Keywords and categories (#18) | `package → keywords, categories` | `package.xml` `<export><rosup><keyword>…` at the release tag | **Derived** | scheduled job |
| Reverse dependencies (#19) | not stored | rosdistro + `package.xml` | computed by rosup on demand | — |
| Download statistics (#15) | **not provided** | — | — | — |

Not provided in direction B: self-service publishing, owners and tokens,
trusted publishing (#6, #12, #17: direction C), download statistics (#15:
it needs a live endpoint and a privacy policy, which a static overlay
cannot give).

Keywords live in `package.xml` because the package author owns them and
they version with the source; the overlay only indexes the released ones,
so search works without checkouts. The `<export>` element is free-form in
REP-149, so no tool breaks on the new tag.

## SSOT summary

Every piece of registry data has exactly one home:

| Data | SSOT | Copies (regenerable unless noted) |
|---|---|---|
| Package identity, source and release repos, released version | rosdistro `distribution.yaml` | rosdistro cache, rosup's local cache |
| Dependencies, maintainers, license, build type, keywords | `package.xml` at the release tag | overlay keyword index |
| Released source, every version | release repo tag | rosup source cache (`<cache>/src`), pinned by SHA in `rosup.lock`; overlay `recorded/tags/` keeps the SHA each tag first pointed to (append-only, not regenerable); `rosup-mirror` for third-party release repos and Software Heritage (not regenerable once upstream is gone) |
| Binaries, current version only | packages.ros.org (`testing` repository for pre-sync builds) | apt cache |
| Binaries of older versions | none: built from the release tag | rosup artifact cache (`<cache>/install`) |
| Key → system package | rosdep YAML | rosdep cache |
| Yanks | overlay `curated/yanks/` | rosup's local overlay cache |
| Advisories | overlay `curated/advisories/` (OSV), GHSA for repository advisories | rosup's local overlay cache |
| A project's dependency choices | `rosup.toml` + `package.xml` | — |
| A project's resolved versions | `rosup.lock` (derived from the above at resolve time) | — |

## Overlay repository

```
rosup-index/
  config.toml                        # schema version, mirror URL pattern
  derived/                           # written only by the job; regenerable
    keywords/<distro>.toml           # package → keywords, categories
    advisories/GHSA-*.json           # imported GitHub advisories (OSV)
  recorded/                          # written only by the job; append-only
    tags/<distro>/<repository>.toml  # release tag → first-seen commit
    swh-pending.txt                  # Software Heritage requests not yet sent
  curated/                           # written by people through pull requests
    yanks/<distro>/<pkg>.toml
    advisories/ROS-YYYY-NNNN.json    # OSV format
```

The skeleton, with its README, contribution guide
(`index-template/CONTRIBUTING.md`: yanks, advisories, takedowns), security
contact and GitHub Actions workflows, is `index-template/` in the rosup
repository;
the jobs are the `rosup-index` tool (`crates/rosup-index`):

| Command | Job |
|---|---|
| `rosup-index keywords` | `derived/keywords/` from the released `package.xml`s in the rosdistro cache |
| `rosup-index tags` | `git ls-remote` of every release repository (8 in parallel, retried twice); appends new tags to `recorded/tags/` |
| `rosup-index advisories` | GitHub repository advisories (fetched by the workflow with `gh api`) → OSV in `derived/advisories/` |
| `rosup-index check-yank` | the yank authority rule, from the author's verified emails and push permission |
| `rosup-index mirror` | third-party release repositories: seeded from the mirror itself (the runner starts empty), fetched from upstream, changed refs pushed in batches of 200, never deleted; moved tags kept as `refs/rosup/moved/<tag>/<date>` |
| `rosup-index archive` | Software Heritage "Save Code Now" for repositories with new tags, each once; stops at the first rate limit (429) and queues the rest in `recorded/swh-pending.txt` for the next run; the `archive` workflow drains the queue in one long run (send until rate limited, wait an hour, repeat, up to about five hours), because GitHub's hourly schedules can be hours late; both jobs replay their queue changes on the latest `main` (`.github/scripts/commit-queue.sh`) so they can run concurrently |
| `rosup-index repos`, `release-url` | listings the workflows use |

```toml
# recorded/tags/jazzy/rclcpp.toml
url = "https://github.com/ros2-gbp/rclcpp-release.git"
[tags]
"release/jazzy/rclcpp/28.1.23-1" = { commit = "<sha>", seen = "2026-11-03" }
"release/jazzy/rclcpp/28.1.24-1" = { commit = "<sha>", seen = "2026-12-04" }

# curated/yanks/humble/foo_driver.toml
[[yank]]
version = "1.4.0"
reason = "Writes an invalid calibration file; fixed in 1.4.1"
date = "2026-12-01"

```

```json
// curated/advisories/ROS-2026-0001.json (OSV schema; ecosystem "ROS")
{
  "schema_version": "1.6.0",
  "id": "ROS-2026-0001",
  "summary": "Unauthenticated parameter writes",
  "affected": [{
    "package": { "ecosystem": "ROS:humble", "name": "foo_bridge" },
    "ranges": [{ "type": "ECOSYSTEM", "events": [{ "introduced": "0" }, { "fixed": "2.3.1" }] }]
  }],
  "references": [{ "type": "ADVISORY", "url": "https://github.com/acme/foo_bridge/security/advisories/..." }]
}
```

OSV is the format OSV.dev and the GitHub Advisory Database use, so the
feed can later be submitted to OSV.dev and read by existing scanners.

Served as plain files (any static host or raw git); rosup fetches only the
files it needs and caches them like the rosdistro cache (24 h, usable
offline).

### Maintenance

| Task | Frequency | Effort |
|---|---|---|
| Regenerate `derived/`; append new release tags to `recorded/` | daily, scheduled CI (rosdistro changes daily; `git ls-remote` per release repo) | none unless the job fails |
| Mirror third-party release repos; request Software Heritage archiving of new release tags | daily, same job (minutes; the repository list comes from `distribution.yaml`) | none unless the job fails |
| Takedown requests for mirrored code | rare | remove the mirror repository; rosup falls back to Software Heritage |
| Review yank pull requests | on demand | CI checks the author is a maintainer in `package.xml` **and** has authored commits in the release repo (the public evidence of push access: GitHub shows collaborator permissions only to collaborators); a person merges |
| Review advisory pull requests | on demand | as in RustSec: confirm the issue, versions, fix |
| Import GHSA advisories for release and source repositories | daily, same job | none unless the job fails |
| Hosting | — | static files and git repositories; no database, no accounts |

If the overlay is abandoned, deleting it loses yanks, advisories, the
tag history and the mirror (Software Heritage keeps its copies); keywords are rebuilt from `package.xml`, and builds keep
working because `rosup.lock` pins commits.

## rosup behaviour

- **Config.** `[resolve] registry-overlay = "<git URL or path>"` or
  `registry-overlay = false` (named apart from the ament `overlays`), then
  `ROSUP_REGISTRY_OVERLAY`, then the public overlay. The public overlay,
  `https://github.com/rosup-index/index.git` (`registry::fetch::
  DEFAULT_LOCATION`), is on by default. The first fetch takes about 3 s
  (a 4 MB shallow clone, 28 MB on disk, measured 2026-12-20); a refresh,
  at most once a day, under 1 s. A git overlay is shallow-cloned
  into `<cache>/registry-overlay/<hash>` and refreshed after 24 hours; a
  local directory is read in place; failures are one warning. The overlay
  is static files with no tracking; a fetch reveals only the client's
  address to the host. An organisation can host its own overlay with the
  same layout for private packages; it replaces the default, it does not
  stack.
- **Old versions** (`--locked`): packages.ros.org keeps only the current
  version of each package. `rosup.lock` records the rosdistro release
  version of every ROS binary dep (what packages.ros.org shipped at
  resolve time). When a locked binary dependency's version is no longer
  the one rosdistro ships, rosup builds that version from its
  release tag into the artifact cache (resolution step 6 with the locked
  tag), exactly as the buildfarm would: the release tag holds the
  upstream source plus bloom's patches. The binary stays the default
  whenever its version matches.
- **Mixed versions:** apt's binaries are built against apt's current
  versions, so an old version built from source can break their ABI.
  When rosup builds a package from an old release tag, every ROS package
  between a planned binary dep and it (found through the released
  `package.xml`s in the rosdistro cache) is built from its release tag as
  well, never taken from apt. If one has no release, rosup fails and
  lists the packages instead of mixing silently.
- **Tag check:** when rosup fetches a release tag, it compares the commit
  with `rosup.lock` and with `recorded/tags/`. A different commit is an
  error by default, naming both (`--allow-moved-tag` to accept). The
  check sees what the bare clone holds: a tag already fetched is not
  re-fetched for a locked commit, so a move is caught on the next clone
  (for example on CI or a new machine).
- **Source fetch order:** rosup's source store (`<cache>/git` keeps every
  clone it used, so nothing is fetched when the commit is there), then
  the release repo, then the mirror (address pattern in the overlay's
  `config.toml`), then Software Heritage (pinned commits only; a last resort, about
  10–30 s). For Software Heritage rosup restores the single commit: the
  vault's `flat` tarball of the commit's directory, written as a git tree
  that must hash to that directory, then the raw commit object
  (`/raw/swh:1:rev:<sha>/`) that must hash to `<sha>`, its parents marked
  shallow. The vault's whole-history `git-bare` export is not usable:
  every bloom release repository starts its orphan branches with an
  empty-tree commit, and the archive refuses to export the empty tree
  (`MaskedObjectException`, checked 2026-12-20). After a fallback clone,
  `origin` points at the upstream again, and each mirror is registered as
  an extra promisor remote: rosup's clones are blobless, and file contents
  fetched later at checkout come from the mirror when the upstream is
  gone. An organisation's own mirror is a `[resolve.overrides]` entry. Git commit hashes verify the content, so no fallback
  can substitute different code for a locked commit.
- **Yanks:** a new resolution that would pick a yanked version fails with
  the reason (`--allow-yanked` to accept); an existing lock entry for a
  yanked version keeps working with a warning.
- **Advisories:** `rosup audit` checks `rosup.lock` against the overlay's
  OSV records and the imported GHSA ones; `rosup build` prints a one-line notice when an advisory
  matches.
- **Search:** `rosup search` also matches keywords and prints the
  index.ros.org and docs.ros.org links.

## Service status

Only services that are maintained and get recent updates are on the
redirect list. Checked 2026-12-12:

| Service | Latest activity | Used |
|---|---|---|
| rosdistro (`distribution.yaml`, rosdep YAML) | commit 2026-12-11 | yes |
| rosdistro cache (`repo.ros2.org/rosdistro_cache`) | regenerated daily, all five distros | yes |
| packages.ros.org main | sync 2026-12-04 (humble, jazzy, kilted, lyrical, rolling) | yes |
| `testing` (ros-shadow-fixed) | 2026-12-10 | opt-in |
| release repo tags (`ros2-gbp`, 1006 repositories, plus third party) | old version tags kept (29 jazzy tags of `rclcpp-release`) | yes, SSOT of old versions |
| bloom | commit 2026-12-10, 0.14.4 | yes |
| rosdep (tool) | commit 2026-09-11; its data lives in rosdistro | yes |
| index.ros.org | current (`rclcpp` 28.1.24) | links |
| docs.ros.org | current (`rclcpp` 28.1.24) | links |
| `ros2/ros2` binary archives | release-humble-20260914, release-lyrical-20260807 | yes (`rosup distro`) |
| ros_buildfarm / build.ros2.org | commit 2026-12-11 | reference |
| Software Heritage | visits about monthly (`rclcpp-release` 2026-11-18); some release repos never visited; Save Code Now on request | yes, last-resort source archive |
| snapshots.ros.org | long-term-support distros only, months apart, binaries only | **no** |
| RoboStack (conda) | active (Oct–Nov 2026) | no; candidate beyond Ubuntu |

Release repositories outside `ros2-gbp` can disappear; see "Source
availability".

## Source availability

A release repository holds the full upstream source of every released
version (bloom imports it), so source availability is release-repository
availability. Repositories in `ros2-gbp` are run by Open Robotics and are
trusted like packages.ros.org. Repositories elsewhere belong to third
parties who can delete them or move tags.

Measured on 2026-12-14 from `distribution.yaml` (release repositories with
a released version):

| Distro | In `ros2-gbp` | Third party (packages) |
|---|---|---|
| humble | 718 | 114 (339), 3 of them on Bitbucket |
| jazzy | 714 | 104 (345) |
| kilted | 618 | 38 (150) |
| lyrical | 618 | 41 (166) |
| rolling | 601 | 0 |

983 distinct release repositories, 148 of them third party; all 148 were
reachable. Software Heritage held 24 of the 117 third-party ones it could
be asked about (rate limited for the rest). Rolling is all `ros2-gbp`, so
the third-party share falls with each new distro, but humble and jazzy
keep about a hundred each until end of life.

Size as full git mirrors (GitHub's figures, partly extrapolated): about
1.3 GiB for the 148 third-party repositories (largest:
`clearpath_simulator-release` 290 MiB, `depthai-ros-release` 103 MiB);
about 7.5 GiB for all 983. Git shares unchanged files between versions,
so growth is a few hundred MiB a year. For comparison, separate source
tarballs of only the current versions of the five distros are 13.8 GiB
(8.2 GiB without packages over 50 MB), growing up to 20 GiB a year; that
is why the mirror is git, not tarballs.

**The mirror.** A daily job:

1. lists release repositories outside `ros2-gbp` from every active
   `distribution.yaml`;
2. `git fetch`es each and `git push --mirror`s it into `rosup-mirror`
   (a GitHub organisation; any git host works) as `<host>--<org>--<repo>`;
3. never deletes: a tag that upstream moved or deleted keeps its old
   commit as `refs/rosup/moved/<tag>/<date>`;
4. asks Software Heritage to archive every repository with a new release
   tag (Save Code Now), an independent copy off GitHub.

Repositories that leave the list (moved into `ros2-gbp`, distro end of
life) stay mirrored and frozen. Cost: free public hosting and CI minutes;
a takedown contact is the only obligation. Mirroring `ros2-gbp` too
(about 7.5 GiB in all) is a configuration switch, if independence from
Open Robotics is wanted.

**Upstream route.** `rosup publish` suggests moving a third-party release
repository into `ros2-gbp`, which shrinks the mirror where ROS itself
owns the fix.

## How the ROS buildfarm makes binaries

Checked against `ros_buildfarm` (2026-12-11):

1. bloom pushes `release/<distro>/<pkg>/<version>` and
   `debian/ros-<distro>-<pkg>_<version>_<ubuntu>` tags to the release
   repository and opens a rosdistro pull request with the new version.
2. The source job reads the version from rosdistro, shallow-clones the
   release repository at the `debian/…` tag, reuses an existing
   `.orig.tar.gz` from the apt repository if there is one, else runs
   `gbp buildpackage -S` (Cargo crates are vendored into
   `debian/vendor`).
3. Binary jobs build each architecture from that source package into the
   `building` repository; a sync moves it to `testing`
   (ros-shadow-fixed), and a manual sync, every few weeks, to `main`
   (packages.ros.org).
4. All three repositories keep the binary and source package of the
   current version only.

So the release repository tags are the only place every released version
survives, which is why rosup treats them as the source of truth for old
versions.

## Transport

packages.ros.org and snapshots.ros.org serve HTTPS with their hosts'
certificates (OSUOSL, CloudFront), so only plain HTTP works there; apt's
signature check on `InRelease` with the ROS key is what protects them.
rosup does not download from them itself: apt does. If rosup ever reads
their indexes directly, it must verify the signed `InRelease` file
first. The rosdistro cache (`repo.ros2.org`), GitHub and the overlay are
fetched over HTTPS.

## Decisions

Decided 2026-12-14:

| Question | Decision |
|---|---|
| Old version built from source next to newer apt binaries | Rebuild every locked dependant from source; fail with a list rather than mix |
| Own advisory database or existing ones | OSV format for our ROS feed (`ROS-YYYY-NNNN`); import GHSA for repository advisories; no own scheme |
| Keyword tag | `<export><rosup><keyword>` now; propose a neutral tag in a REP if authors adopt it |
| Who may yank | A `package.xml` maintainer who has pushed to the release repository (authored commits there), checked by CI |
| Overlay default | On by default; `registry-overlay = false` turns it off |
| Moved release tag | Error by default; `--allow-moved-tag` accepts |
| Mirror scope | Third-party release repositories only; `ros2-gbp` relies on Software Heritage as its second copy |

Decided 2026-12-19: two GitHub organisations, `rosup-index` (the overlay
repository `rosup-index/index`) and `rosup-mirror` (the mirrors), kept
apart so the mirror job's administration rights never reach the overlay.
The daily job authenticates as one GitHub App (`rosup-index-bot`;
permissions Contents, Administration and Workflows read and write, the
last because mirrored repositories contain workflow files; secrets
`APP_ID`, `APP_PRIVATE_KEY`; optional `SWH_TOKEN`) installed on all of
`rosup-mirror` and on `rosup-index/index`, where it bypasses the `main`
ruleset. Takedown and security reports go through private vulnerability
reporting on `rosup-index/index`. `DEFAULT_LOCATION` points at
`rosup-index/index` since its first daily run (2026-12-20). App tokens last one hour, so the workflow makes each
right before its step and commits the metadata before the mirror step.

## Implementation

Phase 6.7 (`docs/dev/phases/6-toolchain-and-registry.md`): the client in
`crates/rosup-core/src/registry/` (overlay, OSV, checks, fetch) and
`resolver/fallback.rs`; the jobs in `crates/rosup-index`; the overlay
skeleton in `index-template/`.

## Path to direction C

The overlay keeps rosdistro formats untouched, so direction C (our own
rosdistro-format index plus an apt repository and a publish bot) can be
added later as a separate index without changing the overlay or its SSOT
rules: the overlay would annotate that index's packages the same way.
