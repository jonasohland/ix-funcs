ix_add_proto(ix_jpeg_xs_encoder_proto ../proto jpeg_xs_encoder.proto)
find_package(ix-jxs REQUIRED)

add_library(ix_jpeg_xs_encoder STATIC jpeg_xs_encoder.cpp)
target_link_libraries(ix_jpeg_xs_encoder PUBLIC ix_jpeg_xs_encoder_proto ix_gpu ix-jxs::ix_jxs)
target_compile_definitions(ix_jpeg_xs_encoder PRIVATE IX_LOG_TARGET="jpeg_xs_encoder::processor")

add_library(ix_jpeg_xs_encoder_capi STATIC capi/jpeg_xs_encoder.cpp)
target_link_libraries(ix_jpeg_xs_encoder_capi PRIVATE ix_jpeg_xs_encoder ix_capi)

install(TARGETS ix_jpeg_xs_encoder ix_jpeg_xs_encoder_capi ARCHIVE DESTINATION lib)
