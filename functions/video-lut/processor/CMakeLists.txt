ix_add_proto(ix_video_lut_proto ../proto video_lut.proto)

add_library(ix_video_lut STATIC video_lut.cpp)
target_link_libraries(ix_video_lut PUBLIC ix_video_lut_proto ix_av)
target_compile_definitions(ix_video_lut PRIVATE IX_LOG_TARGET="video_lut::processor")

add_library(ix_video_lut_capi STATIC capi/video_lut.cpp)
target_link_libraries(ix_video_lut_capi PRIVATE ix_video_lut ix_capi)

install(TARGETS ix_video_lut ix_video_lut_capi ARCHIVE DESTINATION lib)
