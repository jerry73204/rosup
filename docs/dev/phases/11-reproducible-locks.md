# Phase 11 — Reproducible locks and shared builds

Design: `docs/dev/design/reproducible-locks.md`. From the related-work
survey of 2026-12-23: a pixi-style lock with per-platform sections, locks
replayed through the ROS snapshot repository, and a study of sharing the
artifact cache.

## Done

- Study of cache sharing (design doc, section 3): feasible per platform
  only; needs a portable key and relocation.

---

## Open

### 11.1 Per-platform lock sections

**Files:** `lockfile.rs`, `distro.rs`, `rosup-cli/src/main.rs`

- [x] Lock format version 2: shared `[[dependency]]` list plus
  `[[platform]]` sections (`id`, `[[platform.dependency]]`); version 1
  read as all-shared.
- [x] Platform id from `distro::Platform`.
- [x] Apply, drift and `--locked` use the current platform's view; a
  platform without a section fails `--locked` with a clear message.
- [x] Writing merges the current platform's view and refactors shared
  entries; other platforms' sections are kept.
- [x] Tests: two platforms writing the same lock (no churn on rerun),
  divergent dependency, v1 upgrade, `--locked` on an unrecorded platform.

### 11.2 Sync recording

**Files:** `lockfile.rs`, `resolver/rosdistro.rs`, `rosup-cli/src/main.rs`

- [x] Record `sync` (newest `<distro>/<date>` tag of `ros/rosdistro`,
  via `git ls-remote --tags`) for a new lock and `resolve --update`;
  kept otherwise.
- [x] Not done, by design: pinning the rosdistro index to the tag (the
  tagged index still points at the live distribution cache; source deps
  are pinned by the lock already). See the design doc.

### 11.3 Exact binaries from the snapshot repository

**Files:** `lockfile.rs`, `snapshot.rs`, `resolver/rosdep.rs`, `rosup-cli/src/main.rs`

- [x] Platform sections record `binaries` (exact versions of the plan's
  `ros-<distro>-*` packages, `dpkg-query` / `rpm -q`).
- [x] On Ubuntu with `--locked`: drifted binaries installed as
  `<pkg>=<version>` from the snapshot of the sync date or the first later
  one that has them, added as a second apt source with its own key
  (fingerprint checked against the ROS docs; confirmation; no pinning,
  no removal of `ros2-apt-source`).
- [x] Elsewhere, or with no snapshot: the release-tag source fallback.
- [x] Docs: pinning and security updates (`resolve --update`, `audit`).
- [x] Live check on Ubuntu 24.04 arm64 against snapshots.ros.org: a lock
  pinning `ros-jazzy-demo-nodes-cpp` at its 2026-11-16 snapshot build
  (`0.33.11-1noble.20261105.201244`, installed was the 2026-12-13 build)
  made `resolve --locked --yes` add the snapshot source with the
  fingerprint-checked key and downgrade the package; a rerun did
  nothing. Found on the way: installed ROS binaries plan as "already
  installed", so recording and replay map them to their `ros-<d>-*`
  package too (otherwise the next build dropped their versions).

### 11.4 Shared artifact cache — DEFERRED

Decided 2026-12-23: deferred until there is a complete design for the
supply-chain risk of downloading built code (who may publish, signing
and key distribution, verification against sources, revocation,
mirroring). The study in `reproducible-locks.md` section 3 stays the
starting point.

- [ ] Portable build key (platform id, compiler, source URL + commit,
  system package versions behind rosdep keys).
- [ ] Relocatable prefixes (text rewrite on download,
  `-ffile-prefix-map`).
- [ ] `rosup cache push/pull`, `[cache] remote`; HTTP/S3 or OCI.
- [ ] A published cache of `--source` distros for Debian 12/13, Fedora,
  RHEL arm64.

### 11.5 ROS Central Registry checksums (optional)

- [ ] For Lyrical source deps whose version has an RCR module, record
  the `integrity` of `modules/<pkg>/<ver>.rcr.*/source.json` (sha256 of
  the GitHub archive of the same ros2-gbp release tag) in the lock, and
  allow a verified tarball download instead of a clone. Best effort:
  Lyrical only, the RCR lags rosdistro syncs; always falls back to git.
