#include <ix/av/scaler_kernels.hpp>

#include <cassert>
#include <cstddef>
#include <vector>

#include "scaler_kernels_arm.hpp"
#include "scaler_kernels_x86.hpp"

namespace ix::av {
namespace {
void filterRows(std::span<std::int16_t const *const> rows,
                std::int16_t const *weights, std::uint32_t sampleCount,
                std::int16_t *output) {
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
      output[first + i] = toFiltered(sums[i]);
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
    output[index] = toOutput(sum, limits);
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
#ifdef __aarch64__
  kernels.push_back(NEON_KERNELS);
#endif
  kernels.push_back({"portable", v210Kernels().back(), filterRows, filterRow});
  return kernels;
}
} // namespace

std::span<ScalerKernels const> scalerKernels() {
  static auto const kernels = supportedKernels();
  return kernels;
}
} // namespace ix::av
