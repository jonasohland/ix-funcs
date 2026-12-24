ix_add_proto(ix_video_invert_proto ../proto video_invert.proto)

add_library(ix_video_invert STATIC video_invert.cpp)
target_link_libraries(ix_video_invert PUBLIC ix_video_invert_proto ix_av)
target_compile_definitions(ix_video_invert PRIVATE IX_LOG_TARGET="video_invert::processor")

add_library(ix_video_invert_capi STATIC capi/video_invert.cpp)
target_link_libraries(ix_video_invert_capi PRIVATE ix_video_invert ix_capi)

install(TARGETS ix_video_invert ix_video_invert_capi ARCHIVE DESTINATION lib)
