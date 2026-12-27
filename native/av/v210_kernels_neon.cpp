#include "v210_kernels_arm.hpp"

#ifdef __aarch64__

#include <cstddef>

#include <arm_neon.h>

#include <ix/av/v210.hpp>

namespace ix::av {
namespace {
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

// Converts four words at a time.
void unpackAlpha(std::uint32_t const *words, std::uint32_t count,
                 std::int16_t *alpha) {
  // Bytes from 16 are in `high`, which has the third sample of each word.
  static constexpr std::uint8_t FIRST[16]
      = {0, 1, 2, 3, 16, 17, 4, 5, 6, 7, 20, 21, 8, 9, 10, 11};
  static constexpr std::uint8_t LAST[8] = {24, 25, 12, 13, 14, 15, 28, 29};
  auto const first = vld1q_u8(FIRST);
  auto const last = vld1_u8(LAST);
  auto const mask = vdupq_n_u32(0x3ff);
  auto i = std::uint32_t{0};
  for (; i + 4 <= count; i += 4) {
    auto const four = vld1q_u32(words + i);
    auto const low
        = vorrq_u32(vandq_u32(four, mask),
                    vshlq_n_u32(vandq_u32(vshrq_n_u32(four, 10), mask), 16));
    auto const high = vandq_u32(vshrq_n_u32(four, 20), mask);
    auto const both
        = uint8x16x2_t{{vreinterpretq_u8_u32(low), vreinterpretq_u8_u32(high)}};
    auto *const output = alpha + std::size_t{i} * V210Alpha::PIXELS;
    vst1q_s16(output, vreinterpretq_s16_u8(vqtbl2q_u8(both, first)));
    vst1_s16(output + 8, vreinterpret_s16_u8(vqtbl2_u8(both, last)));
  }
  for (; i < count; ++i) {
    unpackV210Alpha(words[i], alpha + std::size_t{i} * V210Alpha::PIXELS);
  }
}

void packAlpha(std::int16_t const *alpha, std::uint32_t count,
               std::uint32_t *words) {
  auto i = std::uint32_t{0};
  for (; i + 4 <= count; i += 4) {
    auto const samples = vld3_s16(alpha + std::size_t{i} * V210Alpha::PIXELS);
    auto const widened = [](int16x4_t values) {
      return vmovl_u16(vreinterpret_u16_s16(values));
    };
    vst1q_u32(words + i, vsliq_n_u32(widened(samples.val[0]),
                                     vsliq_n_u32(widened(samples.val[1]),
                                                 widened(samples.val[2]), 10),
                                     10));
  }
  for (; i < count; ++i) {
    words[i] = packV210Alpha(alpha + std::size_t{i} * V210Alpha::PIXELS);
  }
}
} // namespace

V210Kernels const NEON_V210_KERNELS
    = {"NEON", unpack, pack, unpackAlpha, packAlpha};
} // namespace ix::av

#endif
