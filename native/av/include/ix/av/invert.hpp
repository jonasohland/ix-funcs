#pragma once

#include <cuda_runtime.h>

#include <ix/processor.hpp>

namespace ix::av
{
    // Inverts all samples of a v210 frame. Copies the frame if enabled is false.
    void invert(cudaStream_t stream, Frame<Gpu> const& input, MutableFrame<Gpu> const& output, bool enabled);
}
