#include <ix/av/color.hpp>

#include <cmath>
#include <stdexcept>

namespace ix::av {
namespace {
ColorCoding withWeights(float red, float blue) {
  auto coding = ColorCoding{};
  coding.red = red;
  coding.green = 1 - red - blue;
  coding.blue = blue;
  return coding;
}

ColorCoding weights(std::uint32_t colorspace) {
  switch (colorspace) {
  case IX_COLORSPACE_BT601:
    return withWeights(0.299F, 0.114F);
  case IX_COLORSPACE_BT709:
    return withWeights(0.2126F, 0.0722F);
  case IX_COLORSPACE_BT2020:
  case IX_COLORSPACE_BT2100:
    return withWeights(0.2627F, 0.0593F);
  default:
    throw std::invalid_argument{"the color space is not known"};
  }
}
} // namespace

ColorCoding colorCoding(ix_video_color const &color) {
  auto coding = weights(color.colorspace);
  switch (color.range) {
  case IX_RANGE_NARROW:
    coding.yZero = 64;
    coding.yRange = 876;
    coding.chromaRange = 896;
    break;
  case IX_RANGE_FULL:
  case IX_RANGE_FULLPROTECT:
    coding.yZero = 0;
    coding.yRange = 1023;
    coding.chromaRange = 1023;
    break;
  default:
    throw std::invalid_argument{"the range is not known"};
  }
  // SDI reserves four code values at both ends.
  auto const reserved = color.range == IX_RANGE_FULL ? 0.0F : 4.0F;
  coding.min = reserved;
  coding.max = 1023 - reserved;
  return coding;
}

ColorCoding colorCoding(ix_video_format const &format) {
  return colorCoding(ix_video_color{.colorspace = format.colorspace,
                                    .transfer = format.transfer,
                                    .range = format.range});
}

Ink ink(ColorCoding const &coding, ix_color const &color) {
  auto const [y, cb, cr]
      = toYcbcr(coding, {color.red, color.green, color.blue});
  auto const sample = [&coding](float value) {
    return static_cast<float>(toSample(coding, value));
  };
  return {{sample(y), sample(cb), sample(cr)},
          std::fmin(std::fmax(color.opacity, 0.0F), 1.0F)};
}
} // namespace ix::av
