# Repositories — several package sources in one project

A project often needs packages from more than one place: stock ROS from
rosdistro and rosdep, plus a vendor or project set that ships its own
versions of some packages. This document defines how rosup combines them.
It extends `[[resolve.sources]]` (`source-repos.md`) and fits into the
resolution order in `dependency-model.md` ("Resolution Order in rosup").

Decided 2026-12-21.

## Scenarios

1. **Vehicle builder.** Stock ROS plus Autoware at a stable release. The
   Autoware release is an `autoware.repos` file at a release tag. Some
   `autoware_*` packages are also released in rosdistro; the Autoware
   release's versions must win.
2. **nano-ros user.** The nano-ros ports (`tf2`, `tf2_geometry_msgs`,
   `tf2_eigen`, `angles`, `tl_expected`, RFC-0157 in nano-ros) plus stock
   ROS message packages. Each nano-ros release publishes
   `nano-ros-ports.repos`, which pins every port repository at its tag. The
   ports replace the stock packages of the same name, and nothing else.
3. **Private project.** A company hosts its own packages and wants them
   resolved like public ones, with no server process to run.

## Prior art

| System | Same name in two repositories | Known problem |
|---|---|---|
| apt | Highest version wins; `apt_preferences` pin priorities override | A third-party repository with a higher version silently replaces the distro's package ("FrankenDebian"); pinning is obscure |
| pip `--extra-index-url` | Highest version across all indexes | Dependency confusion (2021): a public package with a private name and a higher version is installed instead |
| pacman | Repositories in `pacman.conf` order; first repository that has the name wins; `repo/pkg` picks one | A repository listed first shadows everything it holds |
| conda | Strict channel priority: a name found in a higher channel hides it in lower channels | Flexible mode mixes builds and breaks ABI, so conda-forge recommends strict |
| Cargo | Each dependency names its registry; `[patch]` replaces on purpose | Every dependency must say where it comes from |
| colcon | An overlay workspace shadows underlay packages by name | Packages in the underlay built against the shadowed package keep the old ABI; colcon only warns |

Lessons taken:

- Never choose between repositories by comparing versions. Order decides.
- Overrides are explicit and visible.
- A replaced package has dependents built against the original. ROS has
  this problem in its sharpest form, because apt binaries are compiled
  against exact versions of their dependencies.

## Model

A **repository** is a named entry of `[[resolve.sources]]` that maps
package names to where their source comes from. Stock ROS (the ament
environment, rosdep and rosdistro) is the implicit last repository, named
`ros`.

Kinds:

| Kind | Key | Typical use |
|---|---|---|
| `.repos` file | `repos = "<path or URL>"` | Autoware at a release, nano-ros ports at a nano-ros release |
| rosdistro index | `index = "<path or URL>"`, optional `distro` | A private or vendor rosdistro index |
| Git repository | `git = "<URL>"` with `branch`, `tag` or `rev` | A single fork |

Binary packages from private apt repositories are configured through rosdep
rules (`[resolve] rosdep-sources`, `registry.md`), not through this list.

```toml
[[resolve.sources]]
name     = "nano-ros-ports"
repos    = "https://…/nros13/nano-ros-ports.repos"   # URL from the nano-ros release notes
packages = ["tf2", "tf2_*", "angles", "tl_expected"]

[[resolve.sources]]
name  = "acme"
index = "https://git.acme.example/rosdistro/raw/main/index-v4.yaml"

[resolve.overrides]
tf2_ros = { source = "ros" }
```

## Rules

**R1 — Order is priority.** Repositories are tried top to bottom, then
`ros`. The first repository that provides a name supplies it, whatever the
versions. A package from a repository wins even when the same package is
installed in `/opt/ros`; that is the point of listing the repository.

**R2 — Per-package pin.** `[resolve.overrides] <pkg> = { source = "<name>" }`
takes the package from that repository only. `source = "ros"` skips every
listed repository for that package. A pin to a repository that does not
provide the package leaves it unresolved, with a message naming both.
`git = …` overrides keep their current meaning.

**R3 — Scope.** `packages = [...]` limits what a repository may supply.
Patterns are package names with `*` matching any run of characters. Without
`packages`, a repository supplies everything it holds. Scoping keeps a
repository that later adds, say, `rclcpp` from taking it over silently.

**R4 — Shadowing is visible.** When a repository supplies a package that
`ros` also has, `rosup resolve` and `rosup resolve --dry-run` print it:

```
note: tf2 comes from nano-ros-ports, shadowing ros (humble 0.25.24)
```

`rosup.lock` records the repository of every package taken from one
(`repository = "nano-ros-ports"`). A change of repository is drift: it is
reported by `rosup resolve --check`, and `--locked` fails on it.

**R5 — Dependents of a shadowed package.** An apt binary of a ROS package
was compiled against the stock version of its dependencies. When a
repository shadows package P:

- every planned ROS binary dependency that depends on P, directly or
  through other ROS packages, is built from its rosdistro release tag
  instead, together with the ROS packages between it and P (the same
  switch `--locked` makes for drifted binaries, `registry-overlay.md`,
  "Mixed versions");
- a dependency already installed in the ament environment cannot be
  rebuilt by rosup, so it is reported as a warning:

  ```
  warning: tf2_ros is installed from ros and was built against stock tf2 (now from nano-ros-ports)
  ```

  A user who wants it rebuilt pins it to a repository or adds it to the
  workspace.

