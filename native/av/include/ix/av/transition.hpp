#pragma once

#include <cstddef>
#include <cstdint>

#include <ix/av/host_device.hpp>
#include <ix/av/v210.hpp>
#include <ix/gpu.hpp>
#include <ix/media.hpp>

namespace ix::av {
// The amount at which only the second frame of a transition is visible.
inline constexpr std::uint32_t TRANSITION_END = 16384;

// All frames are v210 frames with the same layout. The amount is the part of
// the second frame and is not above TRANSITION_END.
//
// A sample of a mix is (from * (END - amount) + to * amount + END / 2) / END,
// rounded down. A mix of two frames that are the same does not change them.
void mix(Stream &stream, Frame<Gpu> const &from, Frame<Gpu> const &to,
         std::uint32_t amount, MutableFrame<Gpu> const &output);

// The second frame covers the first one from the left or from the top. Its
// width is always even, because two pixels have the same chroma.
void wipeRight(Stream &stream, Frame<Gpu> const &from, Frame<Gpu> const &to,
               std::uint32_t amount, MutableFrame<Gpu> const &output);
void wipeDown(Stream &stream, Frame<Gpu> const &from, Frame<Gpu> const &to,
              std::uint32_t amount, MutableFrame<Gpu> const &output);

IX_HOST_DEVICE inline std::uint32_t
mixWords(std::uint32_t from, std::uint32_t to, std::uint32_t amount) {
  auto result = 0U;
  for (auto shift = 0U; shift < 30; shift += 10) {
    auto const a = (from >> shift) & 0x3ffU;
    auto const b = (to >> shift) & 0x3ffU;
    auto const sum = a * (TRANSITION_END - amount) + b * amount;
    result |= ((sum + TRANSITION_END / 2) / TRANSITION_END) << shift;
  }
  return result;
}

// The number of pixels or lines that the second frame covers.
IX_HOST_DEVICE inline std::uint32_t
wipePosition(std::uint32_t length, std::uint32_t amount, std::uint32_t step) {
  auto const steps = std::uint64_t{length / step} * amount;
  return static_cast<std::uint32_t>((steps + TRANSITION_END / 2)
                                    / TRANSITION_END)
         * step;
}

// The second frame has the pixels and the lines before these positions. The
// column is even.
struct WipeArea {
  std::uint32_t column;
  std::uint32_t line;
};

inline WipeArea wipeRightArea(VideoLayout const &layout, std::uint32_t amount) {
  return {wipePosition(layout.width, amount, 2), layout.height};
}

inline WipeArea wipeDownArea(VideoLayout const &layout, std::uint32_t amount) {
  // The padding of the lines is also copied.
  return {UINT32_MAX, wipePosition(layout.height, amount, 1)};
}

struct WipeStep {
  std::uint32_t const *from;
  std::uint32_t const *to;
  std::uint32_t *output;
  WipeArea area;
  // Of a line, including the padding.
  std::uint32_t groups;
};

IX_HOST_DEVICE inline void wipeGroup(WipeStep const &step, std::uint32_t line,
                                     std::uint32_t group) {
  auto const offset
      = (std::size_t{line} * step.groups + group) * V210Group::WORDS;
  auto result = unpackV210(step.from + offset);
  auto const to = unpackV210(step.to + offset);
  auto const first = group * V210Group::PIXELS;
  for (auto pixel = 0U; pixel < V210Group::PIXELS; ++pixel) {
    if (line < step.area.line && first + pixel < step.area.column) {
      result.y[pixel] = to.y[pixel];
      result.cb[pixel / 2] = to.cb[pixel / 2];
      result.cr[pixel / 2] = to.cr[pixel / 2];
    }
  }
  packV210(result, step.output + offset);
}
} // namespace ix::av
