#include <ix/av/scaler_kernels.hpp>

#include <algorithm>
#include <cassert>
#include <cstddef>
#include <limits>
#include <vector>

#include <ix/av/v210.hpp>

#include "scaler_kernels_x86.hpp"

namespace ix::av {
namespace {
std::int32_t shiftRounded(std::int32_t value, std::int32_t shift) {
  return (value + (1 << (shift - 1))) >> shift;
}

void unpack(std::uint32_t const *words, std::uint32_t groups, std::int16_t *y,
            std::int16_t *cb, std::int16_t *cr) {
  for (auto i = std::uint32_t{0}; i < groups; ++i) {
    auto const group = unpackV210(words + std::size_t{i} * V210Group::WORDS);
    y = std::ranges::copy(group.y, y).out;
    cb = std::ranges::copy(group.cb, cb).out;
    cr = std::ranges::copy(group.cr, cr).out;
  }
}

void filterRows(std::span<std::int16_t const *const> rows,
                std::int16_t const *weights, std::uint32_t sampleCount,
                std::int16_t *output) {
  using Limits = std::numeric_limits<std::int16_t>;
  constexpr auto BLOCK = ScalerKernels::ROW_GRANULARITY;
  assert(sampleCount % BLOCK == 0);
  for (auto first = std::uint32_t{0}; first < sampleCount; first += BLOCK) {
    std::int32_t sums[BLOCK] = {};
    for (auto row = std::size_t{0}; row < rows.size(); ++row) {
      auto const *samples = rows[row] + first;
      auto const weight = std::int32_t{weights[row]};
      for (auto i = std::uint32_t{0}; i < BLOCK; ++i) {
        sums[i] += samples[i] * weight;
      }
    }
    for (auto i = std::uint32_t{0}; i < BLOCK; ++i) {
      output[first + i] = static_cast<std::int16_t>(std::clamp<std::int32_t>(
          shiftRounded(sums[i], VERTICAL_SHIFT), Limits::min(), Limits::max()));
    }
  }
}

void filterRow(std::int16_t const *input, FilterBank const &filter,
               SampleLimits limits, std::int16_t *output) {
  for (auto index = std::uint32_t{0}; index < filter.outputSize(); ++index) {
    auto const *samples = input + filter.start(index);
    auto const *weights = filter.weights(index);
    auto sum = std::int32_t{0};
    for (auto tap = std::uint32_t{0}; tap < filter.paddedTaps(); ++tap) {
      sum += std::int32_t{samples[tap]} * weights[tap];
    }
    output[index] = static_cast<std::int16_t>(std::clamp<std::int32_t>(
        shiftRounded(sum, HORIZONTAL_SHIFT), limits.min, limits.max));
  }
}

void pack(std::int16_t const *y, std::int16_t const *cb, std::int16_t const *cr,
          std::uint32_t groups, std::uint32_t *words) {
  for (auto i = std::uint32_t{0}; i < groups; ++i) {
    auto group = V210Group{};
    y = std::ranges::copy_n(y, V210Group::PIXELS, group.y).in;
    cb = std::ranges::copy_n(cb, V210Group::PIXELS / 2, group.cb).in;
    cr = std::ranges::copy_n(cr, V210Group::PIXELS / 2, group.cr).in;
    packV210(group, words + std::size_t{i} * V210Group::WORDS);
  }
}

std::vector<ScalerKernels> supportedKernels() {
  auto kernels = std::vector<ScalerKernels>{};
#ifdef __x86_64__
  if (__builtin_cpu_supports("avx512bw") && __builtin_cpu_supports("avx512vl")
      && __builtin_cpu_supports("avx512vnni")) {
    kernels.push_back(AVX512_KERNELS);
  }
  if (__builtin_cpu_supports("avx2")) {
    kernels.push_back(AVX2_KERNELS);
  }
#endif
  kernels.push_back({"portable", unpack, filterRows, filterRow, pack});
  return kernels;
}
} // namespace

std::span<ScalerKernels const> scalerKernels() {
  static auto const kernels = supportedKernels();
  return kernels;
}
} // namespace ix::av
