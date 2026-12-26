ix_add_proto(ix_proto ${PROJECT_SOURCE_DIR}/proto ix/v1/media.proto)

add_library(ix_log STATIC log/log.cpp)
target_include_directories(ix_log PUBLIC include)

add_library(ix_gpu STATIC gpu/gpu.cpp)
target_include_directories(ix_gpu PUBLIC include)
target_link_libraries(ix_gpu PUBLIC ix_proto ix_log CUDA::cudart_static)
target_compile_definitions(ix_gpu PRIVATE IX_LOG_TARGET="ix_native::gpu")

add_library(ix_av STATIC av/color.cpp av/copy.cpp av/invert.cu av/lut.cu)
target_include_directories(ix_av PUBLIC av/include)
target_link_libraries(ix_av PUBLIC ix_gpu)
target_compile_definitions(ix_av PRIVATE IX_LOG_TARGET="ix_native::av")

# The boundary to Rust. Only libraries whose name ends with _capi link to it, so other
# C++ code cannot include its headers.
add_library(ix_capi STATIC capi/gpu.cpp capi/log.cpp)
target_include_directories(ix_capi PUBLIC capi/include)
target_link_libraries(ix_capi PUBLIC ix_gpu)

# Linked by the tests of the Rust crates.
add_library(ix_test STATIC test/log.cpp)
target_link_libraries(ix_test PRIVATE ix_log)
target_compile_definitions(ix_test PRIVATE IX_LOG_TARGET="ix_native::test")

add_executable(ix_test_processor_capi
    test/processor/assets.cpp
    test/processor/main.cpp
    test/processor/tables.cpp
)
target_link_libraries(ix_test_processor_capi PRIVATE ix_capi)
add_test(NAME processor COMMAND ix_test_processor_capi)

# Runs the calculations of the GPU steps on the CPU.
add_executable(ix_test_av test/av/main.cpp)
target_link_libraries(ix_test_av PRIVATE ix_av)
add_test(NAME av COMMAND ix_test_av)

install(TARGETS ix_log ix_gpu ix_av ix_capi ix_test ARCHIVE DESTINATION lib)
