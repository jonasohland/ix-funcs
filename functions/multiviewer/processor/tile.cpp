#include "tile.hpp"

#include <algorithm>
#include <cmath>

#include <ix/av/utf8.hpp>

namespace {
struct Range {
  std::uint32_t start;
  std::uint32_t length;
};

// Rounds both edges to a position from 0 to `size` and keeps at least one
// position between them.
Range pixelRange(float start, float length, std::uint32_t size) {
  // The same edge can be the start of one tile and the sum of two floats in
  // another one. The sums differ by less than this, also for the largest
  // output, so an edge in the middle of two positions is always rounded up.
  constexpr auto TOLERANCE = 1.0 / 256;
  auto const round = [size](double edge) {
    return std::min(
        static_cast<std::uint32_t>(std::floor(edge * size + 0.5 + TOLERANCE)),
        size);
  };
  auto const first = std::min(round(start), size - 1);
  auto const end = round(static_cast<double>(start) + length);
  return {first, std::max(end, first + 1) - first};
}

std::uint32_t boxHeight(PixelRect const &inside, std::int32_t lineHeight) {
  return std::min(static_cast<std::uint32_t>(std::max(lineHeight, 0)),
                  inside.height);
}
} // namespace

PixelRect pixelArea(ix_multiviewer_rect const &area,
                    ix::av::PictureSize output) {
  auto const pairs = pixelRange(area.x, area.width, output.width / 2);
  auto const lines = pixelRange(area.y, area.height, output.height);
  return {pairs.start * 2, lines.start, pairs.length * 2, lines.length};
}

PixelRect insideBorder(PixelRect const &tile, std::uint32_t thickness) {
  if (tile.width <= 2 * thickness || tile.height <= 2 * thickness) {
    return {tile.x, tile.y, 0, 0};
  }
  return {tile.x + thickness, tile.y + thickness, tile.width - 2 * thickness,
          tile.height - 2 * thickness};
}

PixelRect labelBox(PixelRect const &inside, std::int32_t lineHeight) {
  auto const height = boxHeight(inside, lineHeight);
  return {inside.x, inside.y + inside.height - height, inside.width, height};
}

PixelRect centerBox(PixelRect const &inside, std::int32_t lineHeight) {
  auto const height = boxHeight(inside, lineHeight);
  return {inside.x, inside.y + (inside.height - height) / 2, inside.width,
          height};
}

ix::av::TextLine textInBox(ix::av::GlyphAtlas const &atlas,
                           std::string_view text, std::uint32_t size,
                           PixelRect const &box) {
  auto const width = static_cast<std::int32_t>(box.width);
  auto const fits
      = ix::av::textWidth(atlas, size, text) <= static_cast<float>(box.width);
  return {
      .text = text,
      .size = size,
      .x = fits ? width / 2 : 0,
      // The atlas has no ascent. It is about 4/5 of the line height in common
      // fonts.
      .baseline = static_cast<std::int32_t>(box.height * 4 / 5),
      .align = fits ? ix::av::Align::CENTER : ix::av::Align::LEFT,
  };
}

std::string_view labelText(ix_multiviewer_source const &source) {
  auto const text = ix::av::fieldText(source.label);
  return text.substr(0, text.find_first_of("\r\n"));
}

ix::av::PictureRegion cropRegion(ix_multiviewer_rect const &crop,
                                 ix::VideoLayout const &layout) {
  auto const width = static_cast<double>(layout.width);
  auto const height = static_cast<double>(layout.height);
  return {crop.x * width, crop.y * height, crop.width * width,
          crop.height * height};
}

ix_color borderColor(ix_multiviewer_border const &border, std::uint32_t tally) {
  switch (tally) {
  case IX_MULTIVIEWER_TALLY_RED:
    return {1, 0, 0, 1};
  case IX_MULTIVIEWER_TALLY_GREEN:
    return {0, 1, 0, 1};
  case IX_MULTIVIEWER_TALLY_AMBER:
    return {1, 0.75F, 0, 1};
  default:
    return toColor(border.color);
  }
}

ix_color labelBoxColor(ix_multiviewer_label_style const &style, bool alarm) {
  return alarm ? ix_color{1, 0, 0, 1} : toColor(style.box_color);
}

ix_color toColor(ix_multiviewer_dark_color const &color) {
  return {color.red, color.green, color.blue, color.opacity};
}

bool hasGrain(ix::Input const &input) {
  return input.state == IX_INPUT_LIVE || input.state == IX_INPUT_REPEATED;
}

bool isLost(ix::Input const &input, std::uint32_t timeoutMs) {
  return !hasGrain(input) || input.ageNs > std::int64_t{timeoutMs} * 1'000'000;
}
