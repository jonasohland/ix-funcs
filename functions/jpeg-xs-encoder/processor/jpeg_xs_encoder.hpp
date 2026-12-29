#pragma once

#include <cstddef>
#include <cstdint>
#include <memory>

#include <jpeg_xs_encoder.native.h>

#include <ix/jxs.h>
#include <ix/processor.hpp>

class JpegXsEncoder {
public:
  using Config = ix_jpeg_xs_encoder_config;
  using Params = ix::None;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_DATA, IX_LOCATION_HOST}};

  // The size of each codestream in bytes.
  static std::size_t codestreamSize(Config const &config);
  // Throws an exception if JPEG XS does not support the format.
  static std::size_t maxCodestreamSize(Config const &config);

  explicit JpegXsEncoder(Config const &config);

  void process(ix::Tick const &tick, Params const &params, Values const &values,
               ix::Inputs in, ix::Outputs out, ix::Stream &stream);
  // Throws an exception if the last frame has no valid codestream.
  void finish();

private:
  struct Destroy {
    std::int32_t gpu;

    void operator()(ix_jxs_encoder *encoder) const;
  };

  std::size_t _size;
  std::uint64_t _frame = 0;
  std::unique_ptr<ix_jxs_encoder, Destroy> _encoder;
};
