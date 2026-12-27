#include "video_scale_gpu.hpp"

#include <algorithm>
#include <cstddef>

#include <ix/log.hpp>

#include "picture.hpp"

namespace {
ix::av::PictureSize pictureSize(ix_video_format const &format) {
  return {format.width, format.height};
}

ix::av::PictureSize pictureSize(ix_video_scale_size const &size) {
  return {size.width, size.height};
}

std::size_t bufferSize(ix_video_scale_config const &config) {
  auto const size = [&config](ix_video_scale_size const &output) {
    return ix::av::GpuPictureScaler::bufferSize(pictureSize(config.input),
                                                pictureSize(output));
  };
  return std::max(size(config.large), size(config.small));
}
} // namespace

VideoScaleGpu::VideoScaleGpu(Config const &config)
    : _limits{ix::av::sampleLimits(config.input.range)}
    , _buffer{bufferSize(config)}
    , _scalers{
          {pictureSize(config.input), pictureSize(config.large), _buffer},
          {pictureSize(config.input), pictureSize(config.small), _buffer}} {
  IX_LOG_INFO("created for {}x{} and {}x{} v210 on the GPU", config.large.width,
              config.large.height, config.small.width, config.small.height);
}

void VideoScaleGpu::process(ix::Tick const &, Params const &params,
                            Values const &, ix::Inputs in, ix::Outputs out,
                            ix::Stream &stream) {
  auto const input = in[0].video<ix::Gpu>();
  auto const region = cropRegion(params.crop, input.layout);
  for (auto i = std::size_t{0}; i < std::size(_scalers); ++i) {
    _scalers[i].scale(stream, input, region, _limits, out[i].video<ix::Gpu>());
  }
}
