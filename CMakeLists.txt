cmake_minimum_required(VERSION 3.28)
project(ix-funcs LANGUAGES CXX CUDA)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CUDA_STANDARD 20)
set(CMAKE_CXX_SCAN_FOR_MODULES OFF)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
# Cargo links the libraries from this directory.
set(CMAKE_ARCHIVE_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/lib)
add_compile_options($<$<COMPILE_LANGUAGE:CXX>:-Wall> $<$<COMPILE_LANGUAGE:CXX>:-Wextra>)

# File names in log messages are relative to the repository.
set(prefix_map -fmacro-prefix-map=${CMAKE_SOURCE_DIR}/=)
add_compile_options($<$<COMPILE_LANGUAGE:CXX>:${prefix_map}> $<$<COMPILE_LANGUAGE:CUDA>:-Xcompiler=${prefix_map}>)

find_package(CUDAToolkit REQUIRED)
include(cmake/IxProto.cmake)

enable_testing()
add_subdirectory(native)
add_subdirectory(functions/audio-matrix/processor)
add_subdirectory(functions/jpeg-xs-cpu-decoder/processor)
add_subdirectory(functions/jpeg-xs-cpu-encoder/processor)
add_subdirectory(functions/jpeg-xs-decoder/processor)
add_subdirectory(functions/jpeg-xs-encoder/processor)
add_subdirectory(functions/multiviewer/processor)
add_subdirectory(functions/video-invert/processor)
add_subdirectory(functions/video-lut/processor)
add_subdirectory(functions/video-mixer/processor)
add_subdirectory(functions/video-scale/processor)
