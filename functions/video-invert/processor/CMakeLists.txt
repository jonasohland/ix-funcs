add_library(ix_video_invert STATIC video_invert.cpp)
target_link_libraries(ix_video_invert PUBLIC ix_av)

add_library(ix_video_invert_capi STATIC capi/video_invert.cpp)
target_link_libraries(ix_video_invert_capi PRIVATE ix_video_invert ix_capi)

install(TARGETS ix_video_invert ix_video_invert_capi ARCHIVE DESTINATION lib)
