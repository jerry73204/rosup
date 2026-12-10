cmake_minimum_required(VERSION 3.8)
project(demo_lib)
find_package(ament_cmake REQUIRED)

add_library(demo_lib src/demo_lib.cpp)
target_include_directories(demo_lib PUBLIC
  $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
  $<INSTALL_INTERFACE:include>)

install(DIRECTORY include/ DESTINATION include)
install(TARGETS demo_lib EXPORT export_demo_lib
  ARCHIVE DESTINATION lib LIBRARY DESTINATION lib RUNTIME DESTINATION bin)
ament_export_targets(export_demo_lib HAS_LIBRARY_TARGET)
ament_export_include_directories(include)
ament_package()
