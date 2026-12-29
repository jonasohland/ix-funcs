#include "jpeg_xs_encoder.h"

#include <ix/capi/processor.hpp>

#include "../jpeg_xs_encoder.hpp"

ix_processor_type const *ix_jpeg_xs_encoder() {
  static constexpr auto type
      = ix::capi::ProcessorType<JpegXsEncoder>::make("jpeg-xs-encoder");
  return &type;
}

ix_status
ix_jpeg_xs_encoder_codestream_size(ix_jpeg_xs_encoder_config const *config,
                                   size_t *size, size_t *max_size,
                                   ix_error *error) {
  return ix::capi::guarded(error, IX_ERR_INVALID_ARGUMENT, [&] {
    *size = JpegXsEncoder::codestreamSize(*config);
    *max_size = JpegXsEncoder::maxCodestreamSize(*config);
  });
}
