#pragma once

#include <video_scale.native.h>

#include <ix/av/gpu_scaler.hpp>
#include <ix/processor.hpp>

class VideoScaleGpu {
public:
  using Config = ix_video_scale_config;
  using Params = ix_video_scale_params;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
  static constexpr ix::Slot outputs[]
      = {{"large", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"small", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};

  explicit VideoScaleGpu(Config const &config);

  void process(ix::Tick const &tick, Params const &params, Values const &values,
               ix::Inputs in, ix::Outputs out, ix::Stream &stream);

private:
  ix::av::SampleLimits _limits;
  // Both scalers use it.
  ix::GpuMemory _buffer;
  // In the order of the outputs.
  ix::av::GpuPictureScaler _scalers[std::size(outputs)];
};
