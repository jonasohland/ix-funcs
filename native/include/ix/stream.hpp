#pragma once

#include <cstdint>

// The parts of gpu.hpp that need no CUDA headers.
namespace ix {
class Stream;

// Sets the device of the calling thread.
void useGpu(std::int32_t gpu);
} // namespace ix
