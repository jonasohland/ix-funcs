#include "scaler_kernels_arm.hpp"

#ifdef __aarch64__

#include <cassert>
#include <cstddef>

#include <arm_neon.h>

namespace ix::av {
namespace {
constexpr auto VECTOR_SAMPLES = std::uint32_t{8};
static_assert(FilterBank::TAP_GRANULARITY == 2 * VECTOR_SAMPLES);
static_assert(FilterBank::OUTPUT_GRANULARITY == VECTOR_SAMPLES);

// The table instructions write 0 for this index.
constexpr auto NONE = std::uint8_t{0xff};

// A v210 group fits into 128 bits. Two samples of its words, `low`, are
//   Cb0 Y0 | Y1 Cb1 | Cr1 Y3 | Y4 Cr2
// and the third samples of the words, `high`, are
//   Cr0 0 | Y2 0 | Cb2 0 | Y5 0
void unpack(std::uint32_t const *words, std::uint32_t groups, std::int16_t *y,
            std::int16_t *cb, std::int16_t *cr) {
  // Bytes from 16 are in `high`.
  static constexpr std::uint8_t LUMA[16]
      = {2, 3, 4, 5, 20, 21, 10, 11, 12, 13, 28, 29, NONE, NONE, NONE, NONE};
  static constexpr std::uint8_t CHROMA[16]
      = {0, 1, 6, 7, 24, 25, NONE, NONE, 16, 17, 8, 9, 14, 15, NONE, NONE};
  auto const luma = vld1q_u8(LUMA);
  auto const chroma = vld1q_u8(CHROMA);
  auto const mask = vdupq_n_u32(0x3ff);
  for (auto i = std::uint32_t{0}; i < groups; ++i) {
    auto const group = vld1q_u32(words + std::size_t{i} * 4);
    auto const low
        = vorrq_u32(vandq_u32(group, mask),
                    vshlq_n_u32(vandq_u32(vshrq_n_u32(group, 10), mask), 16));
    auto const high = vandq_u32(vshrq_n_u32(group, 20), mask);
    auto const both
        = uint8x16x2_t{{vreinterpretq_u8_u32(low), vreinterpretq_u8_u32(high)}};
    auto const colors = vreinterpretq_s16_u8(vqtbl2q_u8(both, chroma));
    vst1q_s16(y + std::size_t{i} * 6,
              vreinterpretq_s16_u8(vqtbl2q_u8(both, luma)));
    vst1_s16(cb + std::size_t{i} * 3, vget_low_s16(colors));
    vst1_s16(cr + std::size_t{i} * 3, vget_high_s16(colors));
  }
}

inline int32x4_t sumOfProducts(std::int16_t const *samples,
                               std::int16_t const *weights,
                               std::uint32_t taps) {
  int32x4_t sums[4] = {};
  for (auto tap = std::uint32_t{0}; tap < taps; tap += 2 * VECTOR_SAMPLES) {
    for (auto i = std::uint32_t{0}; i < 2; ++i) {
      auto const a = vld1q_s16(samples + tap + i * VECTOR_SAMPLES);
      auto const b = vld1q_s16(weights + tap + i * VECTOR_SAMPLES);
      sums[2 * i] = vmlal_s16(sums[2 * i], vget_low_s16(a), vget_low_s16(b));
      sums[2 * i + 1] = vmlal_high_s16(sums[2 * i + 1], a, b);
    }
  }
  return vaddq_s32(vaddq_s32(sums[0], sums[1]), vaddq_s32(sums[2], sums[3]));
}

// Calculates four output samples.
inline int16x4_t filterFour(std::int16_t const *input, FilterBank const &filter,
                            std::uint32_t index, std::uint32_t taps) {
  int32x4_t sums[4];
  for (auto i = std::uint32_t{0}; i < 4; ++i) {
    sums[i] = sumOfProducts(input + filter.start(index + i),
                            filter.weights(index + i), taps);
  }
  auto const total
      = vpaddq_s32(vpaddq_s32(sums[0], sums[1]), vpaddq_s32(sums[2], sums[3]));
  return vqmovn_s32(vrshrq_n_s32(total, HORIZONTAL_SHIFT));
}

// `taps` is a constant for the frequent sizes.
[[gnu::always_inline]] inline void
filterRowWith(std::int16_t const *input, FilterBank const &filter,
              SampleLimits limits, std::int16_t *output, std::uint32_t taps) {
  auto const min = vdupq_n_s16(limits.min);
  auto const max = vdupq_n_s16(limits.max);
  for (auto index = std::uint32_t{0}; index < filter.paddedOutputSize();
       index += VECTOR_SAMPLES) {
    auto const samples
        = vcombine_s16(filterFour(input, filter, index, taps),
                       filterFour(input, filter, index + 4, taps));
    vst1q_s16(output + index, vminq_s16(vmaxq_s16(samples, min), max));
  }
}

void filterRow(std::int16_t const *input, FilterBank const &filter,
               SampleLimits limits, std::int16_t *output) {
  constexpr auto TAPS = FilterBank::TAP_GRANULARITY;
  switch (filter.paddedTaps()) {
  case TAPS:
    return filterRowWith(input, filter, limits, output, TAPS);
  case 2 * TAPS:
    return filterRowWith(input, filter, limits, output, 2 * TAPS);
  default:
    return filterRowWith(input, filter, limits, output, filter.paddedTaps());
  }
}

void filterRows(std::span<std::int16_t const *const> rows,
                std::int16_t const *weights, std::uint32_t sampleCount,
                std::int16_t *output) {
  constexpr auto VECTORS = std::uint32_t{4};
  static_assert(ScalerKernels::ROW_GRANULARITY % (VECTORS * VECTOR_SAMPLES)
                == 0);
  assert(rows.size() % 2 == 0);
  assert(sampleCount % ScalerKernels::ROW_GRANULARITY == 0);
  for (auto first = std::uint32_t{0}; first < sampleCount;
       first += VECTORS * VECTOR_SAMPLES) {
    int32x4_t low[VECTORS] = {};
    int32x4_t high[VECTORS] = {};
    for (auto row = std::size_t{0}; row < rows.size(); row += 2) {
      auto const pair = vld1_s16(weights + row);
      for (auto i = std::uint32_t{0}; i < VECTORS; ++i) {
        auto const a = vld1q_s16(rows[row] + first + i * VECTOR_SAMPLES);
        auto const b = vld1q_s16(rows[row + 1] + first + i * VECTOR_SAMPLES);
        low[i] = vmlal_lane_s16(low[i], vget_low_s16(a), pair, 0);
        low[i] = vmlal_lane_s16(low[i], vget_low_s16(b), pair, 1);
        high[i] = vmlal_high_lane_s16(high[i], a, pair, 0);
        high[i] = vmlal_high_lane_s16(high[i], b, pair, 1);
      }
    }
    for (auto i = std::uint32_t{0}; i < VECTORS; ++i) {
      vst1q_s16(output + first + i * VECTOR_SAMPLES,
                vqrshrn_high_n_s32(vqrshrn_n_s32(low[i], VERTICAL_SHIFT),
                                   high[i], VERTICAL_SHIFT));
    }
  }
}

void pack(std::int16_t const *y, std::int16_t const *cb, std::int16_t const *cr,
          std::uint32_t groups, std::uint32_t *words) {
  // The first, second and third sample of each word. Bytes from 16 are chroma,
  // with Cb in the lower half and Cr in the upper one.
  static constexpr std::uint8_t FIRST[16]
      = {16, 17, NONE, NONE, 2, 3, NONE, NONE,
         26, 27, NONE, NONE, 8, 9, NONE, NONE};
  static constexpr std::uint8_t SECOND[16]
      = {0, 1, NONE, NONE, 18, 19, NONE, NONE,
         6, 7, NONE, NONE, 28, 29, NONE, NONE};
  static constexpr std::uint8_t THIRD[16]
      = {24, 25, NONE, NONE, 4,  5,  NONE, NONE,
         20, 21, NONE, NONE, 10, 11, NONE, NONE};
  auto const first = vld1q_u8(FIRST);
  auto const second = vld1q_u8(SECOND);
  auto const third = vld1q_u8(THIRD);
  for (auto i = std::uint32_t{0}; i < groups; ++i) {
    auto const luma = vld1q_s16(y + std::size_t{i} * 6);
    auto const chroma = vcombine_s16(vld1_s16(cb + std::size_t{i} * 3),
                                     vld1_s16(cr + std::size_t{i} * 3));
    auto const both = uint8x16x2_t{
        {vreinterpretq_u8_s16(luma), vreinterpretq_u8_s16(chroma)}};
    auto const a = vreinterpretq_u32_u8(vqtbl2q_u8(both, first));
    auto const b = vreinterpretq_u32_u8(vqtbl2q_u8(both, second));
    auto const c = vreinterpretq_u32_u8(vqtbl2q_u8(both, third));
    vst1q_u32(words + std::size_t{i} * 4,
              vsliq_n_u32(a, vsliq_n_u32(b, c, 10), 10));
  }
}
} // namespace

ScalerKernels const NEON_KERNELS
    = {"NEON", unpack, filterRows, filterRow, pack};
} // namespace ix::av

#endif
