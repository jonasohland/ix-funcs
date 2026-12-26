#pragma once

#include <ix/gpu.hpp>
#include <ix/media.hpp>

namespace ix::av {
// Copies a frame without an alpha channel. Both frames have the same layout.
void copy(Stream &stream, Frame<Gpu> const &input,
          MutableFrame<Gpu> const &output);
} // namespace ix::av
