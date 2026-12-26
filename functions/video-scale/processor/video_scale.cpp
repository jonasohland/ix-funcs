#include "video_scale.hpp"

#include <algorithm>
#include <cstddef>

#include <ix/log.hpp>

namespace {
ix::av::PictureScaler scaler(ix::av::ScalerKernels const &kernels,
                             ix_video_format const &input,
                             ix_video_scale_size const &output) {
  // SDI reserves four code values at both ends.
  auto const limits = input.range == IX_RANGE_FULL
                          ? ix::av::SampleLimits{0, 1023}
                          : ix::av::SampleLimits{4, 1019};
  return {kernels,
          {input.width, input.height},
          {output.width, output.height},
          limits};
}
} // namespace

VideoScale::VideoScale(Config const &config)
    : _kernels{ix::av::scalerKernels().front()}
    , _scalers{scaler(_kernels, config.input, config.large),
               scaler(_kernels, config.input, config.small)}
    , _lines{_kernels, config.input.width,
             std::max(_scalers[0].lineCount(), _scalers[1].lineCount())} {
  IX_LOG_INFO("created for {}x{} and {}x{} v210 with the {} kernels",
              config.large.width, config.large.height, config.small.width,
              config.small.height, _kernels.name);
}

void VideoScale::process(ix::Tick const &, Params const &params, Values const &,
                         ix::Inputs in, ix::Outputs out) {
  auto const input = in[0].video<ix::Host>();
  auto const width = static_cast<double>(input.layout.width);
  auto const height = static_cast<double>(input.layout.height);
  auto const region = ix::av::PictureRegion{
      params.crop.x * width, params.crop.y * height, params.crop.width * width,
      params.crop.height * height};
  for (auto i = std::size_t{0}; i < std::size(_scalers); ++i) {
    _scalers[i].setSource({input.layout.width, input.layout.height}, region);
    _scalers[i].begin(out[i].video<ix::Host>());
  }

  // Both scalers have the same region, so they need the same lines.
  auto const *data = static_cast<std::byte const *>(input.planes[0]);
  for (auto line = _scalers[0].firstLine(); line <= _scalers[0].lastLine();
       ++line) {
    auto const *words = reinterpret_cast<std::uint32_t const *>(
        data + std::size_t{line} * input.layout.strides[0]);
    _lines.add(words, input.layout.width, line);
    for (auto &scaler : _scalers) {
      scaler.advance(_lines, line);
    }
  }
}
