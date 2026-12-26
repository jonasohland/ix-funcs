#include "scaler_kernels_x86.hpp"

#ifdef __x86_64__

#include <cassert>
#include <cstddef>

#include <immintrin.h>

// See IX_AVX2 in scaler_kernels_avx2.cpp.
#define IX_AVX512 __attribute__((target("avx512bw,avx512vl,avx512vnni")))
#define IX_AVX512_INLINE IX_AVX512 inline __attribute__((always_inline))

namespace ix::av {
namespace {
constexpr auto VECTOR_SAMPLES = std::uint32_t{32};
constexpr auto TAPS = FilterBank::TAP_GRANULARITY;
static_assert(TAPS == VECTOR_SAMPLES / 2);
static_assert(FilterBank::OUTPUT_GRANULARITY == 8);

IX_AVX512_INLINE __m512i load(std::int16_t const *samples) {
  return _mm512_loadu_si512(samples);
}

IX_AVX512_INLINE __m512i loadHalves(std::int16_t const *low,
                                    std::int16_t const *high) {
  auto const first = _mm256_loadu_si256(reinterpret_cast<__m256i const *>(low));
  auto const second
      = _mm256_loadu_si256(reinterpret_cast<__m256i const *>(high));
  return _mm512_inserti64x4(_mm512_castsi256_si512(first), second, 1);
}

// The products of two output samples, one in each half.
IX_AVX512_INLINE __m512i sumOfProducts(std::int16_t const *input,
                                       FilterBank const &filter,
                                       std::uint32_t index,
                                       std::uint32_t taps) {
  auto const *first = input + filter.start(index);
  auto const *second = input + filter.start(index + 1);
  auto const *weights = filter.weights(index);
  auto sum = _mm512_setzero_si512();
  for (auto tap = std::uint32_t{0}; tap < taps; tap += TAPS) {
    // The weights of both samples follow each other if there is one step.
    auto const pair = taps == TAPS
                          ? load(weights)
                          : loadHalves(weights + tap, weights + taps + tap);
    sum = _mm512_dpwssd_epi32(sum, loadHalves(first + tap, second + tap), pair);
  }
  return sum;
}

IX_AVX512_INLINE __m512i addPairs(__m512i a, __m512i b) {
  return _mm512_add_epi32(_mm512_unpacklo_epi32(a, b),
                          _mm512_unpackhi_epi32(a, b));
}

// `taps` is a constant for the frequent sizes.
IX_AVX512_INLINE void filterRowWith(std::int16_t const *input,
                                    FilterBank const &filter,
                                    SampleLimits limits, std::int16_t *output,
                                    std::uint32_t taps) {
  auto const min = _mm_set1_epi16(limits.min);
  auto const max = _mm_set1_epi16(limits.max);
  auto const half = _mm_set1_epi32(1 << (HORIZONTAL_SHIFT - 1));
  for (auto index = std::uint32_t{0}; index < filter.paddedOutputSize();
       index += 8) {
    auto const a = addPairs(sumOfProducts(input, filter, index, taps),
                            sumOfProducts(input, filter, index + 2, taps));
    auto const b = addPairs(sumOfProducts(input, filter, index + 4, taps),
                            sumOfProducts(input, filter, index + 6, taps));
    // The lower half has parts of the samples 0, 2, 4 and 6, the upper half of
    // 1, 3, 5 and 7.
    auto const all = _mm512_add_epi32(_mm512_unpacklo_epi64(a, b),
                                      _mm512_unpackhi_epi64(a, b));
    auto const evenParts = _mm512_castsi512_si256(all);
    auto const oddParts = _mm512_extracti64x4_epi64(all, 1);
    auto const even
        = _mm_add_epi32(_mm_add_epi32(_mm256_castsi256_si128(evenParts),
                                      _mm256_extracti128_si256(evenParts, 1)),
                        half);
    auto const odd
        = _mm_add_epi32(_mm_add_epi32(_mm256_castsi256_si128(oddParts),
                                      _mm256_extracti128_si256(oddParts, 1)),
                        half);
    auto const samples = _mm_packs_epi32(
        _mm_srai_epi32(_mm_unpacklo_epi32(even, odd), HORIZONTAL_SHIFT),
        _mm_srai_epi32(_mm_unpackhi_epi32(even, odd), HORIZONTAL_SHIFT));
    _mm_storeu_si128(reinterpret_cast<__m128i *>(output + index),
                     _mm_min_epi16(_mm_max_epi16(samples, min), max));
  }
}

IX_AVX512 void filterRow(std::int16_t const *input, FilterBank const &filter,
                         SampleLimits limits, std::int16_t *output) {
  switch (filter.paddedTaps()) {
  case TAPS:
    return filterRowWith(input, filter, limits, output, TAPS);
  case 2 * TAPS:
    return filterRowWith(input, filter, limits, output, 2 * TAPS);
  default:
    return filterRowWith(input, filter, limits, output, filter.paddedTaps());
  }
}

IX_AVX512 void filterRows(std::span<std::int16_t const *const> rows,
                          std::int16_t const *weights,
                          std::uint32_t sampleCount, std::int16_t *output) {
  constexpr auto VECTORS = std::uint32_t{2};
  static_assert(ScalerKernels::ROW_GRANULARITY == VECTORS * VECTOR_SAMPLES);
  assert(rows.size() % 2 == 0);
  assert(sampleCount % ScalerKernels::ROW_GRANULARITY == 0);
  auto const half = _mm512_set1_epi32(1 << (VERTICAL_SHIFT - 1));
  for (auto first = std::uint32_t{0}; first < sampleCount;
       first += VECTORS * VECTOR_SAMPLES) {
    __m512i low[VECTORS] = {half, half};
    __m512i high[VECTORS] = {half, half};
    for (auto row = std::size_t{0}; row < rows.size(); row += 2) {
      auto const pair = _mm512_unpacklo_epi16(
          _mm512_set1_epi16(weights[row]), _mm512_set1_epi16(weights[row + 1]));
      for (auto i = std::uint32_t{0}; i < VECTORS; ++i) {
        auto const a = load(rows[row] + first + i * VECTOR_SAMPLES);
        auto const b = load(rows[row + 1] + first + i * VECTOR_SAMPLES);
        low[i] = _mm512_dpwssd_epi32(low[i], _mm512_unpacklo_epi16(a, b), pair);
        high[i]
            = _mm512_dpwssd_epi32(high[i], _mm512_unpackhi_epi16(a, b), pair);
      }
    }
    for (auto i = std::uint32_t{0}; i < VECTORS; ++i) {
      _mm512_storeu_si512(
          output + first + i * VECTOR_SAMPLES,
          _mm512_packs_epi32(_mm512_srai_epi32(low[i], VERTICAL_SHIFT),
                             _mm512_srai_epi32(high[i], VERTICAL_SHIFT)));
    }
  }
}
} // namespace

// The kernels for v210 are those for AVX2.
ScalerKernels const AVX512_KERNELS = {"AVX-512", AVX2_KERNELS.unpack,
                                      filterRows, filterRow, AVX2_KERNELS.pack};
} // namespace ix::av

#endif
