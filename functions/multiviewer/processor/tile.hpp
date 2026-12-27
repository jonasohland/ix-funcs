#pragma once

#include <cstdint>
#include <string_view>

#include <multiviewer.native.h>

#include <ix/av/glyph_atlas.hpp>
#include <ix/av/picture_region.hpp>
#include <ix/av/text_layout.hpp>
#include <ix/media.hpp>

// The calculations for a tile that do not need CUDA.

struct PixelRect {
  std::uint32_t x;
  std::uint32_t y;
  std::uint32_t width;
  std::uint32_t height;

  bool isEmpty() const { return width == 0 || height == 0; }

  bool operator==(PixelRect const &) const = default;
};

// The area in an output with an even width. x and the width are even, and the
// result is inside of the output and not empty. Equal edges of two areas have
// the same position.
PixelRect pixelArea(ix_multiviewer_rect const &area,
                    ix::av::PictureSize output);

// The part of a tile inside of its border. Is empty if the border covers the
// tile.
PixelRect insideBorder(PixelRect const &tile, std::uint32_t thickness);

// The boxes for a line of text. They have the width of `inside`, and are not
// higher.
PixelRect labelBox(PixelRect const &inside, std::int32_t lineHeight);
PixelRect centerBox(PixelRect const &inside, std::int32_t lineHeight);

// The position of the text in its box. The baseline only depends on the height
// of the box, so it is the same for all texts.
ix::av::TextLine textInBox(ix::av::GlyphAtlas const &atlas,
                           std::string_view text, std::uint32_t size,
                           PixelRect const &box);

// The first line of the label.
std::string_view labelText(ix_multiviewer_source const &source);

// The part of a picture in pixels.
ix::av::PictureRegion cropRegion(ix_multiviewer_rect const &crop,
                                 ix::VideoLayout const &layout);

ix_color borderColor(ix_multiviewer_border const &border, std::uint32_t tally);
ix_color labelBoxColor(ix_multiviewer_label_style const &style, bool alarm);
ix_color toColor(ix_multiviewer_dark_color const &color);

bool hasGrain(ix::Input const &input);
// The state IX_INPUT_REPEATED does not mean that the source has stopped,
// because a source that is always too late also has it. The age is therefore
// compared.
bool isLost(ix::Input const &input, std::uint32_t timeoutMs);