A dependent with no release in rosdistro cannot be switched, and resolution
fails, naming it.

## Locations and caching

`repos` and `index` take a local path (relative to the project root), a
`file://` URL, or an `http(s)://` URL.

- A remote `.repos` file is cached under
  `~/.cache/rosup/index/sources/<url-hash>.repos`
  and refreshed after 24 hours, like the rosdistro cache; `rosup resolve
  --refresh` refreshes it at once. With `--offline` the cached copy is
  used; without one, resolution fails.
- If a refresh fails and a cached copy exists, rosup warns and uses it.
  Without a cached copy it fails: silently dropping a configured repository
  would resolve its packages from `ros` instead.
- A rosdistro index is fetched and cached by the same code as the stock
  index (`resolver/rosdistro.rs`), one cache directory per index URL. The
  index must list a `distribution_cache` for the distro, as `registry.md`
  already requires for private indexes.
- A missing local `.repos` file is still a warning, as before.

Updating a release-pinned repository means changing its URL (for example
`…/nros13/…` to `…/nros14/…`). The URL is part of `rosup.toml`, so the
change is reviewed like any other dependency change, and `rosup.lock`
pins each repository's commits until then.

## `.repos` repositories

A `.repos` file (vcstool's format) lists repositories by path, URL and
`version`; it names no packages and no dependencies. rosup reads both from
the `package.xml` files of each repository at the pinned commit. Measured on
Autoware 2.1.0 (31 repositories, 496 packages), decided 2026-12-25.

### Pinning

- Each entry's `version` resolves to a commit: a 40-hex SHA is the commit;
  a tag or branch is looked up with `git ls-remote` (peeled tags first,
  then tags, then branches), once a day like the remote `.repos` file
  itself, or at once with `--refresh`.
- `rosup.lock` records the commit of every package taken from a `.repos`
  repository. While the entry's URL and `version` are unchanged, the
  locked commit is used for discovery, dependencies and checkout, so a
  moved tag or a pushed branch changes nothing until `resolve --update`.
- `rosup.lock` records the sha256 of each `.repos` file (`[[source]]`). A
  file whose content changed under the same location is drift: reported
  by `resolve --check`, refused by `--locked`, recorded by a plain
  `resolve`.
- A `version` that is a branch gets a note: the lock pins it, but a new
  lock follows the branch.
- No guessing. Package names come only from the scanned `package.xml`
  files. (The earlier fallbacks, matching rosdistro URLs and taking the
  repository path's last segment, could map a package to the wrong
  repository silently.) A repository that cannot be scanned is an error
  naming it.

### Discovery

A scan fetches one commit of one repository without file contents, then
checks out only the files discovery needs:

```
git init; git fetch --depth 1 --filter=blob:none origin <commit>
sparse patterns: **/package.xml, **/COLCON_IGNORE, **/AMENT_IGNORE, **/CATKIN_IGNORE
git checkout <commit>       # one batched fetch of the matching blobs
```

Packages are found with colcon's rules (ignore markers, no packages inside
packages). The result, per package name, path in the repository, version
and the `package.xml` text, is cached as
`~/.cache/rosup/repos-scan/<url-hash>-<commit>.json`. A commit never
changes, so the cache is never refreshed; it is derived data and can be
deleted. Repositories are scanned in parallel.

| Autoware 2.1.0 | Per-file fetch (before) | Sparse scan |
|---|---|---|
| `autoware_universe` (244 packages) | 197 s | 1.9 s |
| All 31 repositories | (minutes) | 5.6 s, 12 MB |
| Second resolve | a fetch per repository | no network |

A `git` repository is scanned the same way as a one-entry `.repos` file.

### Dependencies

A package taken from a `.repos` or `git` repository brings the
dependencies of its scanned `package.xml` (conditions evaluated as
everywhere else), planned round by round like the dependencies of
release-tag builds (`dependency-model.md`, category 5). Each one is
resolved by the normal order, so R1 applies: Autoware's own packages come
from the Autoware file, system keys from rosdep, the rest from stock ROS.
`autoware_planning_launch` pulls 110 Autoware packages from 12 repositories
and 104 other keys.

### Checkout

Packages of one repository share one checkout per commit
(`<cache>/src/<repository>/<commit>`), sparse to the package directories
the scan reported; the project links it as `.rosup/src/<repository>`. A
package at the repository root makes the checkout full. The artifact cache
builds each package once per build hash, so projects pinned to the same
commits share builds.

## Private repositories

A private repository needs only static files on a git or HTTPS host:

1. a rosdistro index with a distribution cache for the private packages
   (`rosup publish` releases into it through bloom, `registry.md`);
2. optional rosdep rules for private system dependencies
   (`rosdep-sources`);
3. optional metadata overlay for yanks and advisories (`index-template/`,
   `registry-overlay.md`).

Access uses the user's git credentials or `.netrc`. Because order decides,
a private repository listed before `ros` cannot be overridden by a public
package with the same name, which removes dependency confusion by design.

## Out of scope

- Version constraints across repositories (choosing a repository because
  it satisfies a `version_gte`). Constraints are checked after resolution,
  as today, and a violation names the repository.
- Mirroring or archiving non-rosdistro repositories in the public overlay.
- Signing of `.repos` files. Integrity comes from HTTPS and the commit pins
  in `rosup.lock`.
