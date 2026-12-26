ix_add_proto(ix_audio_matrix_proto ../proto audio_matrix.proto)

add_library(ix_audio_matrix STATIC audio_matrix.cpp)
target_link_libraries(ix_audio_matrix PUBLIC ix_audio_matrix_proto ix_proto ix_audio ix_log)
target_compile_definitions(ix_audio_matrix PRIVATE IX_LOG_TARGET="audio_matrix::processor")

add_library(ix_audio_matrix_capi STATIC capi/audio_matrix.cpp)
target_link_libraries(ix_audio_matrix_capi PRIVATE ix_audio_matrix ix_capi)

install(TARGETS ix_audio_matrix ix_audio_matrix_capi ARCHIVE DESTINATION lib)
