#include <ix/av/text_layout.hpp>

#include <algorithm>
#include <cmath>

#include <ix/av/utf8.hpp>

namespace ix::av {
namespace {
std::int32_t right(PlacedGlyph const &glyph) {
  return glyph.x + static_cast<std::int32_t>(glyph.width);
}

std::int32_t bottom(PlacedGlyph const &glyph) {
  return glyph.y + static_cast<std::int32_t>(glyph.height);
}

bool isVisible(PlacedGlyph const &glyph, PictureSize picture) {
  return glyph.width > 0 && glyph.height > 0 && right(glyph) > 0
         && bottom(glyph) > 0
         && glyph.x < static_cast<std::int32_t>(picture.width)
         && glyph.y < static_cast<std::int32_t>(picture.height);
}
} // namespace

float textWidth(GlyphAtlas const &atlas, std::uint32_t size,
                std::string_view text) {
  auto width = 0.0F;
  while (!text.empty()) {
    width += atlas.glyph(size, takeCharacter(text)).advance;
  }
  return width;
}

std::size_t placeGlyphs(GlyphAtlas const &atlas, TextLine const &line,
                        PictureSize picture, std::span<PlacedGlyph> glyphs) {
  auto position = static_cast<float>(line.x);
  if (line.align != Align::LEFT) {
    auto const width = textWidth(atlas, line.size, line.text);
    position -= line.align == Align::CENTER ? width / 2 : width;
  }
  auto count = std::size_t{0};
  for (auto text = line.text; !text.empty() && count < glyphs.size();) {
    auto const &glyph = atlas.glyph(line.size, takeCharacter(text));
    auto const placed = PlacedGlyph{
        static_cast<std::int32_t>(std::round(position)) + glyph.left,
        line.baseline + glyph.top, glyph.width, glyph.height, glyph.offset};
    if (isVisible(placed, picture)) {
      glyphs[count++] = placed;
    }
    position += glyph.advance;
  }
  return count;
}

TextArea textArea(std::span<PlacedGlyph const> glyphs, PictureSize picture) {
  auto const left = std::ranges::min(glyphs, {}, &PlacedGlyph::x).x;
  auto const top = std::ranges::min(glyphs, {}, &PlacedGlyph::y).y;
  auto const end = right(std::ranges::max(glyphs, {}, right));
  auto const last = bottom(std::ranges::max(glyphs, {}, bottom));

  auto const firstLine = static_cast<std::uint32_t>(std::max(top, 0));
  auto const lineEnd
      = std::min(static_cast<std::uint32_t>(last), picture.height);
  // A pixel also changes the chroma of its neighbors.
  auto const firstPair = static_cast<std::uint32_t>(std::max(left, 0)) / 2;
  auto const pairEnd
      = std::min(static_cast<std::uint32_t>(end) / 2 + 1, picture.width / 2);
  return {firstLine, lineEnd - firstLine, firstPair, pairEnd - firstPair};
}
} // namespace ix::av
