add_library(ix_video_invert STATIC video_invert.cpp)
target_link_libraries(ix_video_invert PRIVATE ix_av)
install(TARGETS ix_video_invert ARCHIVE DESTINATION lib)
