cmake_minimum_required(VERSION 3.16)

# The project version comes from version.txt.
include($ENV{IDF_PATH}/tools/cmake/project.cmake)
idf_build_set_property(MINIMAL_BUILD ON)
project(shedwatch-esp32)
