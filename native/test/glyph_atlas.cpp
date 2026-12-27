// Reads a glyph atlas for the test of ix-processor.

#include <ix/av/glyph_atlas.hpp>

extern "C" void ix_test_glyph(ix_av_glyph_atlas const *info, void const *data,
                              std::size_t dataSize, std::uint32_t size,
                              std::uint32_t character, ix_av_glyph *glyph,
                              std::uint8_t const **coverage,
                              std::int32_t *lineHeight) {
  auto const atlas = ix::av::GlyphAtlas{
      *info, {static_cast<std::byte const *>(data), dataSize}};
  *glyph = atlas.glyph(size, character);
  *coverage = atlas.coverage().subspan(glyph->offset).data();
  *lineHeight = atlas.lineHeight(size);
}
