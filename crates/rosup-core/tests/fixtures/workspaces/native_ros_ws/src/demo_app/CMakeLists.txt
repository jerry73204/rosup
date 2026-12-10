cmake_minimum_required(VERSION 3.8)
project(demo_app)
find_package(ament_cmake REQUIRED)
find_package(demo_lib REQUIRED)

add_executable(demo_app src/main.cpp)
target_link_libraries(demo_app demo_lib::demo_lib)
install(TARGETS demo_app DESTINATION lib/${PROJECT_NAME})
ament_package()
