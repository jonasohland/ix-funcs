#include "multiviewer.hpp"

#include <algorithm>
#include <span>
#include <stdexcept>

#include <ix/av/gpu_canvas.hpp>
#include <ix/av/v210.hpp>
#include <ix/log.hpp>

namespace {
constexpr auto NO_SIGNAL = std::string_view{"NO SIGNAL"};
constexpr auto BLACK = ix_color{0, 0, 0, 1};
// MAX_ATLAS_SIZE in crates/ix-av.
constexpr auto MAX_COVERAGE_SIZE = std::size_t{16} << 20;
constexpr auto MAX_GLYPHS_PER_TILE
    = std::size(ix_multiviewer_source{}.label) + NO_SIGNAL.size();

std::span<ix_multiviewer_tile const>
tilesOf(ix_multiviewer_params const &params) {
  return {params.tiles, params.tiles_count};
}

ix::av::PictureSize maxInput(ix_multiviewer_config const &config) {
  return {config.max_input.width, config.max_input.height};
}

std::size_t frameSize(ix::av::PictureSize size) {
  return std::size_t{ix::av::v210Stride(size.width)} * size.height;
}
} // namespace

Multiviewer::Multiviewer(Config const &config)
    : _size{config.format.width, config.format.height}
    , _coding{ix::av::colorCoding(config.format)}
    , _canvas{{_size.width, _size.height, false}}
    , _background{_canvas.layout()}
    , _coverage{MAX_COVERAGE_SIZE}
    , _painter{static_cast<std::uint32_t>(MAX_TILES * MAX_GLYPHS_PER_TILE)}
    , _buffer{std::max(
          ix::av::GpuPictureScaler::bufferSize(maxInput(config), _size),
          frameSize(_size))} {
  for (auto i = std::size_t{0}; i < MAX_TILES; ++i) {
    _scalers.emplace_back(maxInput(config), _size, _buffer);
  }
  IX_LOG_INFO("created for {}x{} v210 and inputs up to {}x{}", _size.width,
              _size.height, config.max_input.width, config.max_input.height);
}

void Multiviewer::loadCoverage(std::uint64_t version,
                               ix::av::GlyphAtlas const &atlas,
                               ix::Stream &stream) {
  if (version == _fontVersion) {
    return;
  }
  auto const coverage = atlas.coverage();
  if (coverage.size() > _coverage.size()) {
    throw std::invalid_argument{"the glyph atlas is too large"};
  }
  if (!coverage.empty()) {
    stream.copy(_coverage.data(), coverage.data(), coverage.size());
  }
  _fontVersion = version;
  IX_LOG_DEBUG("the font has {} bytes of coverage", coverage.size());
}

void Multiviewer::loadBackground(ix::Assets const &assets,
                                 ix::VideoLayout const &layout,
                                 ix::Stream &stream) {
  if (assets.version(1) == _backgroundVersion) {
    return;
  }
  auto const picture = assets.get<ix_multiviewer_background>(1);
  _hasBackground = picture.info != nullptr;
  if (_hasBackground) {
    if (picture.data.size() != frameSize(_size)) {
      throw std::invalid_argument{"the background has the wrong size"};
    }
    stream.copy(_buffer.data(), picture.data.data(), picture.data.size());
    ix::av::unpack(stream,
                   ix::Frame<ix::Gpu>{layout, {_buffer.data(), nullptr}},
                   _background.frame());
  }
  _backgroundVersion = assets.version(1);
  IX_LOG_DEBUG("the background is {}",
               _hasBackground ? "a picture" : "a color");
}

void Multiviewer::updateLostSources(Params const &params, ix::Inputs in) {
  for (auto i = std::size_t{0}; i < in.size(); ++i) {
    auto const &input = in[i];
    if (input.state == IX_INPUT_SKIPPED) {
      continue;
    }
    auto const lost = isLost(input, params.signal_timeout_ms);
    if (lost && !_isLost[i]) {
      if (hasGrain(input)) {
        IX_LOG_WARN("{} is used but has no signal, its last grain is {} ms old",
                    inputs[i].name, input.ageNs / 1'000'000);
      } else {
        IX_LOG_WARN("{} is used but has no signal, it is black",
                    inputs[i].name);
      }
    } else if (!lost && _isLost[i]) {
      IX_LOG_INFO("{} has a signal again", inputs[i].name);
    }
    _isLost[i] = lost;
  }
}

