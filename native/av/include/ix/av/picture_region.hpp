#pragma once

#include <cstdint>

#include <ix/av/filter_bank.hpp>

namespace ix::av {
struct PictureSize {
  std::uint32_t width;
  std::uint32_t height;

  bool operator==(PictureSize const &) const = default;
};

// A rectangle in a picture, in pixels. It can begin and end inside of a pixel.
struct PictureRegion {
  double left;
  double top;
  double width;
  double height;

  bool operator==(PictureRegion const &) const = default;
};

// The sources of the filters that scale a region of a 4:2:2 picture.
struct PictureSources {
  FilterSource luma;
  // Cb and Cr have the positions of the even pixels.
  FilterSource chroma;
  FilterSource vertical;
};

// The region is inside of the input.
PictureSources pictureSources(PictureSize input, PictureRegion const &region,
                              PictureSize output);
} // namespace ix::av
