#pragma once

#include <cstddef>
#include <cstdint>
#include <span>
#include <string_view>

#include <ix/av/glyph_atlas.hpp>
#include <ix/av/picture_region.hpp>

namespace ix::av {
// Which part of a text is at its horizontal position.
enum class Align { LEFT, CENTER, RIGHT };

// One line of text. Each character has one glyph, without kerning. A line feed
// is a character without a special meaning.
struct TextLine {
  // UTF-8.
  std::string_view text;
  // The position in the sizes of the atlas.
  std::uint32_t size;
  // In pixels of the picture.
  std::int32_t x;
  std::int32_t baseline;
  Align align;
};

// A glyph in a picture. Parts of it can be outside of the picture.
struct PlacedGlyph {
  // The position of the upper left pixel.
  std::int32_t x;
  std::int32_t y;
  std::uint32_t width;
  std::uint32_t height;
  // Of the first pixel in the coverage of the atlas.
  std::uint32_t offset;
};

// In pixels.
float textWidth(GlyphAtlas const &atlas, std::uint32_t size,
                std::string_view text);

// Writes the glyphs that are visible in the picture and returns their number.
// Glyphs that do not fit into `glyphs` are left out. The positions are the same
// as those of TextPainter in crates/ix-av.
std::size_t placeGlyphs(GlyphAtlas const &atlas, TextLine const &line,
                        PictureSize picture, std::span<PlacedGlyph> glyphs);

// The part of a picture that glyphs change. A pair has two pixels, which share
// a sample of Cb and Cr.
struct TextArea {
  std::uint32_t firstLine;
  std::uint32_t lineCount;
  std::uint32_t firstPair;
  std::uint32_t pairCount;
};

// `glyphs` has at least one glyph, and all are visible in the picture, whose
// width is even.
TextArea textArea(std::span<PlacedGlyph const> glyphs, PictureSize picture);
} // namespace ix::av
