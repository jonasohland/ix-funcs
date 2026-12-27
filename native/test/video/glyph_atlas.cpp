#include "glyph_atlas.hpp"

#include <span>
#include <stdexcept>
#include <string>
#include <string_view>

#include <ix/av/glyph_atlas.hpp>
#include <ix/av/utf8.hpp>

namespace {
using namespace ix::av;

void check(bool condition, std::string const &what) {
  if (!condition) {
    throw std::runtime_error{what};
  }
}

constexpr ix_av_glyph glyph(float advance) { return {advance, 0, 0, 0, 0, 0}; }

struct Data {
  std::int32_t lineHeights[2] = {20, 40};
  ix_av_character characters[3] = {{'a', 2}, {0xe9, 1}, {0x1f600, 2}};
  // The advance is 10 times the size plus the glyph.
  ix_av_glyph glyphs[6]
      = {glyph(0), glyph(1), glyph(2), glyph(10), glyph(11), glyph(12)};
  std::uint8_t coverage[4] = {1, 2, 3, 4};
};

constexpr auto INFO = ix_av_glyph_atlas{
    .size_count = 2,
    .character_count = 3,
    .glyph_count = 3,
    .characters_offset = offsetof(Data, characters),
    .glyphs_offset = offsetof(Data, glyphs),
    .coverage_offset = offsetof(Data, coverage),
    .coverage_size = sizeof(Data::coverage),
};

void testView() {
  auto const data = Data{};
  auto const bytes = std::as_bytes(std::span{&data, 1});
  auto const atlas = GlyphAtlas{INFO, bytes};
  check(atlas.sizeCount() == 2 && atlas.lineHeight(0) == 20
            && atlas.lineHeight(1) == 40,
        "line heights of the atlas");
  check(atlas.coverage().data() == data.coverage
            && atlas.coverage().size() == 4,
        "coverage of the atlas");
  for (auto const &[character, glyph] : {std::pair{U'a', 2},
                                         {U'\u00e9', 1},
                                         {U'\U0001f600', 2},
                                         {U'\0', 0},
                                         {U'b', 0},
                                         {U'\U0010ffff', 0}}) {
    for (auto const size : {0U, 1U}) {
      check(atlas.glyph(size, character).advance
                == static_cast<float>(size * 10 + glyph),
            "glyph of the character " + std::to_string(character));
    }
  }

  auto rejected = false;
  try {
    GlyphAtlas{INFO, bytes.first(bytes.size() - 1)};
  } catch (std::invalid_argument const &) {
    rejected = true;
  }
  check(rejected, "an atlas with the wrong size is accepted");
}

std::u32string decode(std::string_view text) {
  auto characters = std::u32string{};
  while (!text.empty()) {
    characters += takeCharacter(text);
  }
  return characters;
}

void testText() {
  check(decode("a\x7f\u0080\u07ff\u0800\uffff\U00010000\U0010ffff")
            == U"a\x7f\u0080\u07ff\u0800\uffff\U00010000\U0010ffff",
        "characters of a text");

  char const field[8] = "\u00e9a";
  char const full[3] = {'a', 'b', 'c'};
  check(fieldText(field) == "\u00e9a" && fieldText(full) == "abc",
        "text of a field");
}

// The compiler rejects a constant expression that reads after the end.
constexpr bool stopsAtTheEnd(char first) {
  char const array[] = {first};
  auto text = std::string_view{array, 1};
  takeCharacter(text);
  return text.empty();
}
static_assert(stopsAtTheEnd('\xc3') && stopsAtTheEnd('\xe2')
              && stopsAtTheEnd('\xf0') && stopsAtTheEnd('\xff'));
} // namespace

void testGlyphAtlas() {
  testView();
  testText();
}
