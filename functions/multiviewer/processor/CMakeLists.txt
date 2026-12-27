ix_add_proto(ix_multiviewer_proto ../proto multiviewer.proto)

add_library(ix_multiviewer STATIC multiviewer.cpp tile.cpp)
target_link_libraries(ix_multiviewer PUBLIC ix_multiviewer_proto ix_av ix_video)
target_compile_definitions(ix_multiviewer PRIVATE IX_LOG_TARGET="multiviewer::processor")

add_library(ix_multiviewer_capi STATIC capi/multiviewer.cpp)
target_link_libraries(ix_multiviewer_capi PRIVATE ix_multiviewer ix_capi)

# Tests the code that does not need CUDA.
add_executable(ix_test_multiviewer test/main.cpp tile.cpp)
target_link_libraries(ix_test_multiviewer PRIVATE ix_multiviewer_proto ix_video)
add_test(NAME multiviewer COMMAND ix_test_multiviewer)

install(TARGETS ix_multiviewer ix_multiviewer_capi ARCHIVE DESTINATION lib)
