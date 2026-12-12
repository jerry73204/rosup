# Registry: rosdistro, bloom, rosdep, apt

rosup has no registry server of its own. The ROS 2 ecosystem already has
every part of one, and rosup drives them (Phase 6.3–6.5). What ROS lacks
(yanks, advisories, old-binary lookup, keywords) comes from a static
metadata overlay; `registry-overlay.md` lists what is redirected, what is
provided, and the single source of truth of each piece of data.

| crates.io | ROS 2 | rosup |
|---|---|---|
| index (name → versions, source) | rosdistro `index.yaml` + `distribution.yaml` | resolution step 6, `search`, `clone`, `distro list` |
| `cargo publish` | `bloom-release` (release repo + rosdistro PR) | `rosup publish` |
| `.crate` downloads | `.deb` packages in apt repositories, built by the buildfarm | `rosup package` builds them locally |
| name → artifact lookup | rosdep keys | `[resolve] rosdep-sources` |

## Public registry

The public rosdistro index (`ros/rosdistro`, index-v4) lists every released
package per distro: its source repository and branch, its release
repository (`ros2-gbp/*-release`) and the released version. The ROS
buildfarm turns releases into `.deb` packages on `packages.ros.org`; rosdep
maps package names to those debs. rosup reads the distribution cache
(`<distro>-cache.yaml.gz`) for source and release information and uses
rosdep for binaries — see `dependency-model.md`.

## Private registry

An organisation that keeps packages private runs the same pieces itself:

1. **Index:** a fork of `ros/rosdistro` (any git host or plain HTTP
   server) with its own `distribution.yaml` entries and a generated
   distribution cache (`rosdistro_build_cache`). Projects point at it with
   `[resolve] index = "<url>"` or `ROSDISTRO_INDEX_URL`. The fork keeps the
   public entries, so public packages still resolve.
2. **Releases:** `rosup publish` runs `bloom-release` with
   `ROSDISTRO_INDEX_URL` set to the private index, so bloom opens its pull
   request against the fork.
3. **Binaries:** without a buildfarm, `rosup package` builds `.deb` files
   with `bloom-generate rosdebian` + `dpkg-buildpackage`. They go into a
   plain apt repository (below).
4. **Keys:** a rosdep YAML mapping each private package to its apt name,
   listed in `[resolve] rosdep-sources`. rosup's resolver then finds the
   private packages as binary dependencies (resolution step 5), exactly as
   it finds public ones.

### Namespace policy

A private index that defines a package name also present in the public
index shadows it for every project using the fork. rosup does not police
this; the recommended policy for private indexes is:

- prefix private package names with the organisation (`acme_*`);
- never redefine a public name, except for a deliberate fork, and then
  record it in the fork's `distribution.yaml` with a comment;
- for a one-project fork, prefer `[resolve.overrides]` in `rosup.toml`
  over shadowing in the index.

## `rosup publish`

Preflight, for every package of the project (or `-p`):

- `package.xml` parses and has a version;
- all packages share one version (bloom releases a repository at once);
- the version is newer than the released one in the configured index
  (`not released yet` passes);
- `CHANGELOG.rst` has a `<version> (YYYY-MM-DD)` section
  (`catkin_generate_changelog` / `catkin_prepare_release` format);
- the git tree of the package is clean;
- a tag named after the version exists.

Then `bloom-release --rosdistro <d> --track <d> [--new-track] <repo>`,
where `<repo>` is the repository the packages are already released from,
or `--repo` for a first release. bloom is interactive (it asks for
credentials and opens the pull request), so it runs on the terminal.
`--dry-run` stops after the preflight and prints the command. Without
bloom installed the error names the apt packages to install.

## `rosup package`

For each selected member, in dependency order: copy the package (without
`.git`, `build`, `install`, `log`, an old `debian/`) to
`target/deb/work/<pkg>`, run `bloom-generate rosdebian --ros-distro <d>`
and `dpkg-buildpackage -b -us -uc` there, and move the `.deb` files to
`target/deb/` (`--out` to change). Sources are never modified. The
generated `debian/rules` builds against `/opt/ros/<d>` and installs into
`/opt/ros/<d>`, like buildfarm packages.

bloom-generate resolves every dependency through rosdep, so a member that
depends on another member needs that member's `.deb` installed and a rosdep
key for it (`rosdep-sources`) before it can be packaged. rosup notes this
after a multi-package run.

Publishing the debs: any apt repository tool works, for example

```
aptly repo create acme
aptly repo add acme target/deb/*.deb
aptly publish repo -distribution=jammy acme
# or: reprepro -b /srv/apt includedeb jammy target/deb/*.deb
```

Clients add the repository to apt and the matching rosdep YAML to
`rosdep-sources`:

```yaml
# acme-rosdep.yaml
acme_planner:
  ubuntu: [ros-humble-acme-planner]
```

No hosted service is part of rosup.

## `[resolve] rosdep-sources`

```toml
[resolve]
rosdep-sources = ["https://example.com/acme-rosdep.yaml", "rosdep/local.yaml"]
```

URLs or paths (relative to the project root). rosup never edits
`/etc/ros/rosdep/sources.list.d`; it builds its own sources directory per
set of sources:

```
<cache>/rosdep/<hash>/
├── sources.list.d/
│   ├── 10-rosup.list          # yaml file://<rule file> for each source
│   └── 20-system-*.list       # copies of /etc/ros/rosdep/sources.list.d
├── rules/<url-hash>.yaml      # downloaded rule files
└── home/                      # ROS_HOME for rosdep: its sources cache
```

Every rosdep call (resolve, install, and bloom-generate in `rosup
package`) runs with `ROSDEP_SOURCE_PATH` pointing at `sources.list.d` and
`ROS_HOME` at `home/`, so the user's own `~/.ros/rosdep` cache is left
alone. rosup's list comes first, so private keys take precedence over
public ones. Rule files are re-downloaded and `rosdep update` re-run when
the set of sources changes, after 24 hours (like the rosdistro cache), or
with `--refresh`; `--offline` uses what is cached.
