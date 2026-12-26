#include "video_invert.hpp"

#include <stdexcept>

#include <ix/av/invert.hpp>
#include <ix/log.hpp>

VideoInvert::VideoInvert(Config const &config) {
  if (config.format.pixel != IX_PIXEL_V210) {
    throw std::invalid_argument{"the pixel format is not v210"};
  }
  IX_LOG_INFO("created for {}x{} v210", config.format.width,
              config.format.height);
}

void VideoInvert::process(ix::Tick const &, Params const &params,
                          Values const &, ix::Inputs in, ix::Outputs out,
                          ix::Stream &stream) {
  ix::av::invert(stream, in[0].video<ix::Gpu>(), out[0].video<ix::Gpu>(),
                 params.enabled);
}
