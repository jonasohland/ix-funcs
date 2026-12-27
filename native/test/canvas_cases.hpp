#pragma once

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <random>
#include <span>
#include <string>
#include <vector>

#include <ix/av/gpu_canvas.hpp>
#include <ix/av/gpu_text.hpp>

#include "scaler_cases.hpp"

// Fills, borders, texts and color conversions in a part of the noise canvas.
// The expected results are calculated for each pixel alone.
namespace ix::test {
struct Rectangle {
  std::uint32_t x;
  std::uint32_t y;
  std::uint32_t width;
  std::uint32_t height;

  std::string name() const {
    return std::to_string(width) + "x" + std::to_string(height) + " at "
           + std::to_string(x) + ", " + std::to_string(y);
  }

  template <typename Frame> Frame in(Frame const &canvas) const {
    return canvas.part(x, y, width, height);
  }
};

inline constexpr auto WHOLE_CANVAS = Rectangle{0, 0, 640, 360};
inline constexpr auto OPAQUE_INK = av::Ink{{900, 600, 400}, 1};
inline constexpr auto CLEAR_INK = av::Ink{{4, 1019, 64}, 0.3F};

using Samples = std::vector<std::int16_t>;
// The results without rounding.
using ExactSamples = std::vector<double>;
using ExactFrame = av::BasicPlanarFrame<Host, double>;

inline ExactSamples exactNoiseCanvas() {
  auto const samples = noiseCanvas();
  return {samples.begin(), samples.end()};
}

// If the exact value is in the middle of two code values, both are correct.
inline bool isRounded(Samples const &samples, ExactSamples const &exact) {
  return std::ranges::equal(samples, exact, [](double sample, double value) {
    return std::abs(sample - value) < 0.501;
  });
}

inline void blendExpected(double &sample, float color, double amount) {
  sample += (static_cast<double>(color) - sample) * amount;
}

// Blends the ink into the target. `coverage` returns a value from 0 to 255 for
// each pixel of the target.
template <typename Coverage>
void blendExpected(ExactFrame const &target, av::Ink const &ink,
                   Coverage coverage) {
  auto const opacity = static_cast<double>(ink.opacity);
  for (auto line = 0U; line < target.height; ++line) {
    for (auto x = 0U; x < target.width; ++x) {
      auto const center = coverage(x, line);
      blendExpected(target.yLine(line)[x], ink.color.y, opacity * center / 255);
      if (x % 2 == 0) {
        auto const left = x == 0 ? 0 : coverage(x - 1, line);
        auto const sum = left + 2 * center + coverage(x + 1, line);
        auto const amount = opacity * sum / 1020;
        blendExpected(target.cbLine(line)[x / 2], ink.color.cb, amount);
        blendExpected(target.crLine(line)[x / 2], ink.color.cr, amount);
      }
    }
  }
}

struct FillCase {
  Rectangle rectangle;
  av::Ink ink;
  // 0 fills the complete rectangle.
  std::uint32_t border = 0;

  std::string name() const {
    return "the fill " + rectangle.name() + " with the border "
           + std::to_string(border);
  }

