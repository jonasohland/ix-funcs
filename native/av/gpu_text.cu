#include <ix/av/gpu_text.hpp>

#include <algorithm>
#include <span>

#include <ix/log.hpp>

namespace ix::av {
namespace {
constexpr auto BLOCKS = 256U;
constexpr auto THREADS = 256U;

// Stream::copy would wait until the copies of all inputs have finished, because
// the GPU does the copies from the host one after the other.
__global__ void loadGlyphs(PlacedGlyph *target, PlacedGlyph const *host,
                           std::uint32_t count) {
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x; i < count;
       i += gridDim.x * blockDim.x) {
    target[i] = host[i];
  }
}

__global__ void drawTextPairs(TextStep step, TextArea area) {
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x;
       i < area.pairCount * area.lineCount; i += gridDim.x * blockDim.x) {
    drawTextPair(step, area.firstLine + i / area.pairCount,
                 area.firstPair + i % area.pairCount);
  }
}
} // namespace

GpuTextPainter::GpuTextPainter(std::uint32_t maxGlyphs)
    : _maxGlyphs{maxGlyphs}
    , _host{std::max(maxGlyphs, 1U) * sizeof(PlacedGlyph)}
    , _gpu{_host.size()} {}

void GpuTextPainter::draw(Stream &stream, MutablePlanarFrame<Gpu> const &target,
                          GlyphAtlas const &atlas, std::uint8_t const *coverage,
                          TextLine const &line, Ink const &ink) {
  checkTarget(target);
  if (ink.opacity == 0) {
    return;
  }
  auto const picture = PictureSize{target.width, target.height};
  auto *const host = static_cast<PlacedGlyph *>(_host.data()) + _glyphCount;
  auto const count = static_cast<std::uint32_t>(
      placeGlyphs(atlas, line, picture, {host, _maxGlyphs - _glyphCount}));
  if (count == 0) {
    return;
  }
  auto *const glyphs = static_cast<PlacedGlyph *>(_gpu.data()) + _glyphCount;
  _glyphCount += count;
  loadGlyphs<<<1, THREADS, 0, stream.native()>>>(glyphs, host, count);
  checkCuda(cudaGetLastError(), "launch loadGlyphs");

  auto const area = textArea({host, count}, picture);
  auto const pairs = area.pairCount * area.lineCount;
  IX_LOG_TRACE("draw {} glyphs", count);
  drawTextPairs<<<std::min(BLOCKS, (pairs + THREADS - 1) / THREADS), THREADS, 0,
                  stream.native()>>>(
      TextStep{glyphs, count, coverage, target, ink}, area);
  checkCuda(cudaGetLastError(), "launch drawTextPairs");
}
} // namespace ix::av
