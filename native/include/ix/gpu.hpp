#pragma once

#include <cstddef>
#include <cstdint>

#include <cuda_runtime.h>

#include <ix/stream.hpp>
#include <ix/types.h>

namespace ix {
using Completion = ix_completion;

// Throws an exception if the status is an error.
void checkCuda(cudaError_t status, char const *what);

// Allocates GPU memory, which is filled with 0, or host memory that is
// registered with CUDA.
void *allocate(std::int32_t gpu, ix_location location, std::size_t size);
void release(std::int32_t gpu, ix_location location, void *memory) noexcept;

// Registers existing host memory with CUDA.
void registerMemory(std::int32_t gpu, void *memory, std::size_t size);
void unregisterMemory(std::int32_t gpu, void *memory) noexcept;

// Memory for the current device of the thread that creates the object.
template <ix_location LOCATION> class CudaMemory {
public:
  explicit CudaMemory(std::size_t size);
  CudaMemory(CudaMemory const &) = delete;
  CudaMemory &operator=(CudaMemory const &) = delete;
  // The work that uses the memory must have finished.
  ~CudaMemory();

  void *data() const { return _data; }

  std::size_t size() const { return _size; }

private:
  std::int32_t _gpu;
  std::size_t _size;
  void *_data;
};

using GpuMemory = CudaMemory<IX_LOCATION_GPU>;
// Host memory that is registered with CUDA. A copy from it does not block.
using RegisteredMemory = CudaMemory<IX_LOCATION_HOST>;

// A position in the work of a stream.
class Event {
public:
  explicit Event(std::int32_t gpu);
  Event(Event const &) = delete;
  Event &operator=(Event const &) = delete;
  ~Event();

  cudaEvent_t native() const { return _event; }

private:
  std::int32_t _gpu;
  cudaEvent_t _event = nullptr;
};

class Stream {
public:
  explicit Stream(std::int32_t gpu);
  Stream(Stream const &) = delete;
  Stream &operator=(Stream const &) = delete;
  // Waits for the work in the stream.
  ~Stream();

  cudaStream_t native() const { return _stream; }

  void copy(void *target, void const *source, std::size_t size);

  // The event is reached after the work that has been added so far.
  void record(Event const &event);

  // Work that is added later starts after the last recorded position of the
  // event, which can be in another stream. Does not block the caller.
  void wait(Event const &event);

  // Increments the counters of the completion after the work that has been
  // added so far. The completion must exist as long as the stream.
  void signal(Completion &completion);

  // Throws an exception if work in the stream has failed. Does not wait.
  void check() const;

private:
  std::int32_t _gpu;
  cudaStream_t _stream = nullptr;
};
} // namespace ix
