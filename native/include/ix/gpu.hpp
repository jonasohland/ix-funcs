#pragma once

#include <cstdint>

#include <cuda_runtime.h>

#include <ix/api.h>

namespace ix
{
    // Throws an exception if the status is an error.
    void checkCuda(cudaError_t status, char const* what);

    // Sets the device of the calling thread.
    void useGpu(std::int32_t gpu);

    cudaStream_t native(ix_stream* stream);
}
