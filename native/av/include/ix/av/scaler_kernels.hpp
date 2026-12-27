#pragma once

#include <cstdint>
#include <span>

#include <ix/av/filter_bank.hpp>
#include <ix/av/host_device.hpp>

namespace ix::av {
// The range of the code values in an output.
struct SampleLimits {
  std::int16_t min;
  std::int16_t max;
};

// The inner loops of the scaler for one instruction set. All of them have the
// same results.
//
// The vertical filter is the first one, because the horizontal filter is slower
// and then only has the lines of the output. The vertical filter keeps
// FRACTION_BITS more bits than a sample has, which the horizontal one removes.
struct ScalerKernels {
  static constexpr std::int32_t FRACTION_BITS = 4;
  // The kernels read and write up to this number of samples after the end of a
  // row of samples. They do not write after the end of v210 data.
  static constexpr std::uint32_t PADDING = 16;
  // The number of samples in filterRows is a multiple of this.
  static constexpr std::uint32_t ROW_GRANULARITY = 64;

  char const *name;

  // Separates the samples of v210 groups.
  void (*unpack)(std::uint32_t const *words, std::uint32_t groups,
                 std::int16_t *y, std::int16_t *cb, std::int16_t *cr);

  // The vertical filter. The number of rows is even.
  void (*filterRows)(std::span<std::int16_t const *const> rows,
                     std::int16_t const *weights, std::uint32_t sampleCount,
                     std::int16_t *output);

  // The horizontal filter.
  void (*filterRow)(std::int16_t const *input, FilterBank const &filter,
                    SampleLimits limits, std::int16_t *output);

  void (*pack)(std::int16_t const *y, std::int16_t const *cb,
               std::int16_t const *cr, std::uint32_t groups,
               std::uint32_t *words);
};

inline constexpr auto VERTICAL_SHIFT
    = FilterBank::WEIGHT_BITS - ScalerKernels::FRACTION_BITS;
inline constexpr auto HORIZONTAL_SHIFT
    = FilterBank::WEIGHT_BITS + ScalerKernels::FRACTION_BITS;

// Shifts a sum of products with rounding and limits the result.
template <std::int32_t SHIFT>
IX_HOST_DEVICE inline std::int16_t roundedSample(std::int32_t sum,
                                                 SampleLimits limits) {
  auto const value = (sum + (1 << (SHIFT - 1))) >> SHIFT;
  auto const atLeastMin = value < limits.min ? limits.min : value;
  return static_cast<std::int16_t>(atLeastMin > limits.max ? limits.max
                                                           : atLeastMin);
}

// The result of the vertical filter.
IX_HOST_DEVICE inline std::int16_t toFiltered(std::int32_t sum) {
  return roundedSample<VERTICAL_SHIFT>(sum, {INT16_MIN, INT16_MAX});
}

// The result of the horizontal filter.
IX_HOST_DEVICE inline std::int16_t toOutput(std::int32_t sum,
                                            SampleLimits limits) {
  return roundedSample<HORIZONTAL_SHIFT>(sum, limits);
}

// The kernels that this CPU can use, with the fastest ones first. The last ones
// are portable.
std::span<ScalerKernels const> scalerKernels();
} // namespace ix::av
