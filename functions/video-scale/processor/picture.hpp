#pragma once

#include <video_scale.native.h>

#include <ix/av/picture_region.hpp>
#include <ix/av/scaler_kernels.hpp>
#include <ix/media.hpp>

ix::av::SampleLimits sampleLimits(ix_video_format const &format);

// The part of a picture in pixels.
ix::av::PictureRegion cropRegion(ix_video_scale_rect const &crop,
                                 ix::VideoLayout const &layout);
