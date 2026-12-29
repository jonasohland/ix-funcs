#pragma once

#include <cstdint>
#include <memory>
#include <optional>
#include <span>

#include <jpeg_xs_cpu_decoder.native.h>

#include <SvtJpegxsDec.h>

#include <ix/av/planar.hpp>
#include <ix/av/v210_kernels.hpp>
#include <ix/processor.hpp>

class JpegXsCpuDecoder {
public:
  using Config = ix_jpeg_xs_cpu_decoder_config;
  using Params = ix::None;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_DATA, IX_LOCATION_HOST}};
  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_VIDEO, IX_LOCATION_HOST}};

  explicit JpegXsCpuDecoder(Config const &config);

  // Waits until the picture is complete. It only creates a decoder for the
  // first codestream and after a change of the picture header.
  void process(ix::Tick const &tick, Params const &params, Values const &values,
               ix::Inputs in, ix::Outputs out);
  // Throws InvalidInput if the last codestream cannot be decoded.
  void finish();

private:
  struct Close {
    void operator()(svt_jpeg_xs_decoder_api_t *decoder) const;
  };
  using Decoder = std::unique_ptr<svt_jpeg_xs_decoder_api_t, Close>;

  // The functions throw InvalidInput for an error in the codestream.
  // Returns the codestream without the bytes after its end.
  std::span<std::uint8_t> readHeader(ix::DataInput const &input) const;
  Decoder create(std::span<std::uint8_t const> codestream) const;
  // Writes the picture to `_picture`.
  void decode(std::span<std::uint8_t> codestream);

  std::uint32_t _width;
  std::uint32_t _height;
  std::uint32_t _threads;
  ix::av::V210Kernels const &_kernels;
  ix::av::PlanarBuffer _picture;
  // Null before the first codestream that was decoded.
  Decoder _decoder;
  // Why the current codestream was not decoded.
  std::optional<ix::InvalidInput> _rejection;
  // The number of codestreams since the last good one.
  std::uint64_t _failureCount = 0;
};
