#pragma once

#include <cstdint>

// The parts of gpu.hpp that need no CUDA headers.
namespace ix {
class Event;
class Stream;
struct Input;

// Sets the device of the calling thread.
void useGpu(std::int32_t gpu);

// Work that is added to the stream later starts after the frame of the input
// has been copied to the GPU.
void waitFor(Stream &stream, Input const &input);
} // namespace ix
