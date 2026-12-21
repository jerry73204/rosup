# Releasing packages

rosup releases through the standard ROS tools: bloom, rosdistro and apt.
It adds checks before you publish and a way to build Debian packages
without a buildfarm.

## Publishing to rosdistro

```sh
rosup publish --dry-run        # run the checks and print the bloom command
rosup publish                  # bloom-release against the configured index
rosup publish --repo my_repo --new-track   # first release of a repository
```

Before calling `bloom-release`, rosup checks that every `package.xml` is
valid, all packages share one version, that version is newer than the
released one, `CHANGELOG.rst` has a section for it, the git tree is clean,
and a tag with the version exists. Needs `python3-bloom`.

## Debian packages

```sh
rosup package                  # every workspace package, into target/deb/
rosup package -p my_driver --out dist/
```

Each package is built with `bloom-generate rosdebian` and
`dpkg-buildpackage` on a copy, in dependency order; your sources are not
touched. Needs `python3-bloom`, `fakeroot`, `dpkg-dev` and `debhelper`.
Serve the `.deb` files from any apt repository (for example with
`reprepro`).

## A private registry

To keep packages private, run the same pieces yourself:

1. **Index:** a fork of `ros/rosdistro` with your packages and a generated
   distribution cache. Projects list it as a repository:

   ```toml
   [[resolve.sources]]
   name = "acme"
   index = "https://git.acme.example/rosdistro/raw/main/index-v4.yaml"
   ```

   or replace the public index entirely with `[resolve] index = "…"`.
   `rosup publish` uses the configured index, so bloom opens its pull
   request against your fork.
2. **Binaries (optional):** `.deb` files from `rosup package` in an apt
   repository, plus a rosdep file mapping your package names to them:

   ```yaml
   # acme-rosdep.yaml
   acme_planner:
     ubuntu: [ros-humble-acme-planner]
   ```

   ```toml
   [resolve]
   rosdep-sources = ["https://git.acme.example/acme-rosdep.yaml"]
   ```

   rosup runs rosdep with its own sources list, so `/etc/ros/rosdep` and
   `~/.ros/rosdep` are not modified.

Prefix private package names with your organisation (`acme_*`) so they
never collide with public ones.
