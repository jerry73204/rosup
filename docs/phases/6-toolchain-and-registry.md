# Phase 6 — Toolchain and Registry

The rustup half of rosup (installing and selecting ROS distros) and the
registry half (private indexes, publishing, private binaries). Everything
builds on existing ROS 2 formats and services — rosdistro, bloom, rosdep,
apt — rather than a new server or index format.

Formerly phase 16. Design: `docs/design/toolchain.md`,
`docs/design/registry.md`.

---

## 6.1 Design docs — DONE

- [x] `docs/design/toolchain.md`: distro discovery order, install methods,
  OS/arch matrix, `ros-distro` as the `rust-toolchain.toml` analogue,
  default distro, removal, data directory.
- [x] `docs/design/registry.md`: rosdistro index as the registry, private
  registry = rosdistro fork + `ROSDISTRO_INDEX_URL`, publish via bloom,
  private rosdep keys, private apt repo, namespace policy.
- [x] `docs/design/architecture.md`: rosdistro-as-registry model; cache
  layout brought up to date.

## 6.2 `rosup distro` — DONE

**Files:** `crates/rosup-core/src/distro.rs`, `crates/rosup-cli/src/toolchain.rs`

- [x] `rosup distro list` — distros from `index.yaml` with
  `distribution_status` and install state; the index is cached for 24 h
  and refreshed with the distribution cache.
- [x] `rosup distro install <d>` via apt (`ros-<d>-ros-base`) after an
  `apt-cache policy` check; TTY prompt or `--yes`.
- [x] `rosup distro install <d> --archive` — newest matching archive of
  the `ros2/ros2` releases, unpacked to `<data>/distros/<d>/`; the error
  lists the platforms that have archives.
- [x] Base distro discovery checks the rosup-managed location after
  `/opt/ros/<d>`.
- [x] `rosup distro default [<d>]`, used by `rosup init` / `rosup new`
  after `--ros-distro` and `ROS_DISTRO`; the first install sets it.
- [x] `rosup distro remove <d>` for rosup-managed installs only.
- [x] End-of-life warning from the cached index in every command that
  builds the environment.

## 6.3 Private rosdep keys — DONE

**File:** `crates/rosup-core/src/resolver/rosdep_sources.rs`

- [x] `[resolve] rosdep-sources` — URLs or project-relative paths; rosdep
  runs with `ROSDEP_SOURCE_PATH` and `ROS_HOME` pointing at a rosup-managed
  sources directory (`<cache>/rosdep/<hash>/`), private lists first, system
  lists copied after.
- [x] Rule files cached per URL; `rosdep update` re-run when the set
  changes, after 24 h, or on `--refresh`. Checked with real rosdep: a
  private key resolves to its apt package.

## 6.4 `rosup publish` — DONE

**File:** `crates/rosup-core/src/release.rs`

- [x] Preflight: `package.xml`, one version per repository, version newer
  than the index, `CHANGELOG.rst` section, clean git tree, tag.
- [x] `bloom-release --rosdistro <d> --track <d> [--new-track] <repo>` with
  the configured index in `ROSDISTRO_INDEX_URL`; install hint when bloom
  is missing. `--repo` for first releases.
- [x] `--dry-run` runs preflight only and prints the bloom command.

## 6.5 Private binary packages — DONE

- [x] `rosup package` — `.deb` per member (dependency order) with
  `bloom-generate rosdebian` + `dpkg-buildpackage` on a copy of the
  package, output to `target/deb/`. Checked with real bloom on Humble.
- [x] Pushing to a plain apt repository (aptly / reprepro) and the matching
  rosdep key documented in `registry.md`.
- [x] No hosted service is part of rosup.

## 6.6 Open questions

- **Non-Ubuntu hosts:** decided 2026-12-11 — only Ubuntu is supported for
  now; other Linux distributions, macOS and Windows (RoboStack/conda among
  the options) are future work. Such hosts can set `[resolve] distro-prefix`.
- **Registry server:** decided 2026-12-12 — direction B, a metadata
  overlay next to the existing ROS services (6.7,
  `docs/design/registry-overlay.md`). Self-service publishing (direction C)
  is not planned.
- **pip deps:** decided in Phase 2.10 (`--user` install, PEP 668 hint).
- **`rosup cache gc` and source checkouts:** decided 2026-12-14 —
  `--sources` also prunes unreferenced checkouts (3.8).
