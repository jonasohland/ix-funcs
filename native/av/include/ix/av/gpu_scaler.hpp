#pragma once

#include <cstddef>
#include <cstdint>

#include <ix/av/filter_bank.hpp>
#include <ix/av/host_device.hpp>
#include <ix/av/picture_region.hpp>
#include <ix/av/scaler_kernels.hpp>
#include <ix/av/v210.hpp>
#include <ix/gpu.hpp>
#include <ix/media.hpp>

namespace ix::av {
// The data of a FilterBank, in memory of the host or the GPU.
struct FilterView {
  std::uint32_t const *starts;
  std::int16_t const *weights;
  std::uint32_t taps;
  // The distance between the weights of two output samples.
  std::uint32_t paddedTaps;

  IX_HOST_DEVICE std::int16_t const *weightsOf(std::uint32_t index) const {
    return weights + std::size_t{index} * paddedTaps;
  }
};

// A picture is scaled in two passes. The first one is the vertical filter, and
// writes the lines of the output with the groups of the input.
struct ScaleStep {
  std::uint32_t const *input;
  // The result of the vertical filter. Each line has all samples of Y, then of
  // Cb and then of Cr.
  std::int16_t *filtered;
  std::uint32_t *output;
  FilterView vertical;
  FilterView luma;
  FilterView chroma;
  SampleLimits limits;
  // Of a line, including the padding.
  std::uint32_t inputGroups;
  std::uint32_t outputGroups;
  std::uint32_t outputWidth;

  static constexpr std::uint32_t CHROMA = V210Group::PIXELS / 2;
  // The number of samples in a group.
  static constexpr std::uint32_t SAMPLES = V210Group::PIXELS + 2 * CHROMA;

  IX_HOST_DEVICE std::int16_t *filteredLine(std::uint32_t line) const {
    return filtered + std::size_t{line} * inputGroups * SAMPLES;
  }

  IX_HOST_DEVICE std::uint32_t cbOffset() const {
    return inputGroups * V210Group::PIXELS;
  }

  IX_HOST_DEVICE std::uint32_t crOffset() const {
    return cbOffset() + inputGroups * CHROMA;
  }
};

// The vertical filter for one group of the input and one line of the output.
IX_HOST_DEVICE inline void filterVertically(ScaleStep const &step,
                                            std::uint32_t line,
                                            std::uint32_t group) {
  constexpr auto CHROMA = ScaleStep::CHROMA;
  auto const groupWords = std::size_t{step.inputGroups} * V210Group::WORDS;
  auto const *words = step.input + step.vertical.starts[line] * groupWords
                      + std::size_t{group} * V210Group::WORDS;
  auto const *weights = step.vertical.weightsOf(line);
  std::int32_t y[V210Group::PIXELS] = {};
  std::int32_t cb[CHROMA] = {};
  std::int32_t cr[CHROMA] = {};
  for (auto tap = 0U; tap < step.vertical.taps; ++tap, words += groupWords) {
    auto const weight = std::int32_t{weights[tap]};
    auto const samples = unpackV210(words);
    for (auto i = 0U; i < V210Group::PIXELS; ++i) {
      y[i] += static_cast<std::int32_t>(samples.y[i]) * weight;
    }
    for (auto i = 0U; i < CHROMA; ++i) {
      cb[i] += static_cast<std::int32_t>(samples.cb[i]) * weight;
      cr[i] += static_cast<std::int32_t>(samples.cr[i]) * weight;
    }
  }

  auto *const result = step.filteredLine(line);
  for (auto i = 0U; i < V210Group::PIXELS; ++i) {
    result[group * V210Group::PIXELS + i] = toFiltered(y[i]);
  }
  for (auto i = 0U; i < CHROMA; ++i) {
    result[step.cbOffset() + group * CHROMA + i] = toFiltered(cb[i]);
    result[step.crOffset() + group * CHROMA + i] = toFiltered(cr[i]);
  }
}

// The horizontal filter for one group of the output. Pixels after the width are
// 0.
IX_HOST_DEVICE inline void filterHorizontally(ScaleStep const &step,
                                              std::uint32_t line,
                                              std::uint32_t group) {
  auto const *const y = step.filteredLine(line);
  auto const filter = [&step](std::int16_t const *samples,
                              FilterView const &view, std::uint32_t index) {
    auto const *const first = samples + view.starts[index];
    auto const *const weights = view.weightsOf(index);
    auto sum = std::int32_t{0};
    for (auto tap = 0U; tap < view.taps; ++tap) {
      sum += std::int32_t{first[tap]} * weights[tap];
    }
    return static_cast<std::uint32_t>(toOutput(sum, step.limits));
  };

  auto const firstPixel = group * V210Group::PIXELS;
  auto result = V210Group{};
  for (auto i = 0U; i < V210Group::PIXELS && firstPixel + i < step.outputWidth;
       ++i) {
    auto const x = firstPixel + i;
    result.y[i] = filter(y, step.luma, x);
    if (i % 2 == 0) {
      result.cb[i / 2] = filter(y + step.cbOffset(), step.chroma, x / 2);
      result.cr[i / 2] = filter(y + step.crOffset(), step.chroma, x / 2);
    }
  }
  packV210(result, step.output
                       + (std::size_t{line} * step.outputGroups + group)
                             * V210Group::WORDS);
}

// A FilterBank with a copy on the GPU.
class GpuFilter {
public:
  GpuFilter(std::uint32_t maxInputSize, std::uint32_t outputSize);

  // Adds the copy to the stream. The previous copy must have finished.
  void update(Stream &stream, FilterSource const &source);

  FilterView view() const;

private:
  std::size_t weightsOffset() const { return _bank.starts().size_bytes(); }

  FilterBank _bank;
  // The starts, and then the weights.
  RegisteredMemory _host;
  GpuMemory _gpu;
};

// Scales a region of a v210 picture to a fixed size on the GPU. The results are
// the same as those of PictureScaler.
class GpuPictureScaler {
public:
  // The width of the output is even.
  GpuPictureScaler(PictureSize maxInput, PictureSize output,
                   SampleLimits limits);

  // Adds the work to the stream. The work of the previous call must have
  // finished. The region is inside of the input. The filters are calculated on
  // the host if the region or the size of the input is new.
  void scale(Stream &stream, Frame<Gpu> const &input,
             PictureRegion const &region, MutableFrame<Gpu> const &output);

private:
  void setSource(Stream &stream, PictureSize input,
                 PictureRegion const &region);

  PictureSize _maxInput;
  PictureSize _size;
  SampleLimits _limits;

  PictureSize _input = {};
  PictureRegion _region = {};
  // The groups of the input that the region needs.
  std::uint32_t _firstGroup = 0;
  std::uint32_t _groupCount = 0;
  GpuFilter _luma;
  GpuFilter _chroma;
  GpuFilter _vertical;
  GpuMemory _filtered;
};
} // namespace ix::av