  void drawExpected(ExactSamples &canvas) const {
    auto const target = rectangle.in(ExactFrame::at(CANVAS, canvas.data()));
    for (auto line = 0U; line < target.height; ++line) {
      for (auto x = 0U; x < target.width; ++x) {
        auto const distance = std::min(
            {x, line, target.width - 1 - x, target.height - 1 - line});
        if (border != 0 && distance >= border) {
          continue;
        }
        auto const opacity = static_cast<double>(ink.opacity);
        blendExpected(target.yLine(line)[x], ink.color.y, opacity);
        if (x % 2 == 0) {
          blendExpected(target.cbLine(line)[x / 2], ink.color.cb, opacity);
          blendExpected(target.crLine(line)[x / 2], ink.color.cr, opacity);
        }
      }
    }
  }
};

inline std::vector<FillCase> fillCases() {
  auto cases = std::vector<FillCase>{};
  for (auto const &ink : {OPAQUE_INK, CLEAR_INK, av::Ink{{900, 600, 400}, 0}}) {
    for (auto const &rectangle : {WHOLE_CANVAS,
                                  Rectangle{0, 0, 2, 1},
                                  {638, 359, 2, 1},
                                  {0, 359, 640, 1},
                                  {638, 0, 2, 360},
                                  {10, 21, 30, 7},
                                  {4, 5, 0, 7},
                                  {640, 360, 0, 0}}) {
      cases.push_back({rectangle, ink});
    }
    for (auto const &[rectangle, border] : {std::pair{WHOLE_CANVAS, 6U},
                                            {Rectangle{320, 180, 320, 180}, 2U},
                                            {Rectangle{10, 21, 30, 17}, 4U},
                                            {Rectangle{10, 21, 30, 6}, 4U},
                                            {Rectangle{10, 21, 30, 2}, 4U},
                                            {Rectangle{10, 21, 6, 30}, 4U},
                                            {Rectangle{10, 21, 2, 30}, 4U}}) {
      cases.push_back({rectangle, ink, border});
    }
  }
  return cases;
}

inline std::vector<VideoColor> videoColors() {
  auto colors = std::vector<VideoColor>{};
  for (auto const colorspace : {IX_COLORSPACE_BT601, IX_COLORSPACE_BT709,
                                IX_COLORSPACE_BT2020, IX_COLORSPACE_BT2100}) {
    for (auto const range :
         {IX_RANGE_NARROW, IX_RANGE_FULL, IX_RANGE_FULLPROTECT}) {
      colors.push_back({static_cast<std::uint32_t>(colorspace), IX_TRANSFER_SDR,
                        static_cast<std::uint32_t>(range)});
    }
  }
  return colors;
}

// The exact values of the converted color, without rounding.
struct ExactColor {
  double y;
  double cb;
  double cr;
};

inline ExactColor convertExactly(VideoColor const &from, VideoColor const &to,
                                 ExactColor const &color) {
  struct Matrix {
    double red;
    double blue;
    double black;
    double range;
    double chromaRange;
  };
  auto const matrix = [](VideoColor const &color) {
    auto const isNarrow = color.range == IX_RANGE_NARROW;
    auto result = Matrix{0.2627, 0.0593, isNarrow ? 64.0 : 0.0,
                         isNarrow ? 876.0 : 1023.0, isNarrow ? 896.0 : 1023.0};
    if (color.colorspace == IX_COLORSPACE_BT601) {
      result.red = 0.299;
      result.blue = 0.114;
    } else if (color.colorspace == IX_COLORSPACE_BT709) {
      result.red = 0.2126;
      result.blue = 0.0722;
    }
    return result;
  };
  auto const a = matrix(from);
  auto const b = matrix(to);
  auto const y = (color.y - a.black) / a.range;
  auto const red = y + 2 * (1 - a.red) * (color.cr - 512) / a.chromaRange;
  auto const blue = y + 2 * (1 - a.blue) * (color.cb - 512) / a.chromaRange;
  auto const green = (y - a.red * red - a.blue * blue) / (1 - a.red - a.blue);
  auto const luma = b.red * red + (1 - b.red - b.blue) * green + b.blue * blue;
  auto const limit = [&to](double value) {
    return to.range == IX_RANGE_FULL ? std::clamp(value, 0.0, 1023.0)
                                     : std::clamp(value, 4.0, 1019.0);
  };
  return {limit(b.black + b.range * luma),
          limit(512 + b.chromaRange * (blue - luma) / (2 * (1 - b.blue))),
          limit(512 + b.chromaRange * (red - luma) / (2 * (1 - b.red)))};
}

struct ConvertCase {
  VideoColor from;
  VideoColor to;
  Rectangle rectangle = {62, 11, 100, 23};

  std::string name() const {
    auto const text = [](VideoColor const &color) {
      return std::to_string(color.colorspace) + "/"
             + std::to_string(color.range);
    };
    return "the conversion of " + rectangle.name() + " from " + text(from)
           + " to " + text(to);
  }

