#include "jpeg_xs_cpu_decoder.hpp"

#include <format>
#include <stdexcept>
#include <utility>

#include <ix/av/planar_v210.hpp>
#include <ix/log.hpp>
#include <ix/svt_jpeg_xs.hpp>

namespace {
constexpr auto BIT_DEPTH = 10;
constexpr auto START_OF_CODESTREAM = 0xff10;
constexpr auto COMPONENT_TABLE = 0xff13;
constexpr auto SLICE_HEADER = 0xff20;

// Whether the marker has a segment that can be before the first slice.
bool isHeaderSegment(int marker) {
  constexpr auto PICTURE_HEADER = 0xff12;
  constexpr auto COMPONENT_REGISTRATION = 0xff19;
  constexpr auto CAPABILITIES = 0xff50;
  return (marker >= PICTURE_HEADER && marker <= COMPONENT_REGISTRATION)
         || marker == CAPABILITIES;
}

// Returns whether all components have 10 bits, because the library only returns
// the bit depth of the first one. Throws InvalidInput if the segments before
// the first slice are not complete. For such a codestream, the library can read
// one byte after the end.
bool hasTenBits(std::span<std::uint8_t const> codestream) {
  auto position = std::size_t{0};
  auto const readNumber = [&] {
    if (codestream.size() - position < 2) {
      throw ix::InvalidInput{"the header of the codestream is not complete"};
    }
    auto const number = codestream[position] << 8 | codestream[position + 1];
    position += 2;
    return number;
  };
  if (readNumber() != START_OF_CODESTREAM) {
    throw ix::InvalidInput{"the codestream has no start marker"};
  }
  auto result = true;
  for (auto marker = readNumber(); marker != SLICE_HEADER;
       marker = readNumber()) {
    if (!isHeaderSegment(marker)) {
      throw ix::InvalidInput{std::format(
          "the codestream has the marker {:#x} in its header", marker)};
    }
    auto const start = position;
    auto const size = static_cast<std::size_t>(readNumber());
    if (size < 2 || size > codestream.size() - start) {
      throw ix::InvalidInput{"the header of the codestream is not complete"};
    }
    auto const end = start + size;
    if (marker == COMPONENT_TABLE) {
      // The bit depth is the first of the two bytes of each component.
      for (; position < end; position += 2) {
        result = result && codestream[position] == BIT_DEPTH;
      }
    }
    position = end;
  }
  return result;
}

// Errors that depend on the codestream do not end the function. The library
// returns SvtJxsErrorDecoderInternal if it cannot allocate memory.
void checkSvt(SvtJxsErrorType_t error) {
  switch (error) {
  case SvtJxsErrorNone:
    return;
  case SvtJxsErrorCorrupt_Frame:
  case SvtJxsErrorBadParameter:
  case SvtJxsErrorDecoderInvalidBitstream:
  case SvtJxsErrorDecoderBitstreamTooShort:
  case SvtJxsErrorDecoderConfigChange:
    throw ix::InvalidInput{ix::svt::toText(error)};
  default:
    throw std::runtime_error{ix::svt::toText(error)};
  }
}

SvtJxsErrorType_t run(svt_jpeg_xs_decoder_api_t &decoder,
                      std::span<std::uint8_t> codestream,
                      ix::av::MutablePlanarFrame<ix::Host> const &output) {
  auto frame = svt_jpeg_xs_frame_t{};
  frame.image = ix::svt::toImage(output);
  frame.bitstream.buffer = codestream.data();
  frame.bitstream.used_size = static_cast<std::uint32_t>(codestream.size());
  auto const error = svt_jpeg_xs_decoder_send_frame(&decoder, &frame, 1);
  return error != SvtJxsErrorNone
             ? error
             : svt_jpeg_xs_decoder_get_frame(&decoder, &frame, 1);
}
} // namespace

