#pragma once

#include <cstdint>
#include <memory>
#include <optional>
#include <span>

#include <jpeg_xs_decoder.native.h>

#include <ix/jxs.h>
#include <ix/processor.hpp>

#include "picture_header.hpp"

class JpegXsDecoder {
public:
  using Config = ix_jpeg_xs_decoder_config;
  using Params = ix::None;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_DATA, IX_LOCATION_HOST}};
  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};

  explicit JpegXsDecoder(Config const &config);

  // Waits for the GPU if it has to create a decoder, which is only the case for
  // the first codestream and after a change of the picture header.
  void process(ix::Tick const &tick, Params const &params, Values const &values,
               ix::Inputs in, ix::Outputs out, ix::Stream &stream);
  // Throws InvalidInput if the last codestream cannot be decoded.
  void finish();

private:
  struct Destroy {
    std::int32_t gpu;

    void operator()(ix_jxs_decoder *decoder) const;
  };

  // The functions throw InvalidInput for an error in the codestream.
  std::span<std::uint8_t> readHeader(ix::DataInput const &input) const;
  void create(ix::DataInput const &input, std::span<std::uint8_t const> header);
  void decode(ix::DataInput const &input,
              ix::MutableFrame<ix::Gpu> const &output, ix::Stream &stream);
  void readResult();

  std::uint32_t _width;
  std::uint32_t _height;
  std::int32_t _gpu = 0;
  std::unique_ptr<ix_jxs_decoder, Destroy> _decoder;
  // Of the decoder.
  PictureHeader _header;
  std::uint64_t _frame = 0;
  // Why the current codestream was not passed to the decoder.
  std::optional<ix::InvalidInput> _rejection;
  // The number of codestreams since the last good one.
  std::uint64_t _failureCount = 0;
};
