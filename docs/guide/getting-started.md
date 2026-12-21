# Getting started

Every rosup project has one `rosup.toml` at its root. It is either a
**package** (one `package.xml` at the root) or a **workspace** (many
packages, usually under `src/`). Commands work from any directory inside
the project.

## A new package

```sh
rosup new my_robot_nav --ros-distro humble --node navigator
cd my_robot_nav
rosup add rclcpp
rosup build
rosup run my_robot_nav navigator
```

`rosup new` writes `package.xml`, `CMakeLists.txt`, a starter node in
`src/navigator.cpp`, and `rosup.toml`:

```toml
[package]
name = "my_robot_nav"

[resolve]
ros-distro = "humble"
```

For Python, add `--build-type ament_python`. Without `--build-type` and
`--ros-distro`, rosup asks.

## An existing package

```sh
cd ~/src/gscam
rosup init
rosup build
```

`rosup init` reads `package.xml`, writes `rosup.toml` and adds `.rosup/`
to `.gitignore`. It changes nothing else. To start from a released
package instead, `rosup clone gscam --distro humble` clones its upstream
repository and runs `rosup init` for you.

## An existing workspace

```sh
cd ~/my_ws            # contains src/ with many packages
rosup init --workspace
rosup tree            # every package and how each dependency resolves
rosup build
```

A workspace manifest is just:

```toml
[workspace]

[resolve]
ros-distro = "humble"
```

With no `members` list, rosup discovers packages the way colcon does
(`COLCON_IGNORE`, `AMENT_IGNORE` and `CATKIN_IGNORE` are honoured). When
`src/` holds packages and other directories hold more, `rosup init` adds
`base-paths = ["src"]`, like `colcon build --base-paths src`. Large
workspaces where some packages do not build on your machine can leave
them out:

```sh
rosup exclude 'src/universe/external/*_isaac_*'
rosup exclude --pkg some_vendor_driver another_driver
```

If you prefer an explicit member list, use `rosup init --workspace --lock`
and keep it current with `rosup sync`.

## What `rosup build` does

1. Reads every `package.xml` and works out where each dependency comes
   from: the workspace, an installed ROS package, a system package from
   rosdep, or source.
2. Installs missing system packages (asks first; `-y` in scripts) and
   fetches missing source dependencies into a shared cache.
3. Builds source dependencies once into the shared cache, so other
   projects reuse them.
4. Builds your packages in dependency order.
5. Writes `rosup.lock`, which pins the exact source of every dependency.

The second build does no installing or fetching. Inside a member's
directory, `rosup build` builds just that member (like Cargo);
`--workspace` builds everything, `-p a -p b` picks packages.

## Day-to-day commands

```sh
rosup add sensor_msgs           # edit package.xml (formatting kept)
rosup remove sensor_msgs
rosup build -p my_robot_nav --release
rosup test -p my_robot_nav
rosup run my_robot_nav navigator --ros-args -p rate:=10
rosup launch my_robot_bringup robot.launch.py
rosup shell                     # a shell with everything sourced
```

Next: [Coming from rosdep and colcon](coming-from-colcon.md), or
[Dependencies](dependencies.md).
