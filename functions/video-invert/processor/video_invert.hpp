#pragma once

#include <video_invert.native.h>

#include <ix/processor.hpp>

class VideoInvert {
public:
  using Config = ix_video_invert_config;
  using Params = ix_video_invert_params;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};

  explicit VideoInvert(Config const &config);

  void process(ix::Tick const &tick, Params const &params, Values const &values,
               ix::Inputs in, ix::Outputs out, ix::Stream &stream);
};
