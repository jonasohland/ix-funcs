ix_add_proto(ix_video_mixer_proto ../proto video_mixer.proto video_mixer_values.proto)

add_library(ix_video_mixer STATIC video_mixer.cpp)
target_link_libraries(ix_video_mixer PUBLIC ix_video_mixer_proto ix_av)
target_compile_definitions(ix_video_mixer PRIVATE IX_LOG_TARGET="video_mixer::processor")

add_library(ix_video_mixer_capi STATIC capi/video_mixer.cpp)
target_link_libraries(ix_video_mixer_capi PRIVATE ix_video_mixer ix_capi)

install(TARGETS ix_video_mixer ix_video_mixer_capi ARCHIVE DESTINATION lib)
