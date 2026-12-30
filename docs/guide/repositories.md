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
it came from. ROS binary packages rosup would install that depend on the
replaced package are built from their release tags against it instead, so
nothing links against two versions. Packages already installed (in
`/opt/ros` or an overlay) cannot be rebuilt: rosup warns about each one
built against the stock copy; if one breaks at run time, build it from
source too.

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
reorder. Remote `.repos` files are cached for 24 hours (`--refresh`
refetches, `--offline` uses the cache).

## How `.repos` files are used

A `.repos` file lists repositories, not packages. rosup finds the packages
by reading the `package.xml` files of each repository at the pinned
commit, without cloning the repositories: it fetches only those files, all
repositories at once, and caches the result per commit. Autoware's 31
repositories take a few seconds the first time and no network afterwards.

- **Dependencies follow.** A package taken from the file brings the
  dependencies in its `package.xml`. Each is resolved as usual: packages in
  the file come from it, the rest from stock ROS (apt first).
- **Only what you need is checked out and built,** one checkout per
  repository, limited to the needed package directories, in rosup's cache
  (shared by projects that pin the same commits).
- **Pinned.** `rosup.lock` records each repository's commit and the
  file's sha256. A tag that moves or a branch that gets new commits changes
  nothing until `rosup resolve --update`. Entries that name a branch get a
  note when the lock first pins them, since a new lock follows the branch.
- **Shadowing is noted once.** A package from the file that replaces a
  stock ROS binary gets a `note: … shadowing ros` line when it first enters
  the lock; `-v` lists them all again.
- **No guessing.** A repository that cannot be reached is an error naming
  it, not a silent fallback to stock ROS.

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

## Patching one package

To change one source dependency (a one-line upstream fix not yet
released, say) without forking its repository, list patch files for it:

```toml
[resolve.patches]
autoware_system_monitor = ["patches/system_monitor-include.patch"]
```

Each patch is applied with `git apply -p1` in the package's directory, to a
copy of the checkout in rosup's cache (the shared checkout is left alone).
Make one with `git diff --relative` from inside the package directory. A
changed patch gives a new copy and a rebuild; a patch that no longer
applies is an error naming it.

## Common setups

**Vehicle project on stock ROS plus an Autoware release.** List Autoware's
`.repos` file for the release you target. Autoware packages come from it;
everything else comes from stock ROS. No Autoware checkout is needed: your
`package.xml` names the Autoware packages you use, and rosup builds them
and what they need.

```toml
[resolve]
ros-distro = "humble"

[[resolve.sources]]
name = "autoware"
repos = "https://raw.githubusercontent.com/autowarefoundation/autoware/2.1.0/repositories/autoware.repos"
```

Some Autoware packages need dependencies rosdep cannot install (acados,
CUDA, TensorRT); Autoware's own setup (its Ansible playbooks) installs
those.

A build can succeed and the launch still fail: Autoware's `tier4_*_launch`
packages load components, plugins and vehicle descriptions that their
`package.xml` files do not declare, and a full Autoware install has always
hidden that. rosup builds only what is declared, so add what your launch
needs as `<exec_depend>` of your own launch package. `rosup check` lists the
packages that launch files, xacro and URDF files name but that will not be
there:

```
$ rosup check
error: 2 package(s) referenced at launch time will not be there:
  autoware_path_smoother  referenced by tier4_planning_launch (launch/…/motion_planning.launch.xml:12)
  imu_description         referenced by my_sensor_kit_description (urdf/sensor_kit.xacro:4)
```

For one launch you run, `rosup check --launch <pkg> <file> [arg:=value]...`
evaluates it with [play_launch](https://pypi.org/project/play_launch/)
(`pipx install play_launch`) instead of scanning, so launch arguments, plain
Python `if`s and conditions across included files are taken into account.

Packages that only optional parts of a launch need (behind `if=` /
`unless=` or `IfCondition`, such as a simulator bridge) are listed
separately in a note; add those when you turn the part on.

Plugin class names in parameter files are not covered; for those, look for
`Failed to load node … of type '…'` and `The plugin '…' is not available`
in the launch log and add the package that provides each class.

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