- **Packaging members that depend on each other:** decided 2026-12-14 —
  kept as is (each needs the other's `.deb` installed first); one-pass
  packaging would need root or a chroot and waits for a user asking.
- **Overlay design questions:** decided 2026-12-14; see "Decisions" in
  `docs/design/registry-overlay.md` (mixed versions, OSV advisories,
  keyword tag, yank authority, overlay on by default, moved tags,
  mirror scope).
- **Ownership:** open — which GitHub owner hosts `rosup-index` and
  `rosup-mirror`, who administers them, and the takedown contact.
  Default until decided: the rosup project's own GitHub owner, its
  maintainers as admins, its security contact for takedowns.

## 6.7 Metadata overlay

Design: `docs/design/registry-overlay.md` (redirect vs provide, SSOT,
decisions). Every item lists its acceptance criteria; an item is done when
all of them hold and `just ci` passes.

### 6.7.1 Overlay client: schema, config, fetch, cache

- [ ] `registry` module: reads an overlay checkout (`config.toml`,
  `derived/`, `recorded/`, `curated/`); a fixture overlay under
  `tests/fixtures/registry_overlay/`.
- [ ] `[resolve] registry-overlay = "<url>" | false` (named apart from
  the ament `overlays`), `ROSUP_REGISTRY_OVERLAY` as the fallback, then
  the built-in default (none until the overlay's owner is decided, 6.6).
  A URL is a git repository (shallow clone into
  `<cache>/registry-overlay/<hash>`, refreshed after 24 h); a local path is
  read in place.

Acceptance:
- Unit tests parse every file kind of the fixture; an unknown
  `config.toml` schema version is an error naming it.
- An unreachable overlay prints one warning and the command succeeds; a
  stale cached copy is used offline.
- `registry-overlay = false` makes no fetch (no git call in the shim log).

### 6.7.2 Yanks

- [ ] Resolution refuses a yanked `(distro, package, version)` with its
  reason unless `--allow-yanked`; a version pinned by `rosup.lock` only
  warns.

Acceptance:
- Integration: a release dep whose rosdistro version is yanked fails
  `rosup resolve` with the reason; `--allow-yanked` succeeds; a locked
  yanked version resolves with a warning.

### 6.7.3 Advisories and `rosup audit`

- [ ] OSV records from `curated/advisories/*.json` and imported GHSA
  records from `derived/advisories/*.json`; `rosup audit` matches
  `rosup.lock` (package, version) against `ECOSYSTEM` ranges of the
  `ROS:<distro>` ecosystem and exits non-zero on a match;
  `rosup build` prints a one-line notice per match.

Acceptance:
- Unit tests: introduced/fixed/last_affected ranges, version ordering
  (`1.10.0 > 1.9.0`, debian increments ignored), other distros ignored.
- Integration: `rosup audit` lists the advisory id, package and fixed
  version and exits 1; with no match it exits 0; `rosup build` shows the
  notice and still builds.

### 6.7.4 Search keywords and links

- [ ] `rosup search` also matches `derived/keywords/<distro>.toml` and
  prints the index.ros.org and docs.ros.org links of each result.

Acceptance:
- Integration: a query that matches only a keyword finds the package;
  output contains `https://index.ros.org/p/<pkg>/#<distro>` and
  `https://docs.ros.org/en/<distro>/p/<pkg>/`.

### 6.7.5 Release tag check

- [ ] When a release tag is fetched, its commit is compared with
  `rosup.lock` and with `recorded/tags/<distro>/<repo>.toml`; a different
  commit is an error naming both unless `--allow-moved-tag`.

Acceptance:
- Integration: a recorded commit that differs from the fetched tag fails
  with both hashes; `--allow-moved-tag` succeeds; a matching record
  passes silently.

### 6.7.6 Source fetch fallback

- [ ] When cloning or fetching a release repository fails: try
  `[[resolve.sources]]`-registered mirrors, then the overlay's mirror
  pattern (`config.toml` `mirror`), then Software Heritage by commit
  (vault `git-bare` bundle of `swh:1:rev:<sha>`); the commit pinned in
  `rosup.lock` is verified after any fallback.

Acceptance:
- Integration: with the upstream URL failing in the git shim, the mirror
  URL is cloned and the build proceeds; the mirror URL is formed from
  the pattern (`<host>--<org>--<repo>`).
- Unit test: the Software Heritage vault request and polling, against a
  local HTTP fixture server.

### 6.7.7 Old binary versions and mixed versions

- [ ] `rosup.lock` records the installed version of ROS binary deps
  (`ros-<distro>-*`). With `--locked`/`--frozen`, a binary dep whose
  locked version differs from apt's is built from
  `release/<distro>/<pkg>/<version>` into the artifact cache.
- [ ] Every locked binary dep that depends (from the rosdistro cache's
  `package.xml`) on a package built that way is built from its release
  tag too; when a tag cannot be found anywhere, rosup fails listing the
  packages.

Acceptance:
- Integration: a locked binary version different from the fake
  `apt-cache policy` candidate turns into a release-tag checkout;
  a locked binary dependant of it is switched as well; without
  `--locked` the lock is updated to apt's version instead.
- Unit test: the dependant closure over the rosdistro cache.

### 6.7.8 Index generator and CI jobs (`rosup-index` tool)

- [ ] `crates/rosup-index` binary: `keywords` (scan `package.xml` at
  release tags), `tags` (`git ls-remote` per release repository,
  append-only into `recorded/tags/`), `advisories` (GHSA repository
  advisories → OSV under `derived/advisories/`), `check-yank` (pull
  request author is a `package.xml` maintainer with push access),
  `mirror` (fetch + `push --mirror` of third-party release repositories,
  moved tags kept under `refs/rosup/moved/`), `archive` (Software
  Heritage Save Code Now).
- [ ] `index-template/`: the overlay repository skeleton with the daily
  GitHub Actions workflow and the yank pull-request check.

Acceptance:
- Integration tests on local git repositories and fixture JSON (no
  network): keywords and tags files are produced; a moved tag keeps the
  first-seen commit; a second `tags` run appends only; `mirror` pushes to
  a local bare remote and keeps a moved tag under `refs/rosup/moved/`;
  `check-yank` accepts a listed maintainer and rejects others; GHSA JSON
  becomes valid OSV.

### 6.7.9 Publish suggestion

- [ ] `rosup publish` preflight notes when the release repository is
  outside `ros2-gbp` and suggests moving it.

Acceptance:
- Integration: preflight output contains the suggestion for a
  third-party release URL and not for a `ros2-gbp` one.

### 6.7.10 Contribution guide

- [ ] `index-template/CONTRIBUTING.md`: yank and advisory pull requests,
  the yank authority rule, the takedown contact for the mirror.

Acceptance:
- The guide states who may yank, the OSV fields required, and how to
  request a takedown; linked from `registry-overlay.md`.

---

Run `just ci` before marking any item complete.
