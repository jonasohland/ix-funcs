add_library(ix_gpu STATIC gpu/gpu.cpp)
target_include_directories(ix_gpu PUBLIC include)
target_link_libraries(ix_gpu PUBLIC CUDA::cudart_static)

add_library(ix_av STATIC av/invert.cu)
target_include_directories(ix_av PUBLIC av/include)
target_link_libraries(ix_av PUBLIC ix_gpu)

# The boundary to Rust. Only libraries whose name ends with _capi link to it, so other
# C++ code cannot include its headers.
add_library(ix_capi STATIC capi/gpu.cpp)
target_include_directories(ix_capi PUBLIC capi/include)
target_link_libraries(ix_capi PUBLIC ix_gpu)

install(TARGETS ix_gpu ix_av ix_capi ARCHIVE DESTINATION lib)
