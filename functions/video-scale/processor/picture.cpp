#include "picture.hpp"

ix::av::SampleLimits sampleLimits(ix_video_format const &format) {
  // SDI reserves four code values at both ends.
  return format.range == IX_RANGE_FULL ? ix::av::SampleLimits{0, 1023}
                                       : ix::av::SampleLimits{4, 1019};
}

ix::av::PictureRegion cropRegion(ix_video_scale_rect const &crop,
                                 ix::VideoLayout const &layout) {
  auto const width = static_cast<double>(layout.width);
  auto const height = static_cast<double>(layout.height);
  return {crop.x * width, crop.y * height, crop.width * width,
          crop.height * height};
}
