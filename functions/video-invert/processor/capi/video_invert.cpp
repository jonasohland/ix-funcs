#include "video_invert.h"

#include <ix/capi/processor.hpp>

#include "../video_invert.hpp"

ix_processor_type const *ix_video_invert() {
  static constexpr auto type
      = ix::capi::ProcessorType<VideoInvert>::make("video-invert");
  return &type;
}
