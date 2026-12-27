#include "v210_kernels_x86.hpp"

#ifdef __x86_64__

#include <cstddef>

#include <immintrin.h>

#include <ix/av/v210.hpp>

// See IX_AVX2 in scaler_kernels_avx2.cpp.
#define IX_AVX2 __attribute__((target("avx2")))
#define IX_AVX2_INLINE IX_AVX2 inline __attribute__((always_inline))

namespace ix::av {
namespace {
// A v210 group fits into 128 bits. Two of its words, `low`, have the samples
//   Cb0 Y0 | Y1 Cb1 | Cr1 Y3 | Y4 Cr2
// and the third samples of the words, `high`, are
//   Cr0 0 | Y2 0 | Cb2 0 | Y5 0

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

// Converts four words at a time.
IX_AVX2 void unpackAlpha(std::uint32_t const *words, std::uint32_t count,
                         std::int16_t *alpha) {
  auto const mask = _mm_set1_epi32(0x3ff);
  // `low` has the first two samples of each word, and `high` the third one.
  auto const firstLow
      = _mm_setr_epi8(0, 1, 2, 3, -1, -1, 4, 5, 6, 7, -1, -1, 8, 9, 10, 11);
  auto const firstHigh = _mm_setr_epi8(-1, -1, -1, -1, 0, 1, -1, -1, -1, -1, 4,
                                       5, -1, -1, -1, -1);
  auto const lastLow = _mm_setr_epi8(-1, -1, 12, 13, 14, 15, -1, -1, -1, -1, -1,
                                     -1, -1, -1, -1, -1);
  auto const lastHigh = _mm_setr_epi8(8, 9, -1, -1, -1, -1, 12, 13, -1, -1, -1,
                                      -1, -1, -1, -1, -1);
  auto i = std::uint32_t{0};
  for (; i + 4 <= count; i += 4) {
    auto const four
        = _mm_loadu_si128(reinterpret_cast<__m128i const *>(words + i));
    auto const low = _mm_or_si128(
        _mm_and_si128(four, mask),
        _mm_slli_epi32(_mm_and_si128(_mm_srli_epi32(four, 10), mask), 16));
    auto const high = _mm_and_si128(_mm_srli_epi32(four, 20), mask);
    auto *const output = alpha + std::size_t{i} * V210Alpha::PIXELS;
    _mm_storeu_si128(reinterpret_cast<__m128i *>(output),
                     _mm_or_si128(_mm_shuffle_epi8(low, firstLow),
                                  _mm_shuffle_epi8(high, firstHigh)));
    _mm_storel_epi64(reinterpret_cast<__m128i *>(output + 8),
                     _mm_or_si128(_mm_shuffle_epi8(low, lastLow),
                                  _mm_shuffle_epi8(high, lastHigh)));
  }
  for (; i < count; ++i) {
    unpackV210Alpha(words[i], alpha + std::size_t{i} * V210Alpha::PIXELS);
  }
}

IX_AVX2 void packAlpha(std::int16_t const *alpha, std::uint32_t count,
                       std::uint32_t *words) {
  auto const firstLow
      = _mm_setr_epi8(0, 1, 2, 3, 6, 7, 8, 9, 12, 13, 14, 15, -1, -1, -1, -1);
  auto const lastLow = _mm_setr_epi8(-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
                                     -1, 2, 3, 4, 5);
  auto const firstHigh = _mm_setr_epi8(4, 5, -1, -1, 10, 11, -1, -1, -1, -1, -1,
                                       -1, -1, -1, -1, -1);
  auto const lastHigh = _mm_setr_epi8(-1, -1, -1, -1, -1, -1, -1, -1, 0, 1, -1,
                                      -1, 6, 7, -1, -1);
  // Multiplies the second sample of each word by 1 << 10.
  auto const positions = _mm_set1_epi32(1 | (1024 << 16));
  auto i = std::uint32_t{0};
  for (; i + 4 <= count; i += 4) {
    auto const *const input = alpha + std::size_t{i} * V210Alpha::PIXELS;
    auto const first = loadHalf(input);
    auto const last = loadQuarter(input + 8);
    auto const low = _mm_or_si128(_mm_shuffle_epi8(first, firstLow),
                                  _mm_shuffle_epi8(last, lastLow));
    auto const high = _mm_or_si128(_mm_shuffle_epi8(first, firstHigh),
                                   _mm_shuffle_epi8(last, lastHigh));
    _mm_storeu_si128(
        reinterpret_cast<__m128i *>(words + i),
        _mm_or_si128(_mm_madd_epi16(low, positions), _mm_slli_epi32(high, 20)));
  }
  for (; i < count; ++i) {
    words[i] = packV210Alpha(alpha + std::size_t{i} * V210Alpha::PIXELS);
  }
}
} // namespace

V210Kernels const AVX2_V210_KERNELS
    = {"AVX2", unpack, pack, unpackAlpha, packAlpha};
} // namespace ix::av

#endif
