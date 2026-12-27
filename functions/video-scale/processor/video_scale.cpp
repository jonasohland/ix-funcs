#include "video_scale.hpp"

#include <algorithm>
#include <cstddef>

#include <ix/log.hpp>

#include "picture.hpp"

namespace {
ix::av::PictureScaler scaler(ix::av::ScalerKernels const &kernels,
                             ix_video_format const &input,
                             ix_video_scale_size const &output) {
  return {kernels,
          {input.width, input.height},
          {output.width, output.height},
          ix::av::sampleLimits(input.range)};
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
  auto const region = cropRegion(params.crop, input.layout);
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
