ix_add_proto(ix_video_scale_proto ../proto video_scale.proto)

add_library(ix_video_scale STATIC picture.cpp video_scale.cpp video_scale_gpu.cpp)
target_link_libraries(ix_video_scale PUBLIC ix_video_scale_proto ix_av ix_video)
target_compile_definitions(ix_video_scale PRIVATE IX_LOG_TARGET="video_scale::processor")

add_library(ix_video_scale_capi STATIC capi/video_scale.cpp)
target_link_libraries(ix_video_scale_capi PRIVATE ix_video_scale ix_capi)

install(TARGETS ix_video_scale ix_video_scale_capi ARCHIVE DESTINATION lib)
