#pragma once

#include <video_scale.native.h>

#include <ix/av/picture_scaler.hpp>
#include <ix/processor.hpp>

class VideoScale {
public:
  using Config = ix_video_scale_config;
  using Params = ix_video_scale_params;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_HOST}};
  static constexpr ix::Slot outputs[]
      = {{"large", IX_MEDIA_VIDEO, IX_LOCATION_HOST},
         {"small", IX_MEDIA_VIDEO, IX_LOCATION_HOST}};

  explicit VideoScale(Config const &config);

  void process(ix::Tick const &tick, Params const &params, Values const &values,
               ix::Inputs in, ix::Outputs out);

private:
  ix::av::ScalerKernels const &_kernels;
  // In the order of the outputs.
  ix::av::PictureScaler _scalers[std::size(outputs)];
  ix::av::LineBuffer _lines;
};
