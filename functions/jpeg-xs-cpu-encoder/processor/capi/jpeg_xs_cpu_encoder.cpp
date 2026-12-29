#include "jpeg_xs_cpu_encoder.h"

#include <ix/capi/processor.hpp>

#include "../jpeg_xs_cpu_encoder.hpp"

ix_processor_type const *ix_jpeg_xs_cpu_encoder() {
  static constexpr auto type
      = ix::capi::ProcessorType<JpegXsCpuEncoder>::make("jpeg-xs-cpu-encoder");
  return &type;
}

ix_status ix_jpeg_xs_cpu_encoder_codestream_size(
    ix_jpeg_xs_cpu_encoder_config const *config, size_t *size, size_t *min_size,
    ix_error *error) {
  return ix::capi::guarded(error, IX_ERR_INVALID_ARGUMENT, [&] {
    JpegXsCpuEncoder::check(config->format);
    *size = JpegXsCpuEncoder::codestreamSize(*config);
    *min_size = JpegXsCpuEncoder::minCodestreamSize(*config);
  });
}
