#include <ix/av/invert.hpp>
#include <ix/log.hpp>

namespace ix::av
{
    namespace
    {
        constexpr auto BLOCKS = 256;
        constexpr auto THREADS = 256;

        // A v210 word has three 10-bit samples. The upper two bits are zero.
        constexpr auto SAMPLE_BITS = 0x3fffffffU;

        __global__ void invertWords(std::uint32_t const* input, std::uint32_t* output, std::uint32_t count, std::uint32_t mask)
        {
            for (auto i = blockIdx.x * blockDim.x + threadIdx.x; i < count; i += gridDim.x * blockDim.x)
            {
                output[i] = input[i] ^ mask;
            }
        }
    }

    void invert(Stream& stream, Frame<Gpu> const& input, MutableFrame<Gpu> const& output, bool enabled)
    {
        auto const count = static_cast<std::uint32_t>(std::size_t{input.format.strides[0]} * input.format.height / sizeof(std::uint32_t));
        IX_LOG_TRACE("invert {} words, enabled {}", count, enabled);
        invertWords<<<BLOCKS, THREADS, 0, stream.native()>>>(static_cast<std::uint32_t const*>(input.planes[0]),
            static_cast<std::uint32_t*>(output.planes[0]),
            count,
            enabled ? SAMPLE_BITS : 0U);
        checkCuda(cudaGetLastError(), "launch invertWords");
    }
}
