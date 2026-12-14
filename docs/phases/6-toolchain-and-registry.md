# Phase 6 — Toolchain and Registry — DONE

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

Design: `docs/design/registry-overlay.md` (redirect vs provide, SSOT).

- [ ] Overlay repository layout and schema (`config.toml`, `derived/`,
  `recorded/`, `curated/`); a fixture copy for tests.
- [ ] Generator: keyword index from `package.xml` `<export><rosup>` at
  release tags (`derived/`); release tag → first-seen commit
  (`recorded/tags/`, append-only). Runs daily as scheduled CI.
- [ ] `[resolve] overlay` config, fetch and cache (24 h, offline), warning
  when unreachable.
- [ ] Old versions: a locked binary dep whose version apt no longer
  offers is built from its release tag into the artifact cache
  (snapshots.ros.org is not used; see the design doc).
- [ ] Mixed versions: when a package is built from an old release tag,
  every locked dependant is built from source too, not taken from apt;
  if that cannot reproduce the lock, fail with the list instead of
  mixing.
- [ ] Tag check against `rosup.lock` and `recorded/tags/`
  (`--allow-moved-tag`); report deleted tags with the recorded commit.
- [ ] Yanks in resolution (`--allow-yanked`), warning for locked entries.
- [ ] Advisories in OSV format (`curated/advisories/*.json`), plus GHSA
  entries for release or source repositories imported by the job;
  `rosup audit` and the build-time advisory notice.
- [ ] Yank pull request check in CI: author is a `package.xml` maintainer
  and has push access to the release repository.
- [ ] `rosup search` matches keywords and prints index.ros.org /
  docs.ros.org links.
- [ ] Source mirror job: git-mirror every release repository outside
  `ros2-gbp` into `rosup-mirror` (never prune; moved tags kept under
  `refs/rosup/moved/`), request Software Heritage archiving of new
  release tags.
- [ ] Source fetch fallback: release repo → source store →
  `[[resolve.sources]]` → `rosup-mirror` → Software Heritage, verified by
  commit.
- [ ] `rosup publish` suggests moving a third-party release repository
  into `ros2-gbp`.
- [ ] Contribution guide for yank and advisory pull requests; takedown
  contact for the mirror.

---

Run `just ci` before marking any item complete.
