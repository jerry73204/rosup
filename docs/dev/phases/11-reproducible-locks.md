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

### 11.2 Sync recording and pinned resolution

**Files:** `lockfile.rs`, `resolver/rosdistro.rs`, `resolver/rosdep_sources.rs`

- [ ] Record `sync` (newest `<distro>/<date>` tag of `ros/rosdistro`,
  via `git ls-remote --tags`).
- [ ] With `--locked` (or `[resolve] snapshot = "locked"`): rosdistro
  index and rosdep sources pinned to the sync tag.
- [ ] `resolve --update` moves `sync`.

### 11.3 Exact binaries from the snapshot repository

**Files:** `lockfile.rs`, `resolver/mod.rs`, `resolver/rosdep.rs`, `distro.rs`

- [ ] Platform sections record `binaries` (exact deb/rpm versions of ROS
  binary dependencies).
- [ ] On Ubuntu LTS with `--locked`: drifted binaries installed as
  `<pkg>=<version>` from the snapshot of the locked date, added as a
  second apt source with its own key (confirmation; no pinning, no
  removal of `ros2-apt-source`).
- [ ] Elsewhere: the existing release-tag source fallback.
- [ ] Docs: pinning and security updates (`resolve --update`, `audit`).

### 11.4 Shared artifact cache (after 11.1–11.3)

- [ ] Portable build key (platform id, compiler, source URL + commit,
  system package versions behind rosdep keys).
- [ ] Relocatable prefixes (text rewrite on download,
  `-ffile-prefix-map`).
- [ ] `rosup cache push/pull`, `[cache] remote`; HTTP/S3 or OCI.
- [ ] A published cache of `--source` distros for Debian 12/13, Fedora,
  RHEL arm64.
