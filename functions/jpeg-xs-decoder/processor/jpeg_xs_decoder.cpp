#include "jpeg_xs_decoder.hpp"

#include <stdexcept>
#include <string>

#include <ix/gpu.hpp>
#include <ix/log.hpp>

namespace {
// Errors that depend on the codestream do not end the function.
template <typename Function> void checkJxs(Function &&function) {
  auto error = ix_jxs_error{};
  auto const status = function(&error);
  auto const message = [&] { return std::string{"JPEG XS: "} + error.message; };
  switch (status) {
  case IX_JXS_OK:
    return;
  case IX_JXS_ERR_INVALID_CODESTREAM:
  case IX_JXS_ERR_UNSUPPORTED:
  case IX_JXS_ERR_HEADER_CHANGED:
    throw ix::InvalidInput{message()};
  default:
    throw std::runtime_error{message()};
  }
}

std::string toText(std::uint32_t width, std::uint32_t height) {
  return std::to_string(width) + "x" + std::to_string(height);
}
} // namespace

void JpegXsDecoder::Destroy::operator()(ix_jxs_decoder *decoder) const {
  // The context of the decoder must be current.
  cudaSetDevice(gpu);
  ix_jxs_decoder_destroy(decoder);
}

JpegXsDecoder::JpegXsDecoder(Config const &config)
    : _width{config.format.width}, _height{config.format.height} {
  ix::checkCuda(cudaGetDevice(&_gpu), "cudaGetDevice");
}

void JpegXsDecoder::process(ix::Tick const &, Params const &, Values const &,
                            ix::Inputs in, ix::Outputs out,
                            ix::Stream &stream) {
  auto const &input = in[0].data();
  _rejection.reset();
  try {
    auto const header = readHeader(input);
    if (_decoder == nullptr || !_header.adapt(header)) {
      create(input, header);
    }
    decode(input, out[0].video<ix::Gpu>(), stream);
  } catch (ix::InvalidInput const &error) {
    _rejection = error;
  }
}

void JpegXsDecoder::finish() {
  try {
    if (_rejection) {
      throw *_rejection;
    }
    readResult();
  } catch (ix::InvalidInput const &error) {
    if (_failureCount++ == 0) {
      IX_LOG_WARN("cannot decode a frame: {}", error.what());
    }
    throw;
  }
  if (_failureCount > 0) {
    IX_LOG_INFO("decodes again after {} frames with errors", _failureCount);
    _failureCount = 0;
  }
}

std::span<std::uint8_t>
JpegXsDecoder::readHeader(ix::DataInput const &input) const {
  if (input.size == 0) {
    throw ix::InvalidInput{"the codestream is empty"};
  }
  auto info = ix_jxs_info{};
  checkJxs([&](ix_jxs_error *error) {
    return ix_jxs_read_info(input.data, input.size, &info, error);
  });
  if (info.width != _width || info.height != _height) {
    throw ix::InvalidInput{"the codestream has "
                           + toText(info.width, info.height)
                           + " pixels instead of " + toText(_width, _height)};
  }
  if (info.component_count != 3) {
    throw ix::InvalidInput{"the codestream has an alpha channel"};
  }
  return {static_cast<std::uint8_t *>(input.data), info.header_size};
}

void JpegXsDecoder::create(ix::DataInput const &input,
                           std::span<std::uint8_t const> header) {
  _decoder.reset();
  auto const config = ix_jxs_decoder_config{
      .header = input.data,
      .header_size = input.size,
      .layout = IX_JXS_LAYOUT_V210,
      .source_location = IX_JXS_LOCATION_HOST,
      .destination_location = IX_JXS_LOCATION_GPU,
      .max_codestream_size = input.capacity,
  };
  auto *decoder = static_cast<ix_jxs_decoder *>(nullptr);
  checkJxs([&](ix_jxs_error *error) {
    auto const status = ix_jxs_decoder_create(&config, &decoder, error);
    // The picture header can need codestreams that are larger than the maximum.
    return status == IX_JXS_ERR_INVALID_ARGUMENT ? IX_JXS_ERR_UNSUPPORTED
                                                 : status;
  });
  _decoder = {decoder, Destroy{_gpu}};
  _header = PictureHeader{header};
  IX_LOG_INFO("created for {}x{} v210 with up to {} bytes for each frame",
              _width, _height, input.capacity);
}

void JpegXsDecoder::decode(ix::DataInput const &input,
                           ix::MutableFrame<ix::Gpu> const &output,
                           ix::Stream &stream) {
  auto const frame = ix_jxs_decoder_frame{
      .source = input.data,
      .source_size = input.size,
      .planes = {output.planes[0]},
      .strides = {output.layout.strides[0]},
  };
  checkJxs([&](ix_jxs_error *error) {
    return ix_jxs_decoder_decode(_decoder.get(), &frame, stream.native(),
                                 &_frame, error);
  });
}

void JpegXsDecoder::readResult() {
  checkJxs([&](ix_jxs_error *error) {
    auto const status
        = ix_jxs_decoder_read_result(_decoder.get(), _frame, error);
    // `adapt` finds each change that the library finds, so this is not
    // expected.
    if (status == IX_JXS_ERR_HEADER_CHANGED) {
      _header = {};
    }
    return status;
  });
}
