#include "video_scale_gpu.hpp"

#include <cstddef>

#include <ix/log.hpp>

#include "picture.hpp"

namespace {
ix::av::GpuPictureScaler scaler(ix_video_format const &input,
                                ix_video_scale_size const &output) {
  return {{input.width, input.height},
          {output.width, output.height},
          sampleLimits(input)};
}
} // namespace

VideoScaleGpu::VideoScaleGpu(Config const &config)
    : _scalers{scaler(config.input, config.large),
               scaler(config.input, config.small)} {
  IX_LOG_INFO("created for {}x{} and {}x{} v210 on the GPU", config.large.width,
              config.large.height, config.small.width, config.small.height);
}

void VideoScaleGpu::process(ix::Tick const &, Params const &params,
                            Values const &, ix::Inputs in, ix::Outputs out,
                            ix::Stream &stream) {
  auto const input = in[0].video<ix::Gpu>();
  auto const region = cropRegion(params.crop, input.layout);
  for (auto i = std::size_t{0}; i < std::size(_scalers); ++i) {
    _scalers[i].scale(stream, input, region, out[i].video<ix::Gpu>());
  }
}
