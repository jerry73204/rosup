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
   archives, no debs) and no accounts.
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
| Yank (#11) | `(distro, package, version)` → reason, date | **overlay** (`curated/yanks/`) | Curated | pull request by a package maintainer, reviewed |
| Security advisories (#16) | advisory: id, packages, affected and fixed versions, description | **overlay** (`curated/advisories/`) | Curated | pull request, reviewed |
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

| Data | SSOT | Copies (all regenerable) |
|---|---|---|
| Package identity, source and release repos, released version | rosdistro `distribution.yaml` | rosdistro cache, rosup's local cache |
| Dependencies, maintainers, license, build type, keywords | `package.xml` at the release tag | overlay keyword index |
| Released source, every version | release repo tag | rosup source cache (`<cache>/src`), pinned by SHA in `rosup.lock`; overlay `recorded/tags/` keeps the SHA each tag first pointed to |
| Binaries, current version only | packages.ros.org (`testing` repository for pre-sync builds) | apt cache |
| Binaries of older versions | none: built from the release tag | rosup artifact cache (`<cache>/install`) |
| Key → system package | rosdep YAML | rosdep cache |
| Yanks | overlay `curated/yanks/` | rosup's local overlay cache |
| Advisories | overlay `curated/advisories/` | rosup's local overlay cache |
| A project's dependency choices | `rosup.toml` + `package.xml` | — |
| A project's resolved versions | `rosup.lock` (derived from the above at resolve time) | — |

## Overlay repository

```
rosup-index/
  config.toml                        # schema version, generation time
  derived/                           # written only by the job; regenerable
    keywords/<distro>.toml           # package → keywords, categories
  recorded/                          # written only by the job; append-only
    tags/<distro>/<repository>.toml  # release tag → first-seen commit
  curated/                           # written by people through pull requests
    yanks/<distro>/<pkg>.toml
    advisories/ROSSEC-YYYY-NNNN.toml
```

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

# curated/advisories/ROSSEC-2026-0001.toml
id = "ROSSEC-2026-0001"
packages = [{ distro = "humble", name = "foo_bridge", affected = "<2.3.1", fixed = "2.3.1" }]
summary = "Unauthenticated parameter writes"
url = "https://github.com/acme/foo_bridge/security/advisories/..."
```

Served as plain files (any static host or raw git); rosup fetches only the
files it needs and caches them like the rosdistro cache (24 h, usable
offline).

### Maintenance

| Task | Frequency | Effort |
|---|---|---|
| Regenerate `derived/`; append new release tags to `recorded/` | daily, scheduled CI (rosdistro changes daily; `git ls-remote` per release repo) | none unless the job fails |
| Review yank pull requests | on demand | check the author is a maintainer in `package.xml` or has push access to the release repo |
| Review advisory pull requests | on demand | as in RustSec: confirm the issue, versions, fix |
| Hosting | — | static files; no database, no accounts, no artifacts |

If the overlay is abandoned, deleting it loses yanks, advisories and the
tag history; keywords are rebuilt from `package.xml`, and builds keep
working because `rosup.lock` pins commits.

## rosup behaviour

- **Config.** `[resolve] overlay = "<url>"` (default: the rosup overlay)
  or `overlay = false`. An organisation can host its own overlay with the
  same layout for private packages; it replaces the default, it does not
  stack.
- **Old versions** (`--locked`): packages.ros.org keeps only the current
  version of each package. When a locked binary dependency's version is
  no longer the one apt offers, rosup builds that version from its
  release tag into the artifact cache (resolution step 6 with the locked
  tag), exactly as the buildfarm would: the release tag holds the
  upstream source plus bloom's patches. The binary stays the default
  whenever its version matches.
- **Tag check:** when rosup fetches a release tag, it compares the commit
  with `rosup.lock` and with `recorded/tags/`. A different commit is an
  error naming both (`--allow-moved-tag` to accept); a deleted tag is
  reported with the recorded commit so a mirror can supply it.
- **Yanks:** a new resolution that would pick a yanked version fails with
  the reason (`--allow-yanked` to accept); an existing lock entry for a
  yanked version keeps working with a warning.
- **Advisories:** `rosup audit` checks `rosup.lock` against the
  advisories; `rosup build` prints a one-line notice when an advisory
  matches.
- **Search:** `rosup search` also matches keywords and prints the
  index.ros.org and docs.ros.org links.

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

## Path to direction C

The overlay keeps rosdistro formats untouched, so direction C (our own
rosdistro-format index plus an apt repository and a publish bot) can be
added later as a separate index without changing the overlay or its SSOT
rules: the overlay would annotate that index's packages the same way.
