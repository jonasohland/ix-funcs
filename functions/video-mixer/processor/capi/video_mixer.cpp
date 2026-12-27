#include "video_mixer.h"

#include <ix/capi/processor.hpp>

#include "../video_mixer.hpp"

ix_processor_type const *ix_video_mixer() {
  static constexpr auto type
      = ix::capi::ProcessorType<VideoMixer>::make("video-mixer");
  return &type;
}
