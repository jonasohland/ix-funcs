#include "jpeg_xs_cpu_decoder.h"

#include <ix/capi/processor.hpp>

#include "../jpeg_xs_cpu_decoder.hpp"

ix_processor_type const *ix_jpeg_xs_cpu_decoder() {
  static constexpr auto type
      = ix::capi::ProcessorType<JpegXsCpuDecoder>::make("jpeg-xs-cpu-decoder");
  return &type;
}
