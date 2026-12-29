#include "jpeg_xs_decoder.h"

#include <ix/capi/processor.hpp>

#include "../jpeg_xs_decoder.hpp"

ix_processor_type const *ix_jpeg_xs_decoder() {
  static constexpr auto type
      = ix::capi::ProcessorType<JpegXsDecoder>::make("jpeg-xs-decoder");
  return &type;
}
