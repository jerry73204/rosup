# Troubleshooting

Run any command with `-v` (or `-vv`) to see more of what rosup does. The
output of each package's build is in `log/latest_build/<pkg>/`.

## `no rosup.toml found … run rosup init`

rosup looks for `rosup.toml` in the current directory and its parents, up
to your home directory. Run `rosup init` (package) or
`rosup init --workspace` (workspace) at the project root, or pass
`--manifest-path path/to/rosup.toml`.

## `no ROS distro configured`

Add the distro to `rosup.toml`:

```toml
[resolve]
ros-distro = "humble"
```

or set `ROS_DISTRO`. If the distro is not installed, see
[ROS distros](distros.md).

## `rosdep has no database yet`

rosdep was installed but never set up. Run this once per machine:

```sh
sudo rosdep init
rosdep update
```

## `unresolved dependencies: …`

No step could provide those dependencies. The error lists the packages
that need each one. Then:

- a typo or ROS 1 leftover in an upstream `package.xml`:
  `rosup ignore <dep>`;
- a dependency marked `excluded from the workspace`: bring it back with
  `rosup include --pkg <dep>`, or exclude the packages that need it too;
- a package only some machines can build: `rosup exclude --pkg <pkg>`;
- a package from another project: add its repository
  ([Repositories](repositories.md));
- a rosdep key that is missing for your platform: add a rule in a file
  listed in `[resolve] rosdep-sources`;
- a stale index: `rosup resolve --refresh`.

## `duplicate package names in the workspace`

Two directories hold a package of the same name, often a scratch copy or
a vendored tree. Leave one out with `rosup exclude <path>`, or search
only `src/` with `base-paths = ["src"]` under `[workspace]`.

## `N system package(s) must be installed`

rosup needs to run `sudo apt-get install` but has no terminal to ask on
(CI, scripts, IDE tasks). Rerun with `-y`, or run the printed command
yourself. `--no-install` turns this into a plain failure on purpose.

## `rosup.lock` is out of date (`--locked`)

Something changed since the lock was written: a dependency in a
`package.xml`, a repository in `rosup.toml`, or the distro. Run
`rosup resolve` locally, review the diff of `rosup.lock` and commit it.

## `release tag … now points to …`

The upstream release tag was moved to a different commit after it was
recorded. That can mean changed code. Check the release repository; if
the move is legitimate, rerun with `--allow-moved-tag` and update the
lock with `rosup resolve --update <dep>`.

## `workspace not built — run rosup build first`

`run`, `launch` and `test` use what is built. Build first, with the same
`--profile` if you use profiles.

## A sourced ROS environment is ignored

rosup replaces any ROS setup sourced in your shell with the one
`rosup.toml` describes, so builds do not depend on what happens to be
sourced. Put extra prefixes in `[resolve] overlays`, or pass
`--inherit-env` to keep the sourced environment.

## A package builds with colcon but not with rosup

Build it with colcon through rosup to check whether the native engine is
the cause:

```sh
rosup build -p that_pkg --colcon
```

If that works, please open an issue with the package and the output of
`rosup build -p that_pkg -vv`. Set `[build] engine = "colcon"` to keep
working meanwhile.

## The same Python warning from every package

Packages installed with `pip install --user` (`~/.local/lib/python3.*`)
are on `sys.path` of every build step, as with colcon. A user-site
`setuptools-scm` 8 with Ubuntu 22.04's setuptools prints an `ERROR:` block
from each message and Python package. rosup shows an identical block once
(`--- stderr: pkg: the same as other_pkg's`). To keep the user site out of
builds:

```toml
[build]
env = { PYTHONNOUSERSITE = "1" }
```

## Starting over

```sh
rosup clean --all --deps      # project build output and dependency links
rosup cache clean             # every cached dependency build
rm -rf ~/.cache/rosup         # everything rosup downloaded; refetched on demand
```

## Reporting a bug

Open an issue at
[github.com/jerry73204/rosup/issues](https://github.com/jerry73204/rosup/issues)
with `rosup --version`, the command, its `-vv` output and, if you can,
`rosup.toml`.
