#pragma once

#include <cstddef>
#include <cstdint>

#include <ix/av/color.hpp>
#include <ix/av/gpu_canvas.hpp>
#include <ix/av/host_device.hpp>
#include <ix/av/planar.hpp>
#include <ix/av/text_layout.hpp>
#include <ix/gpu.hpp>
#include <ix/media.hpp>

namespace ix::av {
struct TextStep {
  PlacedGlyph const *glyphs;
  std::uint32_t glyphCount;
  // Of the atlas.
  std::uint8_t const *coverage;
  MutablePlanarFrame<Gpu> target;
  Ink ink;
};

// Where glyphs overlap, the coverage is their sum and at most 255. The coverage
// for Cb and Cr is the average of three pixels with the weights 1, 2 and 1.
// Pixels outside of the target are not covered.
IX_HOST_DEVICE inline void
drawTextPair(TextStep const &step, std::uint32_t line, std::uint32_t pair) {
  // Of the pixel before the pair and of its two pixels.
  std::uint32_t covered[3] = {};
  for (auto i = 0U; i < step.glyphCount; ++i) {
    auto const &glyph = step.glyphs[i];
    // Positions before the glyph become large numbers.
    auto const row = line - static_cast<std::uint32_t>(glyph.y);
    auto const column = pair * 2 - 1 - static_cast<std::uint32_t>(glyph.x);
    if (row >= glyph.height) {
      continue;
    }
    auto const *const pixels
        = step.coverage + glyph.offset + std::size_t{row} * glyph.width;
    for (auto pixel = pair == 0 ? 1U : 0U; pixel < 3; ++pixel) {
      if (column + pixel < glyph.width) {
        covered[pixel] += pixels[column + pixel];
      }
    }
  }
  if (covered[0] + covered[1] + covered[2] == 0) {
    return;
  }

  auto const limited = [&covered](std::uint32_t pixel) {
    return static_cast<float>(covered[pixel] < 255 ? covered[pixel] : 255);
  };
  auto const opacity = step.ink.opacity;
  auto const &color = step.ink.color;
  auto *const y = step.target.yLine(line) + std::size_t{pair} * 2;
  blend(y[0], color.y, opacity * limited(1) / 255);
  blend(y[1], color.y, opacity * limited(2) / 255);
  auto const chroma
      = opacity * (limited(0) + 2 * limited(1) + limited(2)) / 1020;
  blend(step.target.cbLine(line)[pair], color.cb, chroma);
  blend(step.target.crLine(line)[pair], color.cr, chroma);
}

// Draws text into planar pictures on the GPU. All memory is allocated in the
// constructor.
class GpuTextPainter {
public:
  // The number of visible glyphs in one tick. Others are not drawn.
  explicit GpuTextPainter(std::uint32_t maxGlyphs);

  // Is called before the first text of each tick. The work of the previous tick
  // must have finished.
  void beginTick() { _glyphCount = 0; }

  // Adds the work to the stream. The position of the text is relative to the
  // target, and text outside of the target is cut off. The target has no alpha
  // channel and an even width. `coverage` is a copy of `atlas.coverage()` on
  // the GPU. The atlas and the text are only read during the call.
  void draw(Stream &stream, MutablePlanarFrame<Gpu> const &target,
            GlyphAtlas const &atlas, std::uint8_t const *coverage,
            TextLine const &line, Ink const &ink);

private:
  std::uint32_t _maxGlyphs;
  // The glyphs of all texts in this tick.
  std::uint32_t _glyphCount = 0;
  RegisteredMemory _host;
  GpuMemory _gpu;
};
} // namespace ix::av
