#pragma once

#include <cstdint>

#include <ix/av/host_device.hpp>

namespace ix::av {
// Six pixels in 4:2:2, which v210 stores in four words. Each word has three
// 10-bit samples.
struct V210Group {
  static constexpr std::uint32_t PIXELS = 6;
  static constexpr std::uint32_t WORDS = 4;

  std::uint32_t y[PIXELS];
  // At the position of the pixels 0, 2 and 4.
  std::uint32_t cb[PIXELS / 2];
  std::uint32_t cr[PIXELS / 2];

  IX_HOST_DEVICE static constexpr std::uint32_t countFor(std::uint32_t width) {
    return (width + PIXELS - 1) / PIXELS;
  }
};

// The number of bytes of a line. It has 128 bytes for each started block of 48
// pixels.
IX_HOST_DEVICE constexpr std::uint32_t v210Stride(std::uint32_t width) {
  return (width + 47) / 48 * 128;
}

IX_HOST_DEVICE inline V210Group unpackV210(std::uint32_t const *words) {
  auto const sample = [words](std::uint32_t word, std::uint32_t position) {
    return (words[word] >> (10 * position)) & 0x3ffU;
  };
  return {
      {sample(0, 1), sample(1, 0), sample(1, 2), sample(2, 1), sample(3, 0),
       sample(3, 2)},
      {sample(0, 0), sample(1, 1), sample(2, 2)},
      {sample(0, 2), sample(2, 0), sample(3, 1)},
  };
}

// The samples must not be above 1023.
IX_HOST_DEVICE inline void packV210(V210Group const &group,
                                    std::uint32_t *words) {
  auto const word = [](std::uint32_t a, std::uint32_t b, std::uint32_t c) {
    return a | (b << 10) | (c << 20);
  };
  words[0] = word(group.cb[0], group.y[0], group.cr[0]);
  words[1] = word(group.y[1], group.cb[1], group.y[2]);
  words[2] = word(group.cr[1], group.y[3], group.cb[2]);
  words[3] = word(group.y[4], group.cr[2], group.y[5]);
}

// The alpha channel of v210a has three samples in each word, with the first one
// in the lowest bits. A line has no padding.
struct V210Alpha {
  static constexpr std::uint32_t PIXELS = 3;
  static constexpr std::int16_t OPAQUE = 1023;
};

IX_HOST_DEVICE inline void unpackV210Alpha(std::uint32_t word,
                                           std::int16_t *samples) {
  for (auto i = 0U; i < V210Alpha::PIXELS; ++i) {
    samples[i] = static_cast<std::int16_t>((word >> (10 * i)) & 0x3ffU);
  }
}

// The samples must not be above 1023. Only the first `count` are used, and the
// others are 0.
IX_HOST_DEVICE inline std::uint32_t packV210Alpha(std::int16_t const *samples,
                                                  std::uint32_t count
                                                  = V210Alpha::PIXELS) {
  auto word = 0U;
  for (auto i = 0U; i < V210Alpha::PIXELS && i < count; ++i) {
    word |= static_cast<std::uint32_t>(samples[i]) << (10 * i);
  }
  return word;
}
} // namespace ix::av
