#pragma once

#include <cstdint>

namespace ix::av {
// The gain of the sample i is start + step * i.
struct GainSlope {
  float start;
  float step;
};

// A gain that changes linearly to a new target. Times are numbers of samples
// since the TAI epoch, so lost blocks do not delay the end of a ramp.
class GainRamp {
public:
  GainRamp() = default;

  explicit GainRamp(float gain)
      : _from{gain}, _target{gain} {}

  // Starts a ramp from the current gain. Returns false and changes nothing if
  // the target is the same as before.
  bool set(float target, std::uint64_t now, std::uint32_t length) {
    if (target == _target) {
      return false;
    }
    _from = at(now);
    _target = target;
    _start = now;
    _length = length;
    return true;
  }

  float target() const { return _target; }

  // The number of samples until the gain has its target.
  std::uint32_t remaining(std::uint64_t now) const {
    auto const elapsed = now - _start;
    return elapsed < _length ? static_cast<std::uint32_t>(_length - elapsed)
                             : 0;
  }

  bool isSilent(std::uint64_t now) const {
    return _target == 0 && remaining(now) == 0;
  }

  float at(std::uint64_t now) const {
    if (remaining(now) == 0) {
      return _target;
    }
    auto const position = static_cast<double>(now - _start) / _length;
    return static_cast<float>(_from + (_target - _from) * position);
  }

  // Is valid for the remaining samples.
  GainSlope slope(std::uint64_t now) const {
    return {at(now), (_target - _from) / static_cast<float>(_length)};
  }

private:
  float _from = 0;
  float _target = 0;
  std::uint64_t _start = 0;
  std::uint32_t _length = 0;
};
} // namespace ix::av