  void drawExpected(ExactSamples &canvas) const {
    if (av::colorCoding(from) == av::colorCoding(to)) {
      return;
    }
    auto original = canvas;
    auto const source = rectangle.in(ExactFrame::at(CANVAS, original.data()));
    auto const target = rectangle.in(ExactFrame::at(CANVAS, canvas.data()));
    for (auto line = 0U; line < target.height; ++line) {
      auto const *const cb = source.cbLine(line);
      auto const *const cr = source.crLine(line);
      for (auto x = 0U; x < target.width; ++x) {
        auto const next = std::min((x + 1) / 2, target.width / 2 - 1);
        auto const color
            = convertExactly(from, to,
                             {source.yLine(line)[x], (cb[x / 2] + cb[next]) / 2,
                              (cr[x / 2] + cr[next]) / 2});
        target.yLine(line)[x] = color.y;
        if (x % 2 == 0) {
          target.cbLine(line)[x / 2] = color.cb;
          target.crLine(line)[x / 2] = color.cr;
        }
      }
    }
  }
};

inline std::vector<ConvertCase> convertCases() {
  auto cases = std::vector<ConvertCase>{};
  for (auto const &from : videoColors()) {
    for (auto const &to : videoColors()) {
      cases.push_back({from, to});
    }
  }
  for (auto const &rectangle :
       {WHOLE_CANVAS, Rectangle{0, 0, 2, 1}, {638, 359, 2, 1}, {4, 5, 0, 7}}) {
    cases.push_back({videoColors()[0], videoColors()[4], rectangle});
  }
  return cases;
}

// An atlas with the characters A, B, C and space in two sizes. A and B have
// noise, and C is completely covered. B and C overlap the glyphs next to them.
class TestAtlas {
public:
  static constexpr auto CHARACTERS = std::string_view{" ABC"};

  TestAtlas() {
    auto random = std::mt19937{1};
    for (auto const scale : {1, 5}) {
      auto const size = static_cast<float>(scale);
      auto const pixels = static_cast<std::uint32_t>(scale);
      add({6.3F * size, 1, -7 * scale, 5 * pixels, 7 * pixels, 0}, random);
      add({4.6F * size, 0, 0, 0, 0, 0}, random);
      add({7.4F * size, 0, -10 * scale, 8 * pixels, 10 * pixels, 0}, random);
      add({5.3F * size, -3 * scale, -9 * scale, 9 * pixels, 12 * pixels, 0},
          random);
      add({3.5F * size, 0, -6 * scale, 7 * pixels, 6 * pixels, 0}, random);
      std::ranges::fill(std::span{_coverage}.subspan(_glyphs.back().offset),
                        std::uint8_t{255});
    }

    std::int32_t const lineHeights[] = {14, 70};
    auto characters = std::vector<ix_av_character>{};
    for (auto const character : CHARACTERS) {
      characters.push_back({static_cast<std::uint32_t>(character),
                            static_cast<std::uint32_t>(characters.size()) + 1});
    }
    _info.size_count = 2;
    _info.character_count = static_cast<std::uint32_t>(characters.size());
    _info.glyph_count = static_cast<std::uint32_t>(_glyphs.size()) / 2;
    append(std::as_bytes(std::span{lineHeights}));
    _info.characters_offset = append(std::as_bytes(std::span{characters}));
    _info.glyphs_offset = append(std::as_bytes(std::span{_glyphs}));
    _info.coverage_offset = append(std::as_bytes(std::span{_coverage}));
    _info.coverage_size = static_cast<std::uint32_t>(_coverage.size());
  }

  av::GlyphAtlas view() const { return {_info, _data}; }

  // Does not use the data of the atlas.
  ix_av_glyph const &glyph(std::uint32_t size, char character) const {
    auto const index = CHARACTERS.find(character);
    return _glyphs[size * 5
                   + (index == std::string_view::npos ? 0 : index + 1)];
  }

  std::vector<std::uint8_t> const &coverage() const { return _coverage; }

private:
  void add(ix_av_glyph glyph, std::mt19937 &random) {
    glyph.offset = static_cast<std::uint32_t>(_coverage.size());
    _glyphs.push_back(glyph);
    for (auto i = 0U; i < glyph.width * glyph.height; ++i) {
      _coverage.push_back(static_cast<std::uint8_t>(random() & 0xffU));
    }
  }

  std::uint32_t append(std::span<std::byte const> bytes) {
    auto const offset = _data.size();
    _data.insert(_data.end(), bytes.begin(), bytes.end());
    return static_cast<std::uint32_t>(offset);
  }

