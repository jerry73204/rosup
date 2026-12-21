# Coming from rosdep and colcon

rosup does not replace `package.xml`, colcon's workspace layout or
rosdep's keys. It drives them for you. An existing colcon workspace
needs only `rosup init --workspace`; you can keep using colcon on the
same tree.

## Command map

| You used to run | With rosup |
|---|---|
| `source /opt/ros/humble/setup.bash` | Nothing. `ros-distro = "humble"` in `rosup.toml` is enough. |
| `rosdep update && rosdep install --from-paths src --ignore-src -y` | `rosup resolve -y`, or let `rosup build` do it |
| `vcs import src < deps.repos` | `rosup source add --repos deps.repos --name deps`; only the repositories you need are fetched |
| `colcon build --symlink-install` | `rosup build` (symlink install is the default) |
| `colcon build --packages-select a b` | `rosup build -p a -p b` |
| `colcon build --packages-up-to a` | `rosup build -p a --deps` |
| `colcon build --cmake-args -DCMAKE_BUILD_TYPE=Release` | `rosup build --release` |
| `colcon build --base-paths src` | `base-paths = ["src"]` under `[workspace]` |
| `colcon test --packages-select a && colcon test-result` | `rosup test -p a` |
| `source install/setup.bash && ros2 run pkg node` | `rosup run pkg node` |
| `ros2 launch pkg file.launch.py` | `rosup launch pkg file.launch.py` |
| `source install/setup.bash` for an IDE or `ros2 topic` | `eval "$(rosup env)"` or `rosup shell` |
| `rm -rf build install log` | `rosup clean --all` |
| `rosdep keys --from-paths src` / `colcon graph` | `rosup tree`, `rosup tree -i <dep>`, `rosup tree -d` |
| `colcon list` | `rosup list pkgs` |

## What is different

- **The environment is computed, not inherited.** Commands that need ROS
  (`resolve`, `build`, `test`, `run`, `launch`, `env`, `shell`, `tree`)
  start from a clean environment and layer the base distro, your
  `overlays`, built dependencies and `install/`. A ROS setup sourced in
  your shell is replaced, so a stale `install/setup.bash` from another
  workspace cannot leak in. Pass `--inherit-env` to keep what you sourced.
- **Missing source dependencies are fetched automatically.** A dependency
  that has no binary package (or that you ask to build from source) is
  checked out at its release tag and built once into
  `~/.cache/rosup/install`, outside your `build/` and `install/`. Other
  projects with the same dependency reuse that build.
- **rosup builds natively by default.** `ament_cmake`, `cmake` and
  `ament_python` packages are built by rosup's own engine with the same
  install layout as colcon. Other build types fall back to colcon per
  package. `rosup build --colcon` (or `[build] engine = "colcon"`) runs
  colcon for the whole workspace.
- **Versions are pinned.** `rosup.lock` records the commit of every source
  dependency. Commit it, and CI builds the same code with
  `rosup build --locked`.
- **System packages are installed with apt directly.** rosup asks rosdep
  which packages a key maps to, then runs `sudo apt-get install` (or
  `pip install`) only for the ones not installed yet. It prompts on a
  terminal; scripts pass `-y`.

## Keeping both

`rosup build` writes the usual `build/`, `install/` and `log/`, so
`colcon build` and `source install/setup.bash` keep working. Dependencies
rosup built live in the cache, not in `install/`; `eval "$(rosup env)"`
puts them on the path for tools you run yourself.
