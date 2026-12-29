#pragma once

#include <cstdint>
#include <string>

#include <SvtJpegxs.h>

#include <ix/av/planar.hpp>

// What the encoder and the decoder with SVT-JPEG-XS have in common.
namespace ix::svt {
// The library has two threads that only distribute and collect the slices of a
// frame. Its number of threads includes them.
inline constexpr auto CONTROL_THREADS = std::uint32_t{2};

// Writes the messages of the library to the log with the level debug. It has to
// be called before the library writes the first message.
void useLog();

std::string toText(SvtJxsErrorType_t error);

// The frame has no alpha channel.
svt_jpeg_xs_image_buffer_t toImage(av::MutablePlanarFrame<Host> const &frame);
} // namespace ix::svt
