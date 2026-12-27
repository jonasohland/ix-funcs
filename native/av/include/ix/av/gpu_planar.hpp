#pragma once

#include <cstddef>
#include <cstdint>

#include <ix/av/host_device.hpp>
#include <ix/av/planar.hpp>
#include <ix/av/v210.hpp>
#include <ix/gpu.hpp>
#include <ix/media.hpp>

namespace ix::av {
// The conversion of one group of six pixels. The planes of a v210 frame have
// strides in words.
struct UnpackStep {
  std::uint32_t const *words;
  // Null if the input has no alpha channel. The one of the output is then
  // opaque.
  std::uint32_t const *alphaWords;
  std::uint32_t stride;
  std::uint32_t alphaStride;
  MutablePlanarFrame<Gpu> output;
};

struct PackStep {
  PlanarFrame<Gpu> input;
  std::uint32_t *words;
  std::uint32_t *alphaWords;
  std::uint32_t stride;
  std::uint32_t alphaStride;
};

IX_HOST_DEVICE inline void
unpackGroup(UnpackStep const &step, std::uint32_t line, std::uint32_t group) {
  constexpr auto PIXELS = V210Group::PIXELS;
  auto const samples = unpackV210(step.words + std::size_t{line} * step.stride
                                  + std::size_t{group} * V210Group::WORDS);
  auto const first = std::size_t{group} * PIXELS;
  auto *const y = step.output.yLine(line) + first;
  auto *const cb = step.output.cbLine(line) + first / 2;
  auto *const cr = step.output.crLine(line) + first / 2;
  for (auto i = 0U; i < PIXELS; ++i) {
    y[i] = static_cast<std::int16_t>(samples.y[i]);
  }
  for (auto i = 0U; i < PIXELS / 2; ++i) {
    cb[i] = static_cast<std::int16_t>(samples.cb[i]);
    cr[i] = static_cast<std::int16_t>(samples.cr[i]);
  }

  if (step.output.alpha == nullptr) {
    return;
  }
  auto *const alpha = step.output.alphaLine(line) + first;
  for (auto i = 0U; i < PIXELS; i += V210Alpha::PIXELS) {
    // The last group can have more pixels than the line has words for alpha.
    auto const word = (first + i) / V210Alpha::PIXELS;
    auto const valid = step.alphaWords != nullptr && word < step.alphaStride;
    unpackV210Alpha(
        valid ? step.alphaWords[std::size_t{line} * step.alphaStride + word]
              : 0x3fffffffU,
        alpha + i);
  }
}

// Pixels after the width are 0.
IX_HOST_DEVICE inline void packGroup(PackStep const &step, std::uint32_t line,
                                     std::uint32_t group) {
  constexpr auto PIXELS = V210Group::PIXELS;
  auto const first = std::size_t{group} * PIXELS;
  auto const width = step.input.width;
  auto const *const y = step.input.yLine(line);
  auto const *const cb = step.input.cbLine(line);
  auto const *const cr = step.input.crLine(line);
  auto samples = V210Group{};
  for (auto i = 0U; i < PIXELS && first + i < width; ++i) {
    auto const x = first + i;
    samples.y[i] = static_cast<std::uint32_t>(y[x]);
    if (i % 2 == 0) {
      samples.cb[i / 2] = static_cast<std::uint32_t>(cb[x / 2]);
      samples.cr[i / 2] = static_cast<std::uint32_t>(cr[x / 2]);
    }
  }
  packV210(samples, step.words + std::size_t{line} * step.stride
                        + std::size_t{group} * V210Group::WORDS);

  if (step.input.alpha == nullptr) {
    return;
  }
  auto const *const alpha = step.input.alphaLine(line);
  for (auto x = first; x < first + PIXELS && x < width;
       x += V210Alpha::PIXELS) {
    step.alphaWords[std::size_t{line} * step.alphaStride
                    + x / V210Alpha::PIXELS]
        = packV210Alpha(alpha + x, static_cast<std::uint32_t>(width - x));
  }
}

// A picture on the GPU. The memory is allocated in the constructor.
class GpuPlanarBuffer {
public:
  explicit GpuPlanarBuffer(PlanarLayout const &layout)
      : _layout{layout}, _memory{layout.sampleCount() * sizeof(std::int16_t)} {}

  PlanarLayout const &layout() const { return _layout; }

  MutablePlanarFrame<Gpu> frame() const {
    return MutablePlanarFrame<Gpu>::at(
        _layout, static_cast<std::int16_t *>(_memory.data()));
  }

private:
  PlanarLayout _layout;
  GpuMemory _memory;
};

// Conversions of complete pictures between v210 or v210a and planar frames of
// the same size. They add the work to the stream, and have the same results and
// the same rules for alpha as the functions in planar_v210.hpp.
void unpack(Stream &stream, Frame<Gpu> const &input,
            MutablePlanarFrame<Gpu> const &output);
void pack(Stream &stream, PlanarFrame<Gpu> const &input,
          MutableFrame<Gpu> const &output);
} // namespace ix::av