ix::av::MutablePlanarFrame<ix::Gpu>
Multiviewer::canvasPart(PixelRect const &rect) const {
  return _canvas.frame().part(rect.x, rect.y, rect.width, rect.height);
}

void Multiviewer::drawBackground(ix_multiviewer_dark_color const &color,
                                 ix::Stream &stream) {
  if (_hasBackground) {
    // Both have the same layout.
    stream.copy(_canvas.frame().y, _background.frame().y,
                _canvas.layout().sampleCount() * sizeof(std::int16_t));
    return;
  }
  auto opaque = toColor(color);
  opaque.opacity = 1;
  ix::av::fill(stream, _canvas.frame(), ix::av::ink(_coding, opaque));
}

void Multiviewer::drawPicture(ix::Input const &input,
                              ix_multiviewer_rect const &crop,
                              ix::av::MutablePlanarFrame<ix::Gpu> const &target,
                              ix::av::GpuPictureScaler &scaler,
                              ix::Stream &stream) {
  if (!hasGrain(input)) {
    ix::av::fill(stream, target, ix::av::ink(_coding, BLACK));
    return;
  }
  ix::waitFor(stream, input);
  auto const frame = input.video<ix::Gpu>();
  scaler.scale(stream, frame, cropRegion(crop, frame.layout),
               ix::av::sampleLimits(frame.color.range), target);
  ix::av::convertColor(stream, target, ix::av::colorCoding(frame.color),
                       _coding);
}

void Multiviewer::drawText(std::string_view text, PixelRect const &box,
                           ix_color const &boxColor,
                           ix_multiviewer_label_style const &style,
                           TextContext const &context) {
  if (box.isEmpty()) {
    return;
  }
  auto const target = canvasPart(box);
  ix::av::fill(context.stream, target, ix::av::ink(_coding, boxColor));
  _painter.draw(context.stream, target, context.atlas,
                static_cast<std::uint8_t const *>(_coverage.data()),
                textInBox(context.atlas, text, style.size_index, box),
                ix::av::ink(_coding, style.text_color));
}

void Multiviewer::drawTile(ix_multiviewer_tile const &tile,
                           ix_multiviewer_source const &source,
                           ix::Input const &input, bool lost,
                           ix::av::GpuPictureScaler &scaler,
                           TextContext const &context) {
  auto const area = pixelArea(tile.area, _size);
  auto const inside = insideBorder(area, tile.border.thickness);
  auto const &style = tile.label;
  auto const lineHeight = context.atlas.lineHeight(style.size_index);
  auto const target = canvasPart(area);

  drawPicture(input, tile.crop, target, scaler, context.stream);
  if (lost) {
    drawText(NO_SIGNAL, centerBox(inside, lineHeight), toColor(style.box_color),
             style, context);
  }
  if (auto const text = labelText(source); style.visible && !text.empty()) {
    drawText(text, labelBox(inside, lineHeight),
             labelBoxColor(style, source.alarm), style, context);
  }
  ix::av::drawBorder(
      context.stream, target, tile.border.thickness,
      ix::av::ink(_coding, borderColor(tile.border, source.tally)));
}

void Multiviewer::process(ix::Tick const &, Params const &params,
                          Values const &, ix::Tables tables, ix::Assets assets,
                          ix::Inputs in, ix::Outputs out, ix::Stream &stream) {
  auto const font = assets.get<ix_av_glyph_atlas>(0);
  auto const context
      = TextContext{ix::av::GlyphAtlas{*font.info, font.data}, stream};
  auto const output = out[0].video<ix::Gpu>();
  auto const sources = tables.get<ix_multiviewer_source>(0).rows;
  loadCoverage(assets.version(0), context.atlas, stream);
  loadBackground(assets, output.layout, stream);
  updateLostSources(params, in);

  _painter.beginTick();
  drawBackground(params.background, stream);
  auto const tiles = tilesOf(params);
  for (auto i = std::size_t{0}; i < tiles.size(); ++i) {
    auto const input = tiles[i].input - 1;
    drawTile(tiles[i], sources[input], in[input], _isLost[input], _scalers[i],
             context);
  }
  ix::av::pack(stream, _canvas.frame(), output);
}