  std::vector<ix_av_glyph> _glyphs;
  std::vector<std::uint8_t> _coverage;
  std::vector<std::byte> _data;
  ix_av_glyph_atlas _info = {};
};

struct TextCase {
  Rectangle rectangle;
  av::TextLine line;
  av::Ink ink = OPAQUE_INK;

  std::string name() const {
    return "the text '" + std::string{line.text} + "' at "
           + std::to_string(line.x) + ", " + std::to_string(line.baseline)
           + " in " + rectangle.name();
  }

  // Draws at most `maxGlyphs` visible glyphs and returns their number.
  std::uint32_t drawExpected(TestAtlas const &atlas, ExactSamples &canvas,
                             std::uint32_t maxGlyphs) const {
    auto const target = rectangle.in(ExactFrame::at(CANVAS, canvas.data()));
    auto sums
        = std::vector<std::uint32_t>(std::size_t{target.width} * target.height);
    auto width = 0.0F;
    for (auto const character : line.text) {
      width += atlas.glyph(line.size, character).advance;
    }
    auto position = static_cast<float>(line.x);
    if (line.align == av::Align::CENTER) {
      position -= width / 2;
    } else if (line.align == av::Align::RIGHT) {
      position -= width;
    }
    auto count = 0U;
    for (auto const character : line.text) {
      auto const &glyph = atlas.glyph(line.size, character);
      auto const left = std::lround(position) + glyph.left;
      position += glyph.advance;
      auto isVisible = false;
      for (auto i = 0U; i < glyph.width * glyph.height; ++i) {
        auto const x = left + i % glyph.width;
        auto const y
            = std::int64_t{line.baseline} + glyph.top + i / glyph.width;
        if (x >= 0 && y >= 0 && x < target.width && y < target.height
            && count < maxGlyphs) {
          isVisible = true;
          sums[static_cast<std::size_t>(y * target.width + x)]
              += atlas.coverage()[glyph.offset + i];
        }
      }
      count += isVisible ? 1 : 0;
    }
    blendExpected(target, ink, [&](std::uint32_t x, std::uint32_t y) {
      return std::min(sums[std::size_t{y} * target.width + x], 255U);
    });
    return count;
  }
};

inline std::vector<TextCase> textCases() {
  using enum av::Align;
  auto cases = std::vector<TextCase>{};
  auto const tile = Rectangle{102, 51, 60, 21};
  for (auto const align : {LEFT, CENTER, RIGHT}) {
    for (auto const x : {30, 31}) {
      cases.push_back({tile, {"AB C?A", 0, x, 14, align}});
      cases.push_back({tile, {"CCCBBB", 0, x, 14, align}, CLEAR_INK});
    }
    // Cut off at the left, right, top and bottom.
    for (auto const &[x, baseline] :
         {std::pair{0, 14}, {-7, 14}, {60, 14}, {53, 14}, {30, 0}, {30, 28}}) {
      cases.push_back({tile, {"ABCABC", 0, x, baseline, align}});
    }
    cases.push_back({tile, {"ABC", 1, 30, 30, align}, CLEAR_INK});
  }
  for (auto const &[x, baseline] :
       {std::pair{0, 9}, {-3, 4}, {620, 9}, {613, 361}, {1, 360}}) {
    cases.push_back({WHOLE_CANVAS, {"ACB", 0, x, baseline, LEFT}});
  }
  // The glyphs end or begin at the edges of the tile.
  for (auto const x : {-8, -7, 59, 60}) {
    cases.push_back({tile, {"A", 0, x, 14, LEFT}});
  }
  cases.push_back({{0, 0, 2, 1}, {"C", 0, 0, 1, LEFT}});
  cases.push_back({{4, 5, 0, 7}, {"ABC", 0, 0, 5, LEFT}});
  cases.push_back({tile, {"", 0, 30, 14, CENTER}});
  cases.push_back({tile, {"   ", 0, 30, 14, CENTER}});
  cases.push_back({tile, {"ABC", 0, 30, 14, LEFT}, {{900, 600, 400}, 0}});
  cases.push_back({tile, {"ABC", 0, 30, -100000, LEFT}});
  cases.push_back({tile, {"ABC", 0, 100000, 14, LEFT}});
  return cases;
}
} // namespace ix::test
