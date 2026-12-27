// Tests the layout of the tiles and the decisions about their content.

#include <algorithm>
#include <cstddef>
#include <cstdio>
#include <exception>
#include <span>
#include <stdexcept>
#include <string>

#include "../tile.hpp"

namespace {
using ix::av::PictureSize;

constexpr auto HD = PictureSize{1920, 1080};
constexpr auto LARGEST = PictureSize{16384, 16384};

void check(bool condition, std::string const &what) {
  if (!condition) {
    throw std::runtime_error{what};
  }
}

void checkArea(ix_multiviewer_rect const &area, PictureSize output,
               PixelRect const &expected) {
  auto const actual = pixelArea(area, output);
  check(actual == expected,
        "the area is " + std::to_string(actual.width) + "x"
            + std::to_string(actual.height) + " at " + std::to_string(actual.x)
            + ", " + std::to_string(actual.y) + " instead of "
            + std::to_string(expected.width) + "x"
            + std::to_string(expected.height) + " at "
            + std::to_string(expected.x) + ", " + std::to_string(expected.y));
}

void testRounding() {
  for (auto const size : {PictureSize{2, 1}, HD, LARGEST}) {
    checkArea({0, 0, 1, 1}, size, {0, 0, size.width, size.height});
  }
  checkArea({0.25F, 0.5F, 0.5F, 0.25F}, HD, {480, 540, 960, 270});
  // 0.7 and 0.3 have a sum above 1 as floats.
  checkArea({0.7F, 0.7F, 0.3F, 0.3F}, HD, {1344, 756, 576, 324});
  // The edges are at 192.96, 385.92, 108.54 and 217.08.
  checkArea({0.1005F, 0.1005F, 0.1005F, 0.1005F}, HD, {192, 109, 194, 108});
}

void testSmallestArea() {
  checkArea({0, 0, 0.01F, 0.01F}, {2, 1}, {0, 0, 2, 1});
  checkArea({0.99F, 0.99F, 0.01F, 0.01F}, {2, 1}, {0, 0, 2, 1});
  checkArea({0.99F, 0.99F, 0.01F, 0.01F}, {96, 48}, {94, 47, 2, 1});
  checkArea({0.5F, 0.5F, 0.01F, 0.01F}, {96, 48}, {48, 24, 2, 1});
}

// Tiles that touch in fractions also touch in pixels, and cover the output.
void testTouchingEdges() {
  for (auto const size : {PictureSize{1366, 767}, PictureSize{1280, 720}, HD,
                          PictureSize{3840, 2160}, LARGEST}) {
    for (auto count = 1U; count <= 100; ++count) {
      auto const length = 1.0F / static_cast<float>(count);
      auto x = 0U;
      auto y = 0U;
      for (auto i = 0U; i < count; ++i) {
        auto const start = static_cast<float>(i) / static_cast<float>(count);
        auto const area = pixelArea({start, start, length, length}, size);
        check(area.x == x && area.y == y && area.x % 2 == 0
                  && area.width % 2 == 0 && !area.isEmpty(),
              "tile " + std::to_string(i) + " of " + std::to_string(count)
                  + " does not touch the previous one");
        x += area.width;
        y += area.height;
      }
      check(x == size.width && y == size.height,
            std::to_string(count) + " tiles do not cover the output");
    }
  }
}

void testBoxes() {
  auto const tile = PixelRect{480, 270, 480, 271};
  auto const inside = insideBorder(tile, 4);
  check(insideBorder(tile, 0) == tile, "a tile without a border");
  check(inside == PixelRect{484, 274, 472, 263}, "the inside of a border");
  check(insideBorder(tile, 136).isEmpty() && insideBorder(tile, 256).isEmpty(),
        "the inside of a border that covers the tile");

  check(labelBox(inside, 28) == PixelRect{484, 509, 472, 28}, "label box");
  check(centerBox(inside, 28) == PixelRect{484, 391, 472, 28}, "center box");
  check(labelBox(inside, 1000) == inside && centerBox(inside, 1000) == inside,
        "a line that is higher than the tile");
  check(labelBox(inside, -1).isEmpty() && centerBox(inside, 0).isEmpty(),
        "a font without a line height");
  check(labelBox(insideBorder(tile, 256), 28).isEmpty(),
        "the box in a tile without an inside");
}

struct AtlasData {
  std::int32_t lineHeight = 20;
  ix_av_character character = {'a', 1};
  ix_av_glyph glyphs[2] = {{0, 0, 0, 0, 0, 0}, {10, 0, -8, 0, 0, 0}};
};

void testText() {
  auto const data = AtlasData{};
  auto const atlas
      = ix::av::GlyphAtlas{{.size_count = 1,
                            .character_count = 1,
                            .glyph_count = 2,
                            .characters_offset = offsetof(AtlasData, character),
                            .glyphs_offset = offsetof(AtlasData, glyphs),
                            .coverage_offset = sizeof(data),
                            .coverage_size = 0},
                           std::as_bytes(std::span{&data, 1})};

  auto const box = PixelRect{100, 200, 40, 20};
  auto const fits = textInBox(atlas, "aaaa", 0, box);
  check(fits.align == ix::av::Align::CENTER && fits.x == 20
            && fits.baseline == 16,
        "a text that fits into its box");
  auto const tooLong = textInBox(atlas, "aaaaa", 0, box);
  check(tooLong.align == ix::av::Align::LEFT && tooLong.x == 0
            && tooLong.baseline == 16,
        "a text that is too long for its box");

  auto const label = [](std::string const &text) {
    auto source = ix_multiviewer_source{};
    std::ranges::copy(text, source.label);
    return std::string{labelText(source)};
  };
  auto const longest = std::string(sizeof(ix_multiviewer_source::label), 'a');
  check(label("CAM 1") == "CAM 1" && label("") == ""
            && label(longest) == longest,
        "the text of a label");
  check(label("a\nb") == "a" && label("a\r\nb") == "a" && label("\na") == "",
        "the first line of a label");
}

void testSignal() {
  auto const input = [](ix_input_state state, std::int64_t ageMs) {
    auto result = ix::Input{};
    result.state = state;
    result.ageNs = ageMs * 1'000'000;
    return result;
  };
  for (auto const state : {IX_INPUT_LIVE, IX_INPUT_REPEATED}) {
    check(hasGrain(input(state, 60'000)), "an input with a grain");
    check(!isLost(input(state, -20), 100) && !isLost(input(state, 100), 100)
              && isLost(input(state, 101), 100)
              && !isLost(input(state, 60'000), 60'000),
          "the age of a grain");
  }
  for (auto const state :
       {IX_INPUT_REPLACED, IX_INPUT_SKIPPED, IX_INPUT_UNCONNECTED}) {
    check(!hasGrain(input(state, 0)) && isLost(input(state, 0), 100),
          "an input without a grain");
  }
}

bool isSame(ix_color const &a, ix_color const &b) {
  return a.red == b.red && a.green == b.green && a.blue == b.blue
         && a.opacity == b.opacity;
}

void testColors() {
  auto const own = ix_multiviewer_dark_color{0.1F, 0.2F, 0.3F, 0.4F};
  auto const border = ix_multiviewer_border{.thickness = 4, .color = own};
  auto style = ix_multiviewer_label_style{};
  style.box_color = own;
  auto const expected = ix_color{0.1F, 0.2F, 0.3F, 0.4F};
  check(isSame(borderColor(border, IX_MULTIVIEWER_TALLY_OFF), expected)
            && isSame(labelBoxColor(style, false), expected),
        "the colors of the tile");
  check(isSame(borderColor(border, IX_MULTIVIEWER_TALLY_RED), {1, 0, 0, 1})
            && isSame(borderColor(border, IX_MULTIVIEWER_TALLY_GREEN),
                      {0, 1, 0, 1})
            && isSame(borderColor(border, IX_MULTIVIEWER_TALLY_AMBER),
                      {1, 0.75F, 0, 1})
            && isSame(labelBoxColor(style, true), {1, 0, 0, 1}),
        "the colors of a tally and an alarm");
}
} // namespace

int main() {
  try {
    testRounding();
    testSmallestArea();
    testTouchingEdges();
    testBoxes();
    testText();
    testSignal();
    testColors();
    return 0;
  } catch (std::exception const &exception) {
    std::fprintf(stderr, "failed: %s\n", exception.what());
    return 1;
  }
}
