#include "video_scale.h"

#include <ix/capi/processor.hpp>

#include "../video_scale.hpp"
#include "../video_scale_gpu.hpp"

ix_processor_type const *ix_video_scale() {
  static constexpr auto type
      = ix::capi::ProcessorType<VideoScale>::make("video-scale");
  return &type;
}

ix_processor_type const *ix_video_scale_gpu() {
  static constexpr auto type
      = ix::capi::ProcessorType<VideoScaleGpu>::make("video-scale-gpu");
  return &type;
}
