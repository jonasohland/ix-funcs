#include "scaler_kernels_x86.hpp"

#ifdef __x86_64__

#include <cassert>
#include <cstddef>

#include <immintrin.h>

// Only these functions are compiled for AVX2. With a compiler option for the
// file, functions from other headers could be compiled for AVX2 and then be
// used on a CPU without it.
#define IX_AVX2 __attribute__((target("avx2")))
#define IX_AVX2_INLINE IX_AVX2 inline __attribute__((always_inline))

namespace ix::av {
namespace {
constexpr auto VECTOR_SAMPLES = std::uint32_t{16};
static_assert(FilterBank::TAP_GRANULARITY == VECTOR_SAMPLES);
static_assert(FilterBank::OUTPUT_GRANULARITY == 8);

// A v210 group fits into 128 bits. Two of its words, `low`, have the samples
//   Cb0 Y0 | Y1 Cb1 | Cr1 Y3 | Y4 Cr2
// and the third samples of the words, `high`, are
//   Cr0 0 | Y2 0 | Cb2 0 | Y5 0

IX_AVX2_INLINE __m256i load(std::int16_t const *samples) {
  return _mm256_loadu_si256(reinterpret_cast<__m256i const *>(samples));
}

IX_AVX2_INLINE __m128i loadHalf(std::int16_t const *samples) {
  return _mm_loadu_si128(reinterpret_cast<__m128i const *>(samples));
}

IX_AVX2_INLINE __m128i loadQuarter(std::int16_t const *samples) {
  return _mm_loadl_epi64(reinterpret_cast<__m128i const *>(samples));
}

IX_AVX2 void unpack(std::uint32_t const *words, std::uint32_t groups,
                    std::int16_t *y, std::int16_t *cb, std::int16_t *cr) {
  auto const mask = _mm_set1_epi32(0x3ff);
  auto const lumaLow = _mm_setr_epi8(2, 3, 4, 5, -1, -1, 10, 11, 12, 13, -1, -1,
                                     -1, -1, -1, -1);
  auto const lumaHigh = _mm_setr_epi8(-1, -1, -1, -1, 4, 5, -1, -1, -1, -1, 12,
                                      13, -1, -1, -1, -1);
  auto const chromaLow
      = _mm_setr_epi8(0, 1, 6, 7, -1, -1, -1, -1, -1, -1, 8, 9, 14, 15, -1, -1);
  auto const chromaHigh = _mm_setr_epi8(-1, -1, -1, -1, 8, 9, -1, -1, 0, 1, -1,
                                        -1, -1, -1, -1, -1);
  for (auto i = std::uint32_t{0}; i < groups; ++i) {
    auto const group
        = _mm_loadu_si128(reinterpret_cast<__m128i const *>(words) + i);
    auto const low = _mm_or_si128(
        _mm_and_si128(group, mask),
        _mm_slli_epi32(_mm_and_si128(_mm_srli_epi32(group, 10), mask), 16));
    auto const high = _mm_and_si128(_mm_srli_epi32(group, 20), mask);
    auto const luma = _mm_or_si128(_mm_shuffle_epi8(low, lumaLow),
                                   _mm_shuffle_epi8(high, lumaHigh));
    auto const chroma = _mm_or_si128(_mm_shuffle_epi8(low, chromaLow),
                                     _mm_shuffle_epi8(high, chromaHigh));
    _mm_storeu_si128(reinterpret_cast<__m128i *>(y + std::size_t{i} * 6), luma);
    _mm_storel_epi64(reinterpret_cast<__m128i *>(cb + std::size_t{i} * 3),
                     chroma);
    _mm_storel_epi64(reinterpret_cast<__m128i *>(cr + std::size_t{i} * 3),
                     _mm_srli_si128(chroma, 8));
  }
}

IX_AVX2_INLINE __m256i sumOfProducts(std::int16_t const *samples,
                                     std::int16_t const *weights,
                                     std::uint32_t taps) {
  auto sum = _mm256_madd_epi16(load(samples), load(weights));
  for (auto tap = VECTOR_SAMPLES; tap < taps; tap += VECTOR_SAMPLES) {
    sum = _mm256_add_epi32(
        sum, _mm256_madd_epi16(load(samples + tap), load(weights + tap)));
  }
  return sum;
}

// Calculates four output samples as 32-bit values.
IX_AVX2_INLINE __m128i filterFour(std::int16_t const *input,
                                  FilterBank const &filter, std::uint32_t index,
                                  std::uint32_t taps) {
  __m256i sums[4];
  for (auto i = std::uint32_t{0}; i < 4; ++i) {
    sums[i] = sumOfProducts(input + filter.start(index + i),
                            filter.weights(index + i), taps);
  }
  auto const all = _mm256_hadd_epi32(_mm256_hadd_epi32(sums[0], sums[1]),
                                     _mm256_hadd_epi32(sums[2], sums[3]));
  auto const total = _mm_add_epi32(_mm256_castsi256_si128(all),
                                   _mm256_extracti128_si256(all, 1));
  auto const half = _mm_set1_epi32(1 << (HORIZONTAL_SHIFT - 1));
  return _mm_srai_epi32(_mm_add_epi32(total, half), HORIZONTAL_SHIFT);
}

// `taps` is a constant for the frequent sizes.
IX_AVX2_INLINE void filterRowWith(std::int16_t const *input,
                                  FilterBank const &filter, SampleLimits limits,
                                  std::int16_t *output, std::uint32_t taps) {
  auto const min = _mm_set1_epi16(limits.min);
  auto const max = _mm_set1_epi16(limits.max);
  for (auto index = std::uint32_t{0}; index < filter.paddedOutputSize();
       index += 8) {
    auto const samples
        = _mm_packs_epi32(filterFour(input, filter, index, taps),
                          filterFour(input, filter, index + 4, taps));
    _mm_storeu_si128(reinterpret_cast<__m128i *>(output + index),
                     _mm_min_epi16(_mm_max_epi16(samples, min), max));
  }
}

IX_AVX2 void filterRow(std::int16_t const *input, FilterBank const &filter,
                       SampleLimits limits, std::int16_t *output) {
  switch (filter.paddedTaps()) {
  case VECTOR_SAMPLES:
    return filterRowWith(input, filter, limits, output, VECTOR_SAMPLES);
  case 2 * VECTOR_SAMPLES:
    return filterRowWith(input, filter, limits, output, 2 * VECTOR_SAMPLES);
  default:
    return filterRowWith(input, filter, limits, output, filter.paddedTaps());
  }
}

IX_AVX2 void filterRows(std::span<std::int16_t const *const> rows,
                        std::int16_t const *weights, std::uint32_t sampleCount,
                        std::int16_t *output) {
  constexpr auto VECTORS = std::uint32_t{2};
  assert(rows.size() % 2 == 0);
  assert(sampleCount % (VECTORS * VECTOR_SAMPLES) == 0);
  auto const half = _mm256_set1_epi32(1 << (VERTICAL_SHIFT - 1));
  for (auto first = std::uint32_t{0}; first < sampleCount;
       first += VECTORS * VECTOR_SAMPLES) {
    __m256i low[VECTORS] = {half, half};
    __m256i high[VECTORS] = {half, half};
    for (auto row = std::size_t{0}; row < rows.size(); row += 2) {
      auto const pair = _mm256_unpacklo_epi16(
          _mm256_set1_epi16(weights[row]), _mm256_set1_epi16(weights[row + 1]));
      for (auto i = std::uint32_t{0}; i < VECTORS; ++i) {
        auto const a = load(rows[row] + first + i * VECTOR_SAMPLES);
        auto const b = load(rows[row + 1] + first + i * VECTOR_SAMPLES);
        low[i] = _mm256_add_epi32(
            low[i], _mm256_madd_epi16(_mm256_unpacklo_epi16(a, b), pair));
        high[i] = _mm256_add_epi32(
            high[i], _mm256_madd_epi16(_mm256_unpackhi_epi16(a, b), pair));
      }
    }
    for (auto i = std::uint32_t{0}; i < VECTORS; ++i) {
      // Restores the order that the unpack instructions have changed.
      _mm256_storeu_si256(
          reinterpret_cast<__m256i *>(output + first + i * VECTOR_SAMPLES),
          _mm256_packs_epi32(_mm256_srai_epi32(low[i], VERTICAL_SHIFT),
                             _mm256_srai_epi32(high[i], VERTICAL_SHIFT)));
    }
  }
}

IX_AVX2 void pack(std::int16_t const *y, std::int16_t const *cb,
                  std::int16_t const *cr, std::uint32_t groups,
                  std::uint32_t *words) {
  auto const lumaLow
      = _mm_setr_epi8(-1, -1, 0, 1, 2, 3, -1, -1, -1, -1, 6, 7, 8, 9, -1, -1);
  auto const lumaHigh = _mm_setr_epi8(-1, -1, -1, -1, 4, 5, -1, -1, -1, -1, -1,
                                      -1, 10, 11, -1, -1);
  auto const chromaLow = _mm_setr_epi8(0, 1, -1, -1, -1, -1, 2, 3, 10, 11, -1,
                                       -1, -1, -1, 12, 13);
  auto const chromaHigh = _mm_setr_epi8(8, 9, -1, -1, -1, -1, -1, -1, 4, 5, -1,
                                        -1, -1, -1, -1, -1);
  // Multiplies the second sample of each word by 1 << 10.
  auto const positions = _mm_set1_epi32(1 | (1024 << 16));
  for (auto i = std::uint32_t{0}; i < groups; ++i) {
    auto const luma = loadHalf(y + std::size_t{i} * 6);
    auto const chroma
        = _mm_unpacklo_epi64(loadQuarter(cb + std::size_t{i} * 3),
                             loadQuarter(cr + std::size_t{i} * 3));
    auto const low = _mm_or_si128(_mm_shuffle_epi8(luma, lumaLow),
                                  _mm_shuffle_epi8(chroma, chromaLow));
    auto const high = _mm_or_si128(_mm_shuffle_epi8(luma, lumaHigh),
                                   _mm_shuffle_epi8(chroma, chromaHigh));
    _mm_storeu_si128(
        reinterpret_cast<__m128i *>(words) + i,
        _mm_or_si128(_mm_madd_epi16(low, positions), _mm_slli_epi32(high, 20)));
  }
}
} // namespace

ScalerKernels const AVX2_KERNELS
    = {"AVX2", unpack, filterRows, filterRow, pack};
} // namespace ix::av

#endif
