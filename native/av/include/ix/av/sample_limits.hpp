#pragma once

#include <cstdint>

#include <ix/v1/media.native.h>

namespace ix::av {
// The range of the code values in an output.
struct SampleLimits {
  std::int16_t min;
  std::int16_t max;
};

constexpr SampleLimits sampleLimits(std::uint32_t range) {
  // SDI reserves four code values at both ends.
  return range == IX_RANGE_FULL ? SampleLimits{0, 1023} : SampleLimits{4, 1019};
}
} // namespace ix::av
