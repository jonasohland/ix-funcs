#include "video_lut.h"

#include <ix/capi/processor.hpp>

#include "../video_lut.hpp"

ix_processor_type const *ix_video_lut() {
  static constexpr auto type
      = ix::capi::ProcessorType<VideoLut>::make("video-lut");
  return &type;
}
