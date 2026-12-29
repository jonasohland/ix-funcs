ix_add_proto(ix_jpeg_xs_decoder_proto ../proto jpeg_xs_decoder.proto)
find_package(ix-jxs REQUIRED)

add_library(ix_jpeg_xs_decoder STATIC jpeg_xs_decoder.cpp picture_header.cpp)
target_link_libraries(ix_jpeg_xs_decoder PUBLIC ix_jpeg_xs_decoder_proto ix_gpu ix-jxs::ix_jxs)
target_compile_definitions(ix_jpeg_xs_decoder PRIVATE IX_LOG_TARGET="jpeg_xs_decoder::processor")

add_library(ix_jpeg_xs_decoder_capi STATIC capi/jpeg_xs_decoder.cpp)
target_link_libraries(ix_jpeg_xs_decoder_capi PRIVATE ix_jpeg_xs_decoder ix_capi)

add_executable(ix_test_jpeg_xs_decoder test/main.cpp picture_header.cpp)
add_test(NAME jpeg_xs_decoder COMMAND ix_test_jpeg_xs_decoder)

install(TARGETS ix_jpeg_xs_decoder ix_jpeg_xs_decoder_capi ARCHIVE DESTINATION lib)
