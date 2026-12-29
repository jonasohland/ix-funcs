#include "level.hpp"

#include <algorithm>
#include <array>
#include <format>
#include <stdexcept>

namespace {
struct Level {
  std::uint16_t code;
  std::uint32_t maxWidth;
  std::uint32_t maxHeight;
  std::uint64_t maxPixels;
  std::uint64_t maxPixelsPerSecond;
};

// ISO/IEC 21122-2, Annex A. VSF TR-08 does not allow the levels 4k-1 and 8k-1,
// so the next higher ones are used.
constexpr auto LEVELS = std::array{
    Level{0x0400, 1280, 5120, 2'621'440, 83'558'400},        // 1k-1
    Level{0x1000, 2048, 8192, 4'194'304, 133'693'440},       // 2k-1
    Level{0x2400, 4096, 16384, 16'777'216, 534'773'760},     // 4k-2
    Level{0x2800, 4096, 16384, 16'777'216, 1'069'547'520},   // 4k-3
    Level{0x3400, 8192, 32768, 67'108'864, 2'139'095'040},   // 8k-2
    Level{0x3800, 8192, 32768, 67'108'864, 4'278'190'080},   // 8k-3
    Level{0x4000, 10240, 40960, 104'857'600, 3'342'336'000}, // 10k-1
};

struct Sublevel {
  std::uint16_t code;
  float maxBitsPerPixel;
};

constexpr auto SUBLEVELS = std::array{
    Sublevel{0x04, 3},  Sublevel{0x06, 4},
    Sublevel{0x08, 6},  Sublevel{0x0c, 9},
    Sublevel{0x10, 12}, Sublevel{0x80, 36}, // Full, for the profile High 444.12
};
} // namespace

std::uint16_t selectLevel(ix_video_format const &format, float bitsPerPixel) {
  auto const pixels = std::uint64_t{format.width} * format.height;
  auto const &rate = format.rate;
  auto const level = std::ranges::find_if(LEVELS, [&](Level const &limits) {
    return format.width <= limits.maxWidth && format.height <= limits.maxHeight
           && pixels <= limits.maxPixels
           && static_cast<double>(pixels) * rate.numerator
                  <= static_cast<double>(limits.maxPixelsPerSecond)
                         * rate.denominator;
  });
  if (level == LEVELS.end()) {
    throw std::invalid_argument{std::format(
        "no level of JPEG XS allows {}x{} at {}/{} frames per second",
        format.width, format.height, rate.numerator, rate.denominator)};
  }
  auto const sublevel
      = std::ranges::find_if(SUBLEVELS, [&](Sublevel const &limits) {
          return bitsPerPixel <= limits.maxBitsPerPixel;
        });
  if (sublevel == SUBLEVELS.end()) {
    throw std::invalid_argument{std::format(
        "no sublevel of JPEG XS allows {} bits per pixel", bitsPerPixel)};
  }
  return level->code | sublevel->code;
}
