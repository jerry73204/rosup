# Running and the environment

You never need to source a setup script with rosup. Commands that use ROS
build the environment themselves from `rosup.toml`.

## Running nodes

```sh
rosup run my_nav navigator
rosup run my_nav navigator --ros-args -p use_sim_time:=true
rosup launch my_bringup robot.launch.py
rosup launch my_bringup robot.launch.py use_sim_time:=true
```

rosup's own flags (`--release`, `--profile`) go before the package name;
everything after the executable or launch file is passed on.

`rosup list nodes` and `rosup list launches` show what can be run, without
building. Completions also offer them.

## Other tools

For an IDE, `ros2 topic`, `rviz2` or anything else not started through
rosup:

```sh
eval "$(rosup env)"              # bash, zsh
rosup env --shell fish | source  # fish
rosup shell                      # a new $SHELL with the environment; exit to leave
rosup shell -c 'ros2 topic list'  # one command, for scripts
```

## What the environment contains

In this order, each layer on top of the previous one:

1. Your shell's environment, with any ROS setup you sourced earlier
   removed. `--inherit-env` keeps it instead (it must be the same distro).
2. The base distro: `/opt/ros/<ros-distro>`, a distro installed with
   `rosup distro install --archive`, or `[resolve] distro-prefix`.
3. `[resolve] overlays`: extra install prefixes, such as a binary Autoware
   install, sourced underlay first.
4. Source dependencies rosup built, from the shared cache.
5. The project's `install/` (for `test`, `run`, `launch`, `env`, `shell`).

```toml
[resolve]
ros-distro = "humble"
overlays = ["/opt/autoware/1.5.0"]
```

Overlays are sourced with `bash` once and cached (what their setup scripts
print is discarded, so `eval "$(rosup env)"` stays valid); the other layers are
applied directly from the packages' environment hook files, the same way
`setup.bash` does it, so starting a command is fast.

## Choosing the distro

The distro is the first of: the command's `--ros-distro` / `--distro`
flag where it has one, `ros-distro` in `rosup.toml`, `$ROS_DISTRO`. A
project with `ros-distro` set uses that distro even in a shell where
another distro is sourced.
