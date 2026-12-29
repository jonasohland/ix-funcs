#include "jpeg_xs_cpu_encoder.hpp"

#include <cstdint>
#include <stdexcept>

#include <ix/av/planar_v210.hpp>
#include <ix/log.hpp>
#include <ix/svt_jpeg_xs.hpp>

#include "level.hpp"

namespace {
constexpr auto MIN_WIDTH = std::uint32_t{64};
constexpr auto MIN_HEIGHT = std::uint32_t{4};
constexpr auto LINES_PER_PRECINCT = std::uint32_t{4};
// Ppih of High 444.12, which has two vertical wavelet decompositions.
constexpr auto PROFILE = std::uint16_t{0x4a40};

void checkSvt(SvtJxsErrorType_t error) {
  if (error != SvtJxsErrorNone) {
    throw std::runtime_error{ix::svt::toText(error)};
  }
}
} // namespace

void JpegXsCpuEncoder::Close::operator()(
    svt_jpeg_xs_encoder_api_t *encoder) const {
  svt_jpeg_xs_encoder_close(encoder);
  delete encoder;
}

void JpegXsCpuEncoder::check(Config const &config) {
  auto const &format = config.format;
  if (format.width % 2 != 0 || format.width < MIN_WIDTH) {
    throw std::invalid_argument{"the width is not even or below 64"};
  }
  if (format.height < MIN_HEIGHT) {
    throw std::invalid_argument{"the height is below 4"};
  }
  selectLevel(format, config.bits_per_pixel);
}

std::size_t JpegXsCpuEncoder::codestreamSize(Config const &config) {
  auto const pixels = std::uint64_t{config.format.width} * config.format.height;
  return static_cast<std::size_t>(static_cast<double>(pixels)
                                  * config.bits_per_pixel / 8);
}

std::size_t JpegXsCpuEncoder::minCodestreamSize(Config const &config) {
  auto const &format = config.format;
  auto const precincts
      = (format.height + LINES_PER_PRECINCT - 1) / LINES_PER_PRECINCT;
  // Above the sizes that were measured with this version of the library.
  return 128 + std::size_t{precincts} * (96 + format.width / 24);
}

JpegXsCpuEncoder::JpegXsCpuEncoder(Config const &config)
    : _size{codestreamSize(config)}
    , _kernels{ix::av::v210Kernels().front()}
    , _picture{{config.format.width, config.format.height, false}}
    , _encoder{new svt_jpeg_xs_encoder_api_t{}} {
  ix::svt::useLog();
  auto const &format = config.format;
  checkSvt(svt_jpeg_xs_encoder_load_default_parameters(
      SVT_JPEGXS_API_VER_MAJOR, SVT_JPEGXS_API_VER_MINOR, _encoder.get()));
  _encoder->source_width = format.width;
  _encoder->source_height = format.height;
  _encoder->input_bit_depth = 10;
  _encoder->colour_format = COLOUR_FORMAT_PLANAR_YUV422;
  // The library multiplies the quotient by the number of pixels.
  _encoder->bpp_numerator = static_cast<std::uint32_t>(_size * 8);
  _encoder->bpp_denominator = format.width * format.height;
  _encoder->threads_num = config.threads + ix::svt::CONTROL_THREADS;
  _encoder->verbose = VERBOSE_ERRORS;
  _encoder->profile_ppih_override = PROFILE;
  _encoder->level_plev_override = selectLevel(format, config.bits_per_pixel);
  // VSF TR-08 requires these values and the default number of decompositions.
  _encoder->ndecomp_h = 5;
  _encoder->ndecomp_v = 2;
  _encoder->quantization = 1;
  // The profile does not allow raw mode for single packets. The capabilities
  // are then empty, as in the edition of 2019.
  _encoder->coding_raw_disable = 1;
  _encoder->cap_compat = 1;
  _encoder->coding_vertical_prediction_mode = 1;
  checkSvt(svt_jpeg_xs_encoder_init(SVT_JPEGXS_API_VER_MAJOR,
                                    SVT_JPEGXS_API_VER_MINOR, _encoder.get()));
  IX_LOG_INFO("created for {}x{} v210 with {} bytes for each frame and {} "
              "threads, conversion with {}",
              format.width, format.height, _size, config.threads,
              _kernels.name);
}

void JpegXsCpuEncoder::process(ix::Tick const &, Params const &, Values const &,
                               ix::Inputs in, ix::Outputs out) {
  auto const picture = _picture.frame();
  ix::av::unpack(_kernels, in[0].video<ix::Host>(), 0, picture);

  auto const &output = out[0].data();
  auto frame = svt_jpeg_xs_frame_t{};
  frame.image = ix::svt::toImage(picture);
  frame.bitstream.buffer = static_cast<std::uint8_t *>(output.data);
  frame.bitstream.allocation_size = static_cast<std::uint32_t>(output.capacity);
  checkSvt(svt_jpeg_xs_encoder_send_picture(_encoder.get(), &frame, 1));
  checkSvt(svt_jpeg_xs_encoder_get_packet(_encoder.get(), &frame, 1));
  *output.size = frame.bitstream.used_size;
}
