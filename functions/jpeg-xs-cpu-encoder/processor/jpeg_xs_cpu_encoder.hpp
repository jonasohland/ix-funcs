#pragma once

#include <cstddef>
#include <memory>

#include <jpeg_xs_cpu_encoder.native.h>

#include <SvtJpegxsEnc.h>

#include <ix/av/planar.hpp>
#include <ix/av/v210_kernels.hpp>
#include <ix/processor.hpp>

class JpegXsCpuEncoder {
public:
  using Config = ix_jpeg_xs_cpu_encoder_config;
  using Params = ix::None;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_HOST}};
  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_DATA, IX_LOCATION_HOST}};

  // Throws an exception if the format or the bit rate is not supported.
  static void check(Config const &config);
  // The size of each codestream in bytes.
  static std::size_t codestreamSize(Config const &config);
  // A size that is enough for each picture, also for one with noise. The
  // library fails if the headers alone need more than the size.
  static std::size_t minCodestreamSize(Config const &config);

  explicit JpegXsCpuEncoder(Config const &config);

  // Waits until the codestream is complete.
  void process(ix::Tick const &tick, Params const &params, Values const &values,
               ix::Inputs in, ix::Outputs out);

private:
  struct Close {
    void operator()(svt_jpeg_xs_encoder_api_t *encoder) const;
  };

  std::size_t _size;
  ix::av::V210Kernels const &_kernels;
  ix::av::PlanarBuffer _picture;
  std::unique_ptr<svt_jpeg_xs_encoder_api_t, Close> _encoder;
};
