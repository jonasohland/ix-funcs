ix_add_proto(ix_proto ${PROJECT_SOURCE_DIR}/proto ix/v1/media.proto ix/av/v1/glyph_atlas.proto)

add_library(ix_log STATIC log/log.cpp)
target_include_directories(ix_log PUBLIC include)

add_library(ix_gpu STATIC gpu/gpu.cpp)
target_include_directories(ix_gpu PUBLIC include)
target_link_libraries(ix_gpu PUBLIC ix_proto ix_log CUDA::cudart_static)
target_compile_definitions(ix_gpu PRIVATE IX_LOG_TARGET="ix_native::gpu")

add_library(ix_av STATIC av/color.cpp av/copy.cpp av/gpu_canvas.cu av/gpu_planar.cu av/gpu_scaler.cu av/gpu_text.cu
    av/invert.cu av/lut.cu av/transition.cu)
target_include_directories(ix_av PUBLIC av/include)
target_link_libraries(ix_av PUBLIC ix_gpu ix_video)
target_compile_definitions(ix_av PRIVATE IX_LOG_TARGET="ix_native::av")

# Audio code, which does not need CUDA.
add_library(ix_audio STATIC av/mix.cpp)
target_include_directories(ix_audio PUBLIC av/include)

# Video code for the CPU, which does not need CUDA.
add_library(ix_video STATIC
    av/filter_bank.cpp
    av/picture_region.cpp
    av/picture_scaler.cpp
    av/planar_v210.cpp
    av/scaler_kernels.cpp
    av/scaler_kernels_avx2.cpp
    av/scaler_kernels_avx512.cpp
    av/scaler_kernels_neon.cpp
    av/text_layout.cpp
    av/v210_kernels.cpp
    av/v210_kernels_avx2.cpp
    av/v210_kernels_neon.cpp
)
target_include_directories(ix_video PUBLIC include av/include)
target_link_libraries(ix_video PUBLIC ix_proto)

# What the functions with SVT-JPEG-XS have in common. The library has no CMake package.
find_package(Threads REQUIRED)
find_path(SVT_JPEG_XS_INCLUDE_DIR SvtJpegxs.h PATH_SUFFIXES svt-jpegxs REQUIRED)
find_library(SVT_JPEG_XS_LIBRARY SvtJpegxs REQUIRED)
add_library(ix_svt_jpeg_xs STATIC svt_jpeg_xs/svt_jpeg_xs.cpp)
target_include_directories(ix_svt_jpeg_xs PUBLIC svt_jpeg_xs/include)
target_include_directories(ix_svt_jpeg_xs SYSTEM PUBLIC ${SVT_JPEG_XS_INCLUDE_DIR})
target_link_libraries(ix_svt_jpeg_xs PUBLIC ix_video ix_log ${SVT_JPEG_XS_LIBRARY} Threads::Threads)
# An assembler file of the library does not state that it needs no executable stack.
target_link_options(ix_svt_jpeg_xs INTERFACE LINKER:-z,noexecstack)
target_compile_definitions(ix_svt_jpeg_xs PRIVATE IX_LOG_TARGET="ix_native::svt_jpeg_xs")

# The boundary to Rust. Only libraries whose name ends with _capi link to these, so other
# C++ code cannot include its headers.
add_library(ix_capi STATIC capi/log.cpp)
target_include_directories(ix_capi PUBLIC capi/include)
target_link_libraries(ix_capi PUBLIC ix_proto ix_log)

add_library(ix_capi_gpu STATIC capi/gpu.cpp)
target_link_libraries(ix_capi_gpu PUBLIC ix_capi ix_gpu)

# Linked by the tests of the Rust crates.
add_library(ix_test STATIC test/glyph_atlas.cpp test/log.cpp)
target_link_libraries(ix_test PRIVATE ix_log ix_video)
target_compile_definitions(ix_test PRIVATE IX_LOG_TARGET="ix_native::test")

add_executable(ix_test_processor_capi
    test/processor/assets.cpp
    test/processor/audio.cpp
    test/processor/data.cpp
    test/processor/main.cpp
    test/processor/tables.cpp
    test/processor/video.cpp
)
target_link_libraries(ix_test_processor_capi PRIVATE ix_capi)
add_test(NAME processor COMMAND ix_test_processor_capi)

# Runs the calculations of the GPU steps on the CPU.
add_executable(ix_test_av test/av/main.cpp)
target_link_libraries(ix_test_av PRIVATE ix_av)
add_test(NAME av COMMAND ix_test_av)

# Is skipped on a machine without a GPU.
add_executable(ix_test_gpu test/gpu/main.cpp)
target_link_libraries(ix_test_gpu PRIVATE ix_av)
add_test(NAME gpu COMMAND ix_test_gpu)
set_tests_properties(gpu PROPERTIES SKIP_RETURN_CODE 77)

add_executable(ix_test_audio test/audio/main.cpp)
target_link_libraries(ix_test_audio PRIVATE ix_audio)
add_test(NAME audio COMMAND ix_test_audio)

add_executable(ix_test_video test/video/glyph_atlas.cpp test/video/main.cpp test/video/planar.cpp)
target_link_libraries(ix_test_video PRIVATE ix_video)
add_test(NAME video COMMAND ix_test_video)

install(TARGETS ix_log ix_gpu ix_av ix_audio ix_video ix_svt_jpeg_xs ix_capi ix_capi_gpu ix_test ARCHIVE DESTINATION lib)
