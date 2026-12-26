#pragma once

#include <ix/gpu.hpp>
#include <ix/media.hpp>

namespace ix::av {
// Inverts all samples of a v210 frame. Copies the frame if enabled is false.
void invert(Stream &stream, Frame<Gpu> const &input,
            MutableFrame<Gpu> const &output, bool enabled);
} // namespace ix::av
