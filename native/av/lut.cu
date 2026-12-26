#include <stdexcept>

#include <ix/av/lut.hpp>
#include <ix/log.hpp>

namespace ix::av
{
    namespace
    {
        constexpr auto BLOCKS = 256;
        constexpr auto THREADS = 256;

        __global__ void applyLutToGroups(LutStep step, std::uint32_t count)
        {
            for (auto i = blockIdx.x * blockDim.x + threadIdx.x; i < count; i += gridDim.x * blockDim.x)
            {
                applyLutToGroup(step, i / step.groups, i % step.groups);
            }
        }

        bool sameLayout(VideoLayout const& a, VideoLayout const& b)
        {
            return a.pixel == b.pixel && a.width == b.width && a.height == b.height && a.strides[0] == b.strides[0];
        }
    }

    void applyLut(Stream& stream,
        Frame<Gpu> const& input,
        ColorCoding const& inputCoding,
        MutableFrame<Gpu> const& output,
        ColorCoding const& outputCoding,
        Lut const& lut)
    {
        if (input.layout.pixel != IX_PIXEL_V210 || !sameLayout(input.layout, output.layout))
        {
            throw std::invalid_argument{"the frames are not v210 frames with the same layout"};
        }
        auto const step = LutStep{
            static_cast<std::uint32_t const*>(input.planes[0]),
            static_cast<std::uint32_t*>(output.planes[0]),
            inputCoding,
            outputCoding,
            lut,
            input.layout.width,
            input.layout.strides[0] / static_cast<std::uint32_t>(V210Group::WORDS * sizeof(std::uint32_t)),
        };
        IX_LOG_TRACE("apply a LUT with the size {}", lut.size);
        applyLutToGroups<<<BLOCKS, THREADS, 0, stream.native()>>>(step, step.groups * input.layout.height);
        checkCuda(cudaGetLastError(), "launch applyLutToGroups");
    }
}
