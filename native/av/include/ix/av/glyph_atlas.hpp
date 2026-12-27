#pragma once

#include <algorithm>
#include <cassert>
#include <cstddef>
#include <cstdint>
#include <span>
#include <stdexcept>

#include <ix/av/v1/glyph_atlas.native.h>

namespace ix::av {
// Reads the glyphs of a font in several sizes, which `glyph_atlas` in
// crates/ix-av has written. It is valid as long as the data.
class GlyphAtlas {
public:
  // Throws an exception if the size of the data does not match the description.
  GlyphAtlas(ix_av_glyph_atlas const &info, std::span<std::byte const> data)
      : _info{info}, _data{data.data()} {
    if (std::size_t{info.coverage_offset} + info.coverage_size != data.size()) {
      throw std::invalid_argument{"the glyph atlas has the wrong size"};
    }
  }

  std::uint32_t sizeCount() const { return _info.size_count; }

  // `size` is the position in the sizes.
  std::int32_t lineHeight(std::uint32_t size) const {
    assert(size < _info.size_count);
    return at<std::int32_t>(0)[size];
  }

  // Returns the glyph for unknown characters if the font does not have the
  // character.
  ix_av_glyph const &glyph(std::uint32_t size, char32_t character) const {
    assert(size < _info.size_count);
    auto const characters = std::span{
        at<ix_av_character>(_info.characters_offset), _info.character_count};
    auto const codePoint = static_cast<std::uint32_t>(character);
    auto const found = std::ranges::lower_bound(characters, codePoint, {},
                                                &ix_av_character::code_point);
    auto const known
        = found != characters.end() && found->code_point == codePoint;
    return at<ix_av_glyph>(
        _info.glyphs_offset)[std::size_t{size} * _info.glyph_count
                             + (known ? found->glyph : 0)];
  }

  // Of all glyphs. `ix_av_glyph::offset` is a position in it.
  std::span<std::uint8_t const> coverage() const {
    return {at<std::uint8_t>(_info.coverage_offset), _info.coverage_size};
  }

private:
  template <typename T> T const *at(std::uint32_t offset) const {
    return reinterpret_cast<T const *>(_data + offset);
  }

  ix_av_glyph_atlas _info;
  std::byte const *_data;
};
} // namespace ix::av
