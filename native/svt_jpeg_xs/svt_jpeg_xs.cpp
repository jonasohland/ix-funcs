#include <ix/svt_jpeg_xs.hpp>

#include <algorithm>
#include <cstdarg>
#include <cstdio>
#include <format>
#include <iterator>
#include <string_view>

#include <ix/log.hpp>

namespace ix::svt {
namespace {
void writeLog(void *, SvtLogLevel, char const *, char const *format,
              va_list arguments) {
  char buffer[512];
  auto const length
      = std::vsnprintf(buffer, std::size(buffer), format, arguments);
  auto message
      = std::string_view{buffer, static_cast<std::size_t>(std::clamp<int>(
                                     length, 0, std::size(buffer) - 1))};
  while (message.ends_with('\n')) {
    message.remove_suffix(1);
  }
  if (!message.empty()) {
    IX_LOG_DEBUG("{}", message);
  }
}

char const *describe(SvtJxsErrorType_t error) {
  switch (error) {
  case SvtJxsErrorInsufficientResources:
  // The decoder only returns this error after a failed allocation.
  case SvtJxsErrorDecoderInternal:
    return "there is not enough memory or a thread cannot be created";
  case SvtJxsErrorBadParameter:
    return "a parameter is not valid";
  case SvtJxsErrorEncodeFrameError:
    return "the frame cannot be encoded";
  case SvtJxsErrorDecoderInvalidBitstream:
    return "the codestream is not valid";
  case SvtJxsErrorDecoderBitstreamTooShort:
    return "the codestream is too short";
  case SvtJxsErrorDecoderConfigChange:
    return "the picture header has changed";
  default:
    return "error";
  }
}
} // namespace

void useLog() { svt_jpeg_xs_set_log_callback(writeLog, nullptr); }

std::string toText(SvtJxsErrorType_t error) {
  return std::format("SVT-JPEG-XS: {} ({:#x})", describe(error),
                     static_cast<std::uint32_t>(error));
}

svt_jpeg_xs_image_buffer_t toImage(av::MutablePlanarFrame<Host> const &frame) {
  auto const bytes = [&](std::uint32_t stride) {
    return static_cast<std::uint32_t>(stride * frame.height
                                      * sizeof(std::int16_t));
  };
  auto const lumaSize = bytes(frame.lumaStride);
  auto const chromaSize = bytes(frame.chromaStride);
  return {
      .data_yuv = {frame.y, frame.cb, frame.cr},
      .stride = {frame.lumaStride, frame.chromaStride, frame.chromaStride},
      .alloc_size = {lumaSize, chromaSize, chromaSize},
      .release_ctx_ptr = nullptr,
      .ready_to_release = 0,
  };
}
} // namespace ix::svt
