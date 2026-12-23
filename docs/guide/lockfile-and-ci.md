# Lockfile, CI and security

## `rosup.lock`

`rosup resolve`, `rosup build` and `rosup test` write `rosup.lock` next to
`rosup.toml`. It records:

- the exact URL, tag or branch, and commit of every source dependency;
- the repository each dependency came from;
- the rosdistro version of each ROS binary dependency.

Commit it. Until someone updates it, every checkout of the project uses
the same dependency code, even after new releases land in rosdistro.

```sh
rosup resolve --update            # re-resolve everything and rewrite the lock
rosup resolve --update nav2_core  # only one dependency
rosup resolve --check             # exit 1 if the lock is missing or out of date
```

The lock does not record which system packages are installed: those
follow the machine's apt. If packages.ros.org has moved a ROS package past
the locked version, `--locked` builds the locked version from its release
tag instead, together with any ROS packages that sit between it and other
binaries, so nothing mixes ABIs.

### Several platforms

When the team builds on more than one platform (Ubuntu and Debian, say),
the lock keeps a section per platform for the dependencies that resolve
differently there; everything else is shared. Run `rosup resolve` once on
each platform and commit the result. Afterwards nobody rewrites anyone
else's entries, and `--locked` on a platform the lock has no section for
says so instead of guessing.

## CI

```sh
curl -fsSL https://raw.githubusercontent.com/jerry73204/rosup/main/install.sh | sh
rosup resolve -y --locked     # install system packages, fetch locked sources
rosup build --locked
rosup test --locked
```

`--locked` fails if `rosup.lock` would change instead of rewriting it.
`--frozen` also forbids network access, for a second step after the
dependencies were fetched. Cache `~/.cache/rosup` between runs to skip
cloning and dependency builds.

For a workspace with an explicit member list, `rosup sync --check` fails
when the list is stale.

## Security advisories

```sh
rosup audit
```

checks every dependency in `rosup.lock` against the ROS advisories and the
GitHub advisories published in the rosup index, and exits 1 if one
matches. `rosup build` and `rosup resolve` print a one-line notice per
match.

## Yanked releases and moved tags

The rosup index can mark a release as yanked (broken or unsafe). A new
resolution refuses a yanked version and says why; `--allow-yanked`
accepts it. A version already in `rosup.lock` keeps working, with a
warning.

When rosup fetches a release tag, it checks the commit against
`rosup.lock` and against the commit the index recorded when the tag was
first seen. A tag that now points elsewhere is an error, since it can
mean changed code; `--allow-moved-tag` accepts it.

## The rosup index

Advisories, yanks, tag records, keywords for `rosup search` and the
mirror locations come from the rosup index,
[rosup-index/index](https://github.com/rosup-index/index), a git
repository of static files updated once a day. rosup downloads it on first
use (a few MB) and refreshes it at most daily. To use your
organisation's copy or turn it off:

```toml
[resolve]
registry-overlay = "https://git.acme.example/rosup-index.git"   # or a path, or false
```

or `ROSUP_REGISTRY_OVERLAY` in the environment.
