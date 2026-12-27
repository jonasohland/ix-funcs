#include "picture.hpp"

ix::av::PictureRegion cropRegion(ix_video_scale_rect const &crop,
                                 ix::VideoLayout const &layout) {
  auto const width = static_cast<double>(layout.width);
  auto const height = static_cast<double>(layout.height);
  return {crop.x * width, crop.y * height, crop.width * width,
          crop.height * height};
}
