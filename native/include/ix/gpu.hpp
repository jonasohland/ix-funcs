#pragma once

#include <cstddef>
#include <cstdint>

#include <cuda_runtime.h>

#include <ix/types.h>

namespace ix
{
    using Completion = ix_completion;

    // Throws an exception if the status is an error.
    void checkCuda(cudaError_t status, char const* what);

    // Sets the device of the calling thread.
    void useGpu(std::int32_t gpu);

    // Allocates GPU memory, or host memory that is registered with CUDA.
    void* allocate(std::int32_t gpu, ix_location location, std::size_t size);
    void release(std::int32_t gpu, ix_location location, void* memory) noexcept;

    // Registers existing host memory with CUDA.
    void registerMemory(std::int32_t gpu, void* memory, std::size_t size);
    void unregisterMemory(std::int32_t gpu, void* memory) noexcept;

    class Stream
    {
    public:
        explicit Stream(std::int32_t gpu);
        Stream(Stream const&) = delete;
        Stream& operator=(Stream const&) = delete;
        // Waits for the work in the stream.
        ~Stream();

        cudaStream_t native() const
        {
            return _stream;
        }

        void copy(void* target, void const* source, std::size_t size);

        // Increments the counters of the completion after the work that has been added so far.
        // The completion must exist as long as the stream.
        void signal(Completion& completion);

        // Throws an exception if work in the stream has failed. Does not wait.
        void check() const;

    private:
        std::int32_t _gpu;
        cudaStream_t _stream = nullptr;
    };
}
