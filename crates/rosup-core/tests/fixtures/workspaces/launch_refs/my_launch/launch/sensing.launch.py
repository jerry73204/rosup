from launch import LaunchDescription
from launch_ros.actions import Node
from launch_ros.substitutions import FindPackageShare
from ament_index_python.packages import get_package_share_directory


def generate_launch_description():
    """Like FindPackageShare('docstring_pkg') in the docs."""
    # Node(package='comment_pkg')
    share = get_package_share_directory("sensor_config")
    return LaunchDescription([
        Node(package='lidar_driver', executable='driver'),
        FindPackageShare(package="lidar_description"),
        Node(
            package='camera_driver',
            condition=IfCondition(LaunchConfiguration('use_camera')),
        ),
    ])
