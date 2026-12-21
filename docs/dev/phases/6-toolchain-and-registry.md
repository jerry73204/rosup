# Phase 6 — Toolchain and Registry — DONE

The rustup half of rosup (installing and selecting ROS distros) and the
registry half (private indexes, publishing, private binaries). Everything
builds on existing ROS 2 formats and services — rosdistro, bloom, rosdep,
apt — rather than a new server or index format.

Formerly phase 16. Design: `docs/dev/design/toolchain.md`,
`docs/dev/design/registry.md`.

---

## 6.1 Design docs — DONE

- [x] `docs/dev/design/toolchain.md`: distro discovery order, install methods,
  OS/arch matrix, `ros-distro` as the `rust-toolchain.toml` analogue,
  default distro, removal, data directory.
- [x] `docs/dev/design/registry.md`: rosdistro index as the registry, private
  registry = rosdistro fork + `ROSDISTRO_INDEX_URL`, publish via bloom,
  private rosdep keys, private apt repo, namespace policy.
- [x] `docs/dev/design/architecture.md`: rosdistro-as-registry model; cache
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
  `docs/dev/design/registry-overlay.md`). Self-service publishing (direction C)
  is not planned.
- **pip deps:** decided in Phase 2.10 (`--user` install, PEP 668 hint).
- **`rosup cache gc` and source checkouts:** decided 2026-12-14 —
  `--sources` also prunes unreferenced checkouts (3.8).
