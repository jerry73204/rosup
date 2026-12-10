#!/usr/bin/env bash
# Build a workspace (default: the native_ros_ws fixture) with colcon and
# with `rosup build --native`, then compare the install trees: file lists,
# file contents, and `ros2 run` of the results. Needs /opt/ros/humble.
set -euo pipefail
SYM=${SYM:-}
ROSUP=${ROSUP:-$PWD/target/debug/rosup}
FIX=${1:-$PWD/crates/rosup-core/tests/fixtures/workspaces/native_ros_ws}
W=$(mktemp -d -p "$PWD/tmp" cmp.XXXX)
cp -r "$FIX" "$W/colcon"; cp -r "$FIX" "$W/native"
[ -z "$SYM" ] && printf '\n[build]\nsymlink-install = false\n' >> "$W/native/rosup.toml"

( cd "$W/colcon" && env -i HOME="$HOME" PATH=/usr/bin:/bin bash -c "source /opt/ros/humble/setup.bash && colcon build $SYM --event-handlers console_cohesion- >/dev/null 2>&1" ) || { echo "colcon build failed"; exit 1; }
( cd "$W/native" && env -i HOME="$HOME" PATH=/usr/bin:/bin "$ROSUP" build --native --no-resolve ${SYM:+} 2>&1 | tail -3 )
list() { (cd "$1" && find . \( -type f -o -type l \) -printf '%y %p\n' | sed 's/^f /F /;s/^l /L /' | sort); }
list "$W/colcon/install" > "$W/colcon.txt"; list "$W/native/install" > "$W/native.txt"
echo "== only in colcon"; comm -23 "$W/colcon.txt" "$W/native.txt"
echo "== only in native"; comm -13 "$W/colcon.txt" "$W/native.txt"
echo "== content differences (regular files present in both)"
(cd "$W/colcon/install" && find . -type f ! -name '*.pyc' ! -name 'RECORD' ! -name '*.log' | sort) | while read -r f; do
  [ -f "$W/native/install/$f" ] || continue
  a=$(sed "s#$W/colcon#W#g" "$W/colcon/install/$f" 2>/dev/null | md5sum); b=$(sed "s#$W/native#W#g" "$W/native/install/$f" 2>/dev/null | md5sum)
  [ "$a" = "$b" ] || echo "differs: $f"
done
echo "== runtime"
env -i HOME="$HOME" PATH=/usr/bin:/bin bash -c "source $W/native/install/setup.bash && ros2 run demo_app demo_app && ros2 run demo_py hello && python3 -c 'import demo_py; print(demo_py.__file__)'"
echo "dir: $W"
