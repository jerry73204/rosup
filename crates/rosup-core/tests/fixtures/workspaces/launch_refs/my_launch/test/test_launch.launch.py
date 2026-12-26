# Tests are not scanned.
from launch_ros.actions import Node
Node(package='test_only_pkg', executable='x')