- **Packaging members that depend on each other:** decided 2026-12-14 —
  kept as is (each needs the other's `.deb` installed first); one-pass
  packaging would need root or a chroot and waits for a user asking.
- **Overlay design questions:** decided 2026-12-14; see "Decisions" in
  `docs/dev/design/registry-overlay.md` (mixed versions, OSV advisories,
  keyword tag, yank authority, overlay on by default, moved tags,
  mirror scope).
- **Ownership:** open — which GitHub owner hosts `rosup-index` and
  `rosup-mirror`, who administers them, and the takedown contact.
  Default until decided: the rosup project's own GitHub owner, its
  maintainers as admins, its security contact for takedowns.

## 6.7 Metadata overlay — DONE

Design: `docs/dev/design/registry-overlay.md` (redirect vs provide, SSOT,
decisions). Every item lists its acceptance criteria; all hold and
`just ci` passes (2026-12-14). Not done here: publishing
`index-template/` and the mirror organisation, which waits for the
ownership decision (6.6).

### 6.7.1 Overlay client: schema, config, fetch, cache — DONE

- [x] `registry` module (`registry/mod.rs`, `osv.rs`, `checks.rs`,
  `fetch.rs`) reads an overlay; fixture `tests/fixtures/registry_overlay/`.
- [x] `[resolve] registry-overlay = "<url>" | "<path>" | false`, then
  `ROSUP_REGISTRY_OVERLAY`, then `fetch::DEFAULT_LOCATION`
  (`https://github.com/rosup-index/index.git`). Git overlays are shallow-cloned into
  `<cache>/registry-overlay/<hash>` and refreshed after 24 h; a local
  directory is read in place.

Acceptance:
- [x] Unit tests parse every file kind; an unknown schema is an error
  naming it; a git overlay is cloned once and usable offline.
- [x] `unreachable_overlay_warns_and_search_succeeds`: one warning, the
  command succeeds. (A stale cached copy is used when a refresh fails:
  `fetch::load`.)
- [x] `disabled_overlay_is_not_fetched`: no git call.

### 6.7.2 Yanks — DONE

- [x] Resolution refuses a yanked version with its reason unless
  `--allow-yanked`; a version pinned by `rosup.lock` only warns.

Acceptance:
- [x] `yanked_release_is_refused_unless_allowed` (refused, allowed,
  locked warns); unit tests of the matching.

### 6.7.3 Advisories and `rosup audit` — DONE

- [x] OSV records from `curated/advisories/` and `derived/advisories/`;
  `rosup audit` exits 1 on a match; `rosup build` / `resolve` print a
  notice.

Acceptance:
- [x] Unit tests: introduced/fixed/last_affected, open ranges, listed
  versions, `1.10.0 > 1.9.0`, Debian increments ignored, other distros
  and packages ignored.
- [x] `audit_reports_matching_advisories` (exit 1 with id, package,
  fixed version; exit 0 without a match; build notice, build succeeds);
  `audit_needs_a_lock_and_an_overlay`.

### 6.7.4 Search keywords and links — DONE

- [x] `rosup search` matches overlay keywords and categories and prints
  the index.ros.org and docs.ros.org links.

Acceptance:
- [x] `search_matches_overlay_keywords_and_prints_links`.

### 6.7.5 Release tag check — DONE

- [x] A fetched release tag is compared with `rosup.lock` and
  `recorded/tags/`; a mismatch is an error naming both commits unless
  `--allow-moved-tag`.

Acceptance:
- [x] `moved_release_tag_is_an_error_unless_allowed` (mismatch fails with
  both hashes; allowed; matching record silent).

### 6.7.6 Source fetch fallback — DONE

- [x] When a release repository cannot be cloned or fetched: the
  overlay's mirror (`config.toml` `mirror` pattern), then Software
  Heritage by pinned commit (vault `flat` tarball of its directory plus
  the raw commit object, both verified by hash; `git-bare` fails on
  every bloom release repository); `origin` points at the upstream again
  afterwards, and mirrors are promisor remotes for blobless checkouts. An organisation's own mirror stays a
  `[resolve.overrides]` entry.

Acceptance:
- [x] `unreachable_release_repo_falls_back_to_the_mirror` (mirror URL
  `<host>--<org>--<repo>` cloned, build proceeds; without an overlay the
  error stands).
- [x] `commit_is_restored_from_its_files_and_raw_object` against a local
  HTTP server (in-tree `.gitattributes` do not change the rebuilt tree).
- [x] `checkout_after_upstream_loss_reads_contents_from_the_mirror`
  (real git, blobless clone, upstream deleted).
- [x] Real check (2026-12-20): `libcreate` 3.1.0-1 (AutonomyLab release
  repository made unreachable) resolved from `rosup-mirror`; with the
  mirror unreachable too and `--locked`, commit `2a01604` restored from
  Software Heritage in 11 s.

### 6.7.7 Old binary versions and mixed versions — DONE

- [x] `rosup.lock` records the rosdistro release version of ROS binary
  deps; with `--locked`/`--frozen`, a drifted one is built from
  `release/<distro>/<pkg>/<version>`.
- [x] Every ROS package between a planned binary dep and a drifted one
  (released `package.xml`s of the rosdistro cache) is built from its
  release tag too; one without a release fails with the list.

Acceptance:
- [x] `locked_old_binary_is_built_from_its_release_tag_with_its_dependants`
  (std_msgs pinned old → std_msgs, rclcpp and rclcpp_action from release
  tags; without `--locked` the lock follows rosdistro).
- [x] `release_deps_from_package_xmls` (the cache's dependency data).
  "apt's version" is the rosdistro release version, which
  packages.ros.org follows.

### 6.7.8 Index generator and CI jobs — DONE

- [x] `crates/rosup-index`: `keywords`, `tags`, `advisories`,
  `check-yank`, `mirror`, `archive`, plus `repos` / `release-url` for the
  workflows.
- [x] `index-template/`: overlay skeleton, daily workflow, yank check
  workflow.

Acceptance (`crates/rosup-index/tests/jobs.rs`, local git, no network):
- [x] keywords and tags files produced; a moved tag keeps its first-seen
  commit and a second run only appends.
- [x] `mirror` pushes to a local bare remote and keeps the moved tag
  under `refs/rosup/moved/<tag>/<date>`; `ros2-gbp` is not mirrored.
- [x] `check-yank` accepts a listed maintainer with push access and
  rejects others and missing push access.
- [x] GitHub advisory JSON becomes OSV that rosup's `Registry` reads.
- [x] `archive` posts Save Code Now requests (local HTTP server).
- [x] the template is a valid overlay.

### 6.7.9 Publish suggestion — DONE

- [x] `rosup publish` notes a released repository outside `ros2-gbp`
  (public index only).

Acceptance:
- [x] `publish_suggests_ros2_gbp_for_third_party_release_repos`.

### 6.7.10 Contribution guide — DONE

- [x] `index-template/CONTRIBUTING.md` and `SECURITY.md`: who may yank,
  required OSV fields, takedown requests; linked from
  `registry-overlay.md`.

---

Run `just ci` before marking any item complete.
