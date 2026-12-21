# Repositories

By default every dependency comes from stock ROS: installed packages,
rosdep and the public rosdistro index. A project can add its own package
repositories in front of stock ROS: a vendor's `.repos` file, a set of
patched ports, a fork, or a company's private rosdistro index.

## How priority works

Repositories are tried in the order they appear in `rosup.toml`, then
stock ROS, which is always last and is called `ros`. The first repository
that has a package supplies it. Versions are not compared: a repository
listed first wins even if stock ROS has a newer version. This avoids the
surprise of a package silently switching source because someone
published a higher version elsewhere.

```sh
rosup source list
#  1. autoware   repos  autoware.repos
#  2. ports      repos  https://…/nano-ros-ports.repos  packages: tf2, tf2_*
#     ros: stock ROS (installed, rosdep, rosdistro), tried last
```

When a repository supplies a package stock ROS also has, `rosup resolve`
and `rosup build` print a note, and `rosup.lock` records which repository
it came from. ROS binary packages that depend on the replaced package are
rebuilt from source against it, so nothing links against two versions.

## Kinds of repository

```toml
# A .repos file (vcstool format): a path, file:// URL or http(s):// URL
[[resolve.sources]]
name = "autoware"
repos = "autoware.repos"

# A git repository; its package.xml files are discovered
[[resolve.sources]]
name = "my-nav2"
git = "https://github.com/me/navigation2.git"
branch = "humble"            # or tag = "1.5.0", or rev = "<commit>"

# A rosdistro index (a fork of ros/rosdistro, public or private)
[[resolve.sources]]
name = "acme"
index = "https://git.acme.example/rosdistro/raw/main/index-v4.yaml"
```

The same from the command line:

```sh
rosup source add --repos autoware.repos --name autoware
rosup source add --git https://github.com/me/navigation2.git --branch humble --name my-nav2
rosup source add --index https://git.acme.example/rosdistro/index-v4.yaml --name acme
rosup source remove my-nav2
```

`rosup source add` appends to the end of the list; edit `rosup.toml` to
reorder. Only repositories that provide a package you need are cloned.
Remote `.repos` files are cached for 24 hours (`--refresh` refetches,
`--offline` uses the cache).

## Limiting a repository

A repository that should only provide some packages gets a `packages`
list. `*` matches any characters:

```toml
[[resolve.sources]]
name = "ports"
repos = "https://…/nano-ros-ports.repos"
packages = ["tf2", "tf2_*", "angles"]
```

```sh
rosup source add --repos https://…/nano-ros-ports.repos --packages 'tf2,tf2_*,angles' --name ports
```

## Pinning one package

`[resolve.overrides]` decides a single package, whatever the order:

```toml
[resolve.overrides]
tf2_ros = { source = "ros" }      # always stock ROS
angles  = { source = "ports" }    # only from "ports"; unresolved if it lacks it

[resolve.overrides.nav2_core]     # build from a fork
git = "https://github.com/me/navigation2.git"
branch = "my-fix"
```

## Common setups

**Vehicle project on stock ROS plus an Autoware release.** List Autoware's
`.repos` file for the release you target. Autoware packages come from it;
everything else comes from stock ROS.

```toml
[resolve]
ros-distro = "humble"

[[resolve.sources]]
name = "autoware"
repos = "https://raw.githubusercontent.com/autowarefoundation/autoware/1.5.0/repositories/autoware.repos"
```

**nano-ros application.** Take the nano-ros ports for the packages they
replace, and stock ROS for message packages and everything else.

```toml
[[resolve.sources]]
name = "ports"
repos = "https://…/nano-ros-ports.repos"
packages = ["tf2", "tf2_*", "angles", "tl_expected"]
```

**Private packages.** Host a fork of `ros/rosdistro` with your packages
(any git host or static web server) and list it as an `index` repository.
Public packages keep coming from stock ROS. See
[Releasing packages](releasing.md) for publishing into such an index.
