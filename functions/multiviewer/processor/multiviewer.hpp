#pragma once

#include <deque>
#include <iterator>
#include <string_view>

#include <multiviewer.native.h>

#include <ix/av/color.hpp>
#include <ix/av/gpu_planar.hpp>
#include <ix/av/gpu_scaler.hpp>
#include <ix/av/gpu_text.hpp>
#include <ix/processor.hpp>

#include "tile.hpp"

class Multiviewer {
public:
  using Config = ix_multiviewer_config;
  using Params = ix_multiviewer_params;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input_1", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_2", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_3", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_4", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_5", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_6", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_7", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_8", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_9", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_10", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_11", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_12", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_13", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_14", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_15", IX_MEDIA_VIDEO, IX_LOCATION_GPU},
         {"input_16", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
  static constexpr ix::TableSlot tables[]
      = {ix::tableSlot<ix_multiviewer_source>("sources")};
  static constexpr ix::AssetSlot assets[] = {
      ix::assetSlot<ix_av_glyph_atlas>("font", IX_LOCATION_HOST),
      ix::assetSlot<ix_multiviewer_background>("background", IX_LOCATION_HOST)};

  // The tiles are drawn while the pictures of later inputs are copied to the
  // GPU.
  static constexpr bool waitsForInputs = true;

  explicit Multiviewer(Config const &config);

  void process(ix::Tick const &tick, Params const &params, Values const &values,
               ix::Tables tables, ix::Assets assets, ix::Inputs in,
               ix::Outputs out, ix::Stream &stream);

private:
  static constexpr std::size_t MAX_TILES
      = std::size(ix_multiviewer_params{}.tiles);

  // What all texts of a tick need.
  struct TextContext {
    ix::av::GlyphAtlas atlas;
    ix::Stream &stream;
  };

  void loadCoverage(std::uint64_t version, ix::av::GlyphAtlas const &atlas,
                    ix::Stream &stream);
  void loadBackground(ix::Assets const &assets, ix::VideoLayout const &layout,
                      ix::Stream &stream);
  void updateLostSources(Params const &params, ix::Inputs in);

  void drawBackground(ix_multiviewer_dark_color const &color,
                      ix::Stream &stream);
  void drawTile(ix_multiviewer_tile const &tile,
                ix_multiviewer_source const &source, ix::Input const &input,
                bool lost, ix::av::GpuPictureScaler &scaler,
                TextContext const &context);
  // Fills the target with the part of the input, or with black if there is no
  // grain.
  void drawPicture(ix::Input const &input, ix_multiviewer_rect const &crop,
                   ix::av::MutablePlanarFrame<ix::Gpu> const &target,
                   ix::av::GpuPictureScaler &scaler, ix::Stream &stream);
  void drawText(std::string_view text, PixelRect const &box,
                ix_color const &boxColor,
                ix_multiviewer_label_style const &style,
                TextContext const &context);

  ix::av::MutablePlanarFrame<ix::Gpu> canvasPart(PixelRect const &rect) const;

  ix::av::PictureSize _size;
  ix::av::ColorCoding _coding;
  ix::av::GpuPlanarBuffer _canvas;
  ix::av::GpuPlanarBuffer _background;
  bool _hasBackground = false;
  std::uint64_t _backgroundVersion = 0;
  // The coverage of the glyph atlas.
  ix::GpuMemory _coverage;
  std::uint64_t _fontVersion = 0;
  ix::av::GpuTextPainter _painter;
  // For the scalers, and for the v210 picture of a new background.
  ix::GpuMemory _buffer;
  // One for each position in the tiles. They keep the filters for its size.
  std::deque<ix::av::GpuPictureScaler> _scalers;
  // Whether an input that is used has no signal.
  bool _isLost[std::size(inputs)] = {};
};
