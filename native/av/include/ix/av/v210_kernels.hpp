#pragma once

#include <cstdint>
#include <span>

namespace ix::av {
// The conversion between v210 and separate samples for one instruction set. All
// of them have the same results.
//
// The kernels read and write up to PlanarLayout::PADDING samples after the end
// of a row of samples. They do not read or write after the end of the words.
// The samples to pack must not be above 1023.
struct V210Kernels {
  char const *name;

  void (*unpack)(std::uint32_t const *words, std::uint32_t groups,
                 std::int16_t *y, std::int16_t *cb, std::int16_t *cr);

  void (*pack)(std::int16_t const *y, std::int16_t const *cb,
               std::int16_t const *cr, std::uint32_t groups,
               std::uint32_t *words);

  // The alpha channel of v210a, with three samples in each word.
  void (*unpackAlpha)(std::uint32_t const *words, std::uint32_t count,
                      std::int16_t *alpha);

  void (*packAlpha)(std::int16_t const *alpha, std::uint32_t count,
                    std::uint32_t *words);
};

// The kernels that this CPU can use, with the fastest ones first. The last ones
// are portable.
std::span<V210Kernels const> v210Kernels();
} // namespace ix::av