void JpegXsCpuDecoder::Close::operator()(
    svt_jpeg_xs_decoder_api_t *decoder) const {
  svt_jpeg_xs_decoder_close(decoder);
  delete decoder;
}

JpegXsCpuDecoder::JpegXsCpuDecoder(Config const &config)
    : _width{config.format.width}
    , _height{config.format.height}
    , _threads{config.threads}
    , _kernels{ix::av::v210Kernels().front()}
    , _picture{{_width, _height, false}} {
  ix::svt::useLog();
}

void JpegXsCpuDecoder::process(ix::Tick const &, Params const &, Values const &,
                               ix::Inputs in, ix::Outputs out) {
  _rejection.reset();
  try {
    decode(readHeader(in[0].data()));
    ix::av::pack(_kernels, _picture.frame(), out[0].video<ix::Host>(), 0);
  } catch (ix::InvalidInput const &error) {
    _rejection = error;
  }
}

void JpegXsCpuDecoder::finish() {
  if (_rejection) {
    if (_failureCount++ == 0) {
      IX_LOG_WARN("cannot decode a frame: {}", _rejection->what());
    }
    throw *_rejection;
  }
  if (_failureCount > 0) {
    IX_LOG_INFO("decodes again after {} frames with errors", _failureCount);
    _failureCount = 0;
  }
}

std::span<std::uint8_t>
JpegXsCpuDecoder::readHeader(ix::DataInput const &input) const {
  if (input.size == 0) {
    throw ix::InvalidInput{"the codestream is empty"};
  }
  auto const data = static_cast<std::uint8_t *>(input.data);
  auto const tenBits = hasTenBits({data, input.size});
  auto image = svt_jpeg_xs_image_config_t{};
  auto size = std::uint32_t{0};
  checkSvt(svt_jpeg_xs_decoder_get_single_frame_size_with_proxy(
      data, input.size, &image, &size, 1, proxy_mode_full));
  if (image.width != _width || image.height != _height) {
    throw ix::InvalidInput{
        std::format("the codestream has {}x{} pixels instead of {}x{}",
                    image.width, image.height, _width, _height)};
  }
  if (image.components_num == 4) {
    throw ix::InvalidInput{"the codestream has an alpha channel"};
  }
  if (image.format != COLOUR_FORMAT_PLANAR_YUV422 || !tenBits) {
    throw ix::InvalidInput{"the codestream is not 4:2:2 with 10 bits"};
  }
  if (size > input.size) {
    throw ix::InvalidInput{std::format(
        "the codestream has {} bytes instead of {}", input.size, size)};
  }
  return {data, size};
}

JpegXsCpuDecoder::Decoder
JpegXsCpuDecoder::create(std::span<std::uint8_t const> codestream) const {
  auto decoder = Decoder{new svt_jpeg_xs_decoder_api_t{}};
  decoder->use_cpu_flags = CPU_FLAGS_ALL;
  decoder->threads_num = _threads + ix::svt::CONTROL_THREADS;
  decoder->verbose = VERBOSE_NONE;
  auto image = svt_jpeg_xs_image_config_t{};
  checkSvt(svt_jpeg_xs_decoder_init(
      SVT_JPEGXS_API_VER_MAJOR, SVT_JPEGXS_API_VER_MINOR, decoder.get(),
      codestream.data(), codestream.size(), &image));
  return decoder;
}

void JpegXsCpuDecoder::decode(std::span<std::uint8_t> codestream) {
  auto const picture = _picture.frame();
  if (_decoder != nullptr) {
    auto const error = run(*_decoder, codestream, picture);
    if (error != SvtJxsErrorDecoderConfigChange) {
      checkSvt(error);
      return;
    }
  }
  // The old decoder stays if the new header is only damaged.
  auto decoder = create(codestream);
  checkSvt(run(*decoder, codestream, picture));
  _decoder = std::move(decoder);
  IX_LOG_INFO("created for {}x{} v210 with {} threads, conversion with {}",
              _width, _height, _threads, _kernels.name);
}
