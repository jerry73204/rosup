cmake_minimum_required(VERSION 3.8)
project(cpp_pkg)
find_package(ament_cmake REQUIRED)
add_executable(cpp_node src/node.cpp)
rclcpp_components_register_node(cpp_component
  PLUGIN "cpp_pkg::Component"
  EXECUTABLE ${PROJECT_NAME}_component)
ament_package()
