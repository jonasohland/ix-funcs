#pragma once

#include <cmath>
#include <cstdint>

#include <cuda_runtime.h>

#include <ix/types.h>
#include <ix/v1/media.native.h>

namespace ix::av {
// Not linear, with the transfer characteristic of the video. Black is 0 and the
// nominal white is 1.
struct Rgb {
  float r;
  float g;
  float b;
};

// 10-bit code values.
struct Ycbcr {
  float y;
  float cb;
  float cr;
};

// How RGB is coded as 10-bit YCbCr.
struct ColorCoding {
  static constexpr float CHROMA_ZERO = 512;

  // The weights of the colors in Y.
  float red;
  float green;
  float blue;
  // The code value of black, and the number of code values between black and
  // white.
  float yZero;
  float yRange;
  float chromaRange;
  // The limits of the code values.
  float min;
  float max;

  bool operator==(ColorCoding const &) const = default;
};

// A color as 10-bit code values without a fraction.
struct Ink {
  Ycbcr color;
  // From 0 to 1.
  float opacity;
};

// Throws an exception if the color space or the range is not known. FULLPROTECT
// is scaled like FULL, but does not use the code values 0 to 3 and 1020 to
// 1023.
ColorCoding colorCoding(ix_video_color const &color);
ColorCoding colorCoding(ix_video_format const &format);

Ink ink(ColorCoding const &coding, ix_color const &color);

__host__ __device__ inline Rgb toRgb(ColorCoding const &coding,
                                     Ycbcr const &color) {
  auto const y = (color.y - coding.yZero) / coding.yRange;
  auto const cb = (color.cb - ColorCoding::CHROMA_ZERO) / coding.chromaRange;
  auto const cr = (color.cr - ColorCoding::CHROMA_ZERO) / coding.chromaRange;
  auto const r = y + 2 * (1 - coding.red) * cr;
  auto const b = y + 2 * (1 - coding.blue) * cb;
  return {r, (y - coding.red * r - coding.blue * b) / coding.green, b};
}

// The result is not rounded or limited.
__host__ __device__ inline Ycbcr toYcbcr(ColorCoding const &coding,
                                         Rgb const &color) {
  auto const y
      = coding.red * color.r + coding.green * color.g + coding.blue * color.b;
  auto const cb = (color.b - y) / (2 * (1 - coding.blue));
  auto const cr = (color.r - y) / (2 * (1 - coding.red));
  return {
      coding.yZero + coding.yRange * y,
      ColorCoding::CHROMA_ZERO + coding.chromaRange * cb,
      ColorCoding::CHROMA_ZERO + coding.chromaRange * cr,
  };
}

// Rounds and limits a code value. NaN becomes the minimum.
__host__ __device__ inline std::uint32_t toSample(ColorCoding const &coding,
                                                  float value) {
  return static_cast<std::uint32_t>(fminf(fmaxf(value, coding.min), coding.max)
                                    + 0.5F);
}
} // namespace ix::av
