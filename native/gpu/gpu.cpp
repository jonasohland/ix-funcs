#include <ix/gpu.hpp>

#include <atomic>
#include <climits>
#include <stdexcept>
#include <string>

#include <linux/futex.h>
#include <sys/syscall.h>
#include <unistd.h>

#include <ix/log.hpp>
#include <ix/media.hpp>

namespace ix {
namespace {
void complete(void *data) {
  auto *completion = static_cast<Completion *>(data);
  // The owner can continue as soon as it sees the new value of finished.
  auto *wake = completion->wake;
  std::atomic_ref{completion->finished}.fetch_add(1, std::memory_order_release);
  std::atomic_ref{*wake}.fetch_add(1, std::memory_order_release);
  ::syscall(SYS_futex, wake, FUTEX_WAKE_PRIVATE, INT_MAX, nullptr, nullptr, 0);
}

std::int32_t currentGpu() {
  auto gpu = 0;
  checkCuda(cudaGetDevice(&gpu), "cudaGetDevice");
  return gpu;
}

void clear(std::int32_t gpu, void *memory, std::size_t size) {
  // The default stream would wait for the work of all streams.
  auto const stream = Stream{gpu};
  checkCuda(cudaMemsetAsync(memory, 0, size, stream.native()),
            "cudaMemsetAsync");
  checkCuda(cudaStreamSynchronize(stream.native()), "cudaStreamSynchronize");
}
} // namespace

void checkCuda(cudaError_t status, char const *what) {
  if (status != cudaSuccess) {
    throw std::runtime_error{std::string{what} + ": "
                             + cudaGetErrorString(status)};
  }
}

void useGpu(std::int32_t gpu) {
  checkCuda(cudaSetDevice(gpu), "cudaSetDevice");
}

void *allocate(std::int32_t gpu, ix_location location, std::size_t size) {
  useGpu(gpu);
  auto *memory = static_cast<void *>(nullptr);
  if (location == IX_LOCATION_GPU) {
    checkCuda(cudaMalloc(&memory, size), "cudaMalloc");
    try {
      clear(gpu, memory, size);
    } catch (...) {
      cudaFree(memory);
      throw;
    }
  } else {
    checkCuda(cudaMallocHost(&memory, size), "cudaMallocHost");
  }
  return memory;
}

void release(std::int32_t gpu, ix_location location, void *memory) noexcept {
  cudaSetDevice(gpu);
  if (location == IX_LOCATION_GPU) {
    cudaFree(memory);
  } else {
    cudaFreeHost(memory);
  }
}

void registerMemory(std::int32_t gpu, void *memory, std::size_t size) {
  useGpu(gpu);
  checkCuda(cudaHostRegister(memory, size, cudaHostRegisterDefault),
            "cudaHostRegister");
}

void unregisterMemory(std::int32_t gpu, void *memory) noexcept {
  cudaSetDevice(gpu);
  cudaHostUnregister(memory);
}

template <ix_location LOCATION>
CudaMemory<LOCATION>::CudaMemory(std::size_t size)
    : _gpu{currentGpu()}, _size{size}, _data{allocate(_gpu, LOCATION, size)} {}

template <ix_location LOCATION> CudaMemory<LOCATION>::~CudaMemory() {
  release(_gpu, LOCATION, _data);
}

template class CudaMemory<IX_LOCATION_GPU>;
template class CudaMemory<IX_LOCATION_HOST>;

Event::Event(std::int32_t gpu)
    : _gpu{gpu} {
  useGpu(gpu);
  checkCuda(cudaEventCreateWithFlags(&_event, cudaEventDisableTiming),
            "cudaEventCreateWithFlags");
}

Event::~Event() {
  cudaSetDevice(_gpu);
  cudaEventDestroy(_event);
}

Stream::Stream(std::int32_t gpu)
    : _gpu{gpu} {
  useGpu(gpu);
  checkCuda(cudaStreamCreate(&_stream), "cudaStreamCreate");
  IX_LOG_DEBUG("created a stream on GPU {}", gpu);
}

Stream::~Stream() {
  cudaSetDevice(_gpu);
  if (auto const status = cudaStreamSynchronize(_stream);
      status != cudaSuccess) {
    IX_LOG_ERROR("cudaStreamSynchronize: {}", cudaGetErrorString(status));
  }
  cudaStreamDestroy(_stream);
}

void Stream::copy(void *target, void const *source, std::size_t size) {
  useGpu(_gpu);
  checkCuda(cudaMemcpyAsync(target, source, size, cudaMemcpyDefault, _stream),
            "cudaMemcpyAsync");
}

void Stream::record(Event const &event) {
  useGpu(_gpu);
  checkCuda(cudaEventRecord(event.native(), _stream), "cudaEventRecord");
}

void Stream::wait(Event const &event) {
  useGpu(_gpu);
  checkCuda(cudaStreamWaitEvent(_stream, event.native(), 0),
            "cudaStreamWaitEvent");
}

void Stream::signal(Completion &completion) {
  useGpu(_gpu);
  checkCuda(cudaLaunchHostFunc(_stream, complete, &completion),
            "cudaLaunchHostFunc");
}

void Stream::check() const {
  useGpu(_gpu);
  if (auto const status = cudaStreamQuery(_stream);
      status != cudaErrorNotReady) {
    checkCuda(status, "cudaStreamQuery");
  }
}

void waitFor(Stream &stream, Input const &input) {
  if (input.frames != nullptr && input.frames->ready != nullptr) {
    stream.wait(*reinterpret_cast<Event const *>(input.frames->ready));
  }
}
} // namespace ix
