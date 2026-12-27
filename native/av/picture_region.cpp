#include <ix/av/picture_region.hpp>

#include <algorithm>
#include <cmath>

namespace ix::av {
namespace {
FilterSource filterSource(double start, double length, std::uint32_t inputSize,
                          std::uint32_t outputSize) {
  auto const step = length / outputSize;
  auto const end = static_cast<std::int64_t>(std::ceil(start + length)) - 1;
  auto const last = std::clamp<std::int64_t>(end, 0, inputSize - 1);
  auto const first = std::clamp<std::int64_t>(
      static_cast<std::int64_t>(std::floor(start)), 0, last);
  return {outputSize, start + step / 2 - 0.5, step,
          static_cast<std::uint32_t>(first), static_cast<std::uint32_t>(last)};
}
} // namespace

PictureSources pictureSources(PictureSize input, PictureRegion const &region,
                              PictureSize output) {
  auto const luma
      = filterSource(region.left, region.width, input.width, output.width);
  return {luma,
          {output.width / 2, luma.start / 2, luma.step, luma.first / 2,
           luma.last / 2},
          filterSource(region.top, region.height, input.height, output.height)};
}
} // namespace ix::av
