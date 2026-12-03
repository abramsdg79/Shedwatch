cmake_minimum_required(VERSION 3.16)
project(sw_core_test C)
enable_testing()

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_C_EXTENSIONS OFF)

find_package(Python3 REQUIRED COMPONENTS Interpreter)

# The expected values come from vectors/hmac.json (made with Python's hmac); the
# header is regenerated from it on every build so the two cannot drift.
set(VEC ${CMAKE_CURRENT_SOURCE_DIR}/../vectors)
add_custom_command(
  OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/hmac_vectors.h
  COMMAND ${Python3_EXECUTABLE} ${VEC}/hmac_to_header.py ${VEC}/hmac.json ${CMAKE_CURRENT_BINARY_DIR}/hmac_vectors.h
  DEPENDS ${VEC}/hmac.json ${VEC}/hmac_to_header.py)

add_library(sw_core STATIC
  ../components/core/hex.c ../components/core/token.c ../components/core/mac.c ../components/core/nonce.c
  ../components/core/trial.c ../components/core/crash.c ../components/core/wifi.c
  ../components/core/line.c ../components/core/boot.c ../components/core/command.c
  ../components/core/auth.c ../components/core/image.c)
target_include_directories(sw_core PUBLIC ../components/core/include)
target_compile_options(sw_core PRIVATE -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=all)

add_executable(sw_test test.c sha256.c ${CMAKE_CURRENT_BINARY_DIR}/hmac_vectors.h)
target_include_directories(sw_test PRIVATE ${CMAKE_CURRENT_BINARY_DIR})
target_compile_options(sw_test PRIVATE -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=all)
target_link_libraries(sw_test sw_core -fsanitize=address,undefined)
add_test(NAME sw_test COMMAND sw_test)
