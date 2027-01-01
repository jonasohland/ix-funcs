#include "jpeg_xs_encoder.hpp"

#include <stdexcept>
#include <string>

#include <ix/gpu.hpp>
#include <ix/log.hpp>

namespace {
template <typename Function> void checkJxs(Function &&function) {
  auto error = ix_jxs_error{};
  if (function(&error) != IX_JXS_OK) {
    throw std::runtime_error{std::string{"JPEG XS: "} + error.message};
  }
}

// VSF TR-08 does not allow all formats and sizes that JPEG XS allows.
bool isInTr08(ix_jxs_config config) {
  config.conformance = IX_JXS_CONFORMANCE_TR08;
  auto size = std::size_t{0};
  auto error = ix_jxs_error{};
  return ix_jxs_max_codestream_size(&config, &size, &error) == IX_JXS_OK
         && config.target_size <= size;
}

ix_jxs_config toJxs(JpegXsEncoder::Config const &config) {
  auto const &format = config.format;
  auto jxs = ix_jxs_config{
      .layout = IX_JXS_LAYOUT_V210,
      .width = format.width,
      .height = format.height,
      .source_location = IX_JXS_LOCATION_GPU,
      .destination_location = IX_JXS_LOCATION_HOST,
      .frame_rate_numerator = format.rate.numerator,
      .frame_rate_denominator = format.rate.denominator,
      .packet_raw_mode = 0,
      .target_size = JpegXsEncoder::codestreamSize(config),
      .conformance = IX_JXS_CONFORMANCE_2019,
  };
  if (isInTr08(jxs)) {
    jxs.conformance = IX_JXS_CONFORMANCE_TR08;
  }
  return jxs;
}
} // namespace

std::size_t JpegXsEncoder::codestreamSize(Config const &config) {
  auto const pixels = std::uint64_t{config.format.width} * config.format.height;
  return static_cast<std::size_t>(static_cast<double>(pixels)
                                  * config.bits_per_pixel / 8);
}

std::size_t JpegXsEncoder::maxCodestreamSize(Config const &config) {
  auto const jxs = toJxs(config);
  auto size = std::size_t{0};
  checkJxs([&](ix_jxs_error *error) {
    return ix_jxs_max_codestream_size(&jxs, &size, error);
  });
  return size;
}

void JpegXsEncoder::Destroy::operator()(ix_jxs_encoder *encoder) const {
  // The context of the encoder must be current.
  cudaSetDevice(gpu);
  ix_jxs_encoder_destroy(encoder);
}

JpegXsEncoder::JpegXsEncoder(Config const &config)
    : _size{codestreamSize(config)} {
  auto gpu = 0;
  ix::checkCuda(cudaGetDevice(&gpu), "cudaGetDevice");
  auto const jxs = toJxs(config);
  auto *encoder = static_cast<ix_jxs_encoder *>(nullptr);
  checkJxs([&](ix_jxs_error *error) {
    return ix_jxs_encoder_create(&jxs, &encoder, error);
  });
  _encoder = {encoder, Destroy{gpu}};
  IX_LOG_INFO("created for {}x{} v210 with {} bytes for each frame, level of "
              "{}",
              jxs.width, jxs.height, _size,
              jxs.conformance == IX_JXS_CONFORMANCE_TR08
                  ? "VSF TR-08"
                  : "ISO/IEC 21122-2:2019");
}

void JpegXsEncoder::process(ix::Tick const &, Params const &, Values const &,
                            ix::Inputs in, ix::Outputs out,
                            ix::Stream &stream) {
  auto const input = in[0].video<ix::Gpu>();
  auto const &output = out[0].data();
  auto const frame = ix_jxs_frame{
      .planes = {input.planes[0]},
      .strides = {input.layout.strides[0]},
      .destination = output.data,
      .destination_size = output.capacity,
      .target_size = _size,
  };
  checkJxs([&](ix_jxs_error *error) {
    return ix_jxs_encoder_encode(_encoder.get(), &frame, stream.native(),
                                 &_frame, error);
  });
  *output.size = _size;
}

void JpegXsEncoder::finish() {
  checkJxs([&](ix_jxs_error *error) {
    return ix_jxs_encoder_read_result(_encoder.get(), _frame, error);
  });
}
