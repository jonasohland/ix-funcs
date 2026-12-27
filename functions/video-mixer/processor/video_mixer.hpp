#pragma once

#include <video_mixer.native.h>
#include <video_mixer_values.native.h>

#include <ix/processor.hpp>

class VideoMixer {
public:
  using Config = ix_video_mixer_config;
  using Params = ix_video_mixer_params;
  using Values = ix_video_mixer_internal_values;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input_a", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_b", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_c", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_d", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
  static constexpr ix::Slot outputs[]
      = {{"program", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"preview", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};

  explicit VideoMixer(Config const &config);

  void process(ix::Tick const &tick, Params const &params, Values const &values,
               ix::Inputs in, ix::Outputs out, ix::Stream &stream);

private:
  void logBlackInputs(ix::Inputs in);

  // Whether an input that is needed has no picture.
  bool _isBlack[std::size(inputs)] = {};
};
