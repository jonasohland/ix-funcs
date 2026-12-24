#include <ix/gpu.hpp>

#include <atomic>
#include <climits>
#include <stdexcept>
#include <string>

#include <linux/futex.h>
#include <sys/syscall.h>
#include <unistd.h>

#include <ix/error.hpp>

struct ix_stream
{
    std::int32_t gpu;
    cudaStream_t stream;
};

namespace ix
{
    void checkCuda(cudaError_t status, char const* what)
    {
        if (status != cudaSuccess)
        {
            throw std::runtime_error{std::string{what} + ": " + cudaGetErrorString(status)};
        }
    }

    void useGpu(std::int32_t gpu)
    {
        checkCuda(cudaSetDevice(gpu), "cudaSetDevice");
    }

    cudaStream_t native(ix_stream* stream)
    {
        return stream->stream;
    }

    namespace
    {
        void complete(void* data)
        {
            auto* completion = static_cast<ix_completion*>(data);
            // The owner can continue as soon as it sees the new value of finished.
            auto* wake = completion->wake;
            std::atomic_ref{completion->finished}.fetch_add(1, std::memory_order_release);
            std::atomic_ref{*wake}.fetch_add(1, std::memory_order_release);
            ::syscall(SYS_futex, wake, FUTEX_WAKE_PRIVATE, INT_MAX, nullptr, nullptr, 0);
        }
    }
}

using namespace ix;

ix_status ix_gpu_alloc(int32_t gpu, ix_location location, size_t size, void** memory, ix_error* error)
{
    return guarded(error, IX_ERR_GPU, [&] {
        useGpu(gpu);
        location == IX_LOCATION_GPU ? checkCuda(cudaMalloc(memory, size), "cudaMalloc") : checkCuda(cudaMallocHost(memory, size), "cudaMallocHost");
    });
}

void ix_gpu_free(int32_t gpu, ix_location location, void* memory)
{
    cudaSetDevice(gpu);
    location == IX_LOCATION_GPU ? cudaFree(memory) : cudaFreeHost(memory);
}

ix_status ix_gpu_register(int32_t gpu, void* memory, size_t size, ix_error* error)
{
    return guarded(error, IX_ERR_GPU, [&] {
        useGpu(gpu);
        checkCuda(cudaHostRegister(memory, size, cudaHostRegisterDefault), "cudaHostRegister");
    });
}

void ix_gpu_unregister(int32_t gpu, void* memory)
{
    cudaSetDevice(gpu);
    cudaHostUnregister(memory);
}

ix_status ix_stream_create(int32_t gpu, ix_stream** stream, ix_error* error)
{
    return guarded(error, IX_ERR_GPU, [&] {
        useGpu(gpu);
        auto handle = cudaStream_t{};
        checkCuda(cudaStreamCreate(&handle), "cudaStreamCreate");
        *stream = new ix_stream{gpu, handle};
    });
}

ix_status ix_stream_copy(ix_stream* stream, void* target, void const* source, size_t size, ix_error* error)
{
    return guarded(error, IX_ERR_GPU, [&] {
        useGpu(stream->gpu);
        checkCuda(cudaMemcpyAsync(target, source, size, cudaMemcpyDefault, stream->stream), "cudaMemcpyAsync");
    });
}

ix_status ix_stream_signal(ix_stream* stream, ix_completion* completion, ix_error* error)
{
    return guarded(error, IX_ERR_GPU, [&] {
        useGpu(stream->gpu);
        checkCuda(cudaLaunchHostFunc(stream->stream, complete, completion), "cudaLaunchHostFunc");
    });
}

ix_status ix_stream_check(ix_stream* stream, ix_error* error)
{
    return guarded(error, IX_ERR_GPU, [&] {
        useGpu(stream->gpu);
        if (auto const status = cudaStreamQuery(stream->stream); status != cudaErrorNotReady)
        {
            checkCuda(status, "cudaStreamQuery");
        }
    });
}

void ix_stream_destroy(ix_stream* stream)
{
    cudaSetDevice(stream->gpu);
    cudaStreamSynchronize(stream->stream);
    cudaStreamDestroy(stream->stream);
    delete stream;
}
