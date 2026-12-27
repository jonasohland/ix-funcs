#include <ix/av/gpu_planar.hpp>

#include <stdexcept>

#include <ix/log.hpp>

namespace ix::av {
namespace {
constexpr auto BLOCKS = 256;
constexpr auto THREADS = 256;
constexpr auto WORD_BYTES = std::uint32_t{sizeof(std::uint32_t)};

__global__ void unpackGroups(UnpackStep step, std::uint32_t groupCount) {
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x;
       i < groupCount * step.output.height; i += gridDim.x * blockDim.x) {
    unpackGroup(step, i / groupCount, i % groupCount);
  }
}

__global__ void packGroups(PackStep step, std::uint32_t groupCount) {
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x;
       i < groupCount * step.input.height; i += gridDim.x * blockDim.x) {
    packGroup(step, i / groupCount, i % groupCount);
  }
}

void check(VideoLayout const &layout, std::uint32_t width,
           std::uint32_t height) {
  if (layout.pixel != IX_PIXEL_V210 && layout.pixel != IX_PIXEL_V210A) {
    throw std::invalid_argument{"the frame is not a v210 frame"};
  }
  if (layout.width != width || layout.height != height) {
    throw std::invalid_argument{"the frames have different sizes"};
  }
}
} // namespace

void unpack(Stream &stream, Frame<Gpu> const &input,
            MutablePlanarFrame<Gpu> const &output) {
  auto const &layout = input.layout;
  check(layout, output.width, output.height);
  auto const inputHasAlpha = layout.pixel == IX_PIXEL_V210A;
  if (inputHasAlpha && output.alpha == nullptr) {
    throw std::invalid_argument{"the planar frame has no alpha channel"};
  }
  auto const step = UnpackStep{
      static_cast<std::uint32_t const *>(input.planes[0]),
      inputHasAlpha ? static_cast<std::uint32_t const *>(input.planes[1])
                    : nullptr,
      layout.strides[0] / WORD_BYTES,
      layout.strides[1] / WORD_BYTES,
      output,
  };
  IX_LOG_TRACE("unpack {}x{}", layout.width, layout.height);
  unpackGroups<<<BLOCKS, THREADS, 0, stream.native()>>>(
      step, (layout.width + V210Group::PIXELS - 1) / V210Group::PIXELS);
  checkCuda(cudaGetLastError(), "launch unpackGroups");
}

void pack(Stream &stream, PlanarFrame<Gpu> const &input,
          MutableFrame<Gpu> const &output) {
  auto const &layout = output.layout;
  check(layout, input.width, input.height);
  if ((layout.pixel == IX_PIXEL_V210A) != (input.alpha != nullptr)) {
    throw std::invalid_argument{"only one of the frames has an alpha channel"};
  }
  auto const step = PackStep{
      input,
      static_cast<std::uint32_t *>(output.planes[0]),
      static_cast<std::uint32_t *>(output.planes[1]),
      layout.strides[0] / WORD_BYTES,
      layout.strides[1] / WORD_BYTES,
  };
  IX_LOG_TRACE("pack {}x{}", layout.width, layout.height);
  packGroups<<<BLOCKS, THREADS, 0, stream.native()>>>(
      step, step.stride / V210Group::WORDS);
  checkCuda(cudaGetLastError(), "launch packGroups");
}
} // namespace ix::av
