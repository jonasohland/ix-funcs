// Compares the inner loops for audio with simple calculations.

#include <cmath>
#include <cstdio>
#include <exception>
#include <stdexcept>
#include <string>
#include <vector>

#include <ix/av/gain.hpp>
#include <ix/av/mix.hpp>

namespace {
constexpr auto MAX_COUNT = std::uint32_t{2400};

struct alignas(64) Channel {
  float samples[MAX_COUNT];
};

void check(bool condition, std::string const &what) {
  if (!condition) {
    throw std::runtime_error{what};
  }
}

bool isNear(double a, double b) { return std::abs(a - b) < 1e-3; }

// Integers and gains in steps of 1/4 have exact sums.
float sample(std::size_t channel, std::uint32_t position) {
  return static_cast<float>((channel * 31 + position * 7) % 1000) - 500;
}

float gain(std::size_t channel) {
  return static_cast<float>(channel % 9) / 4 - 1;
}

void testMix(std::size_t channelCount, std::uint32_t count) {
  auto channels = std::vector<Channel>(channelCount);
  auto inputs = std::vector<float const *>{};
  auto gains = std::vector<float>{};
  for (auto channel = std::size_t{0}; channel < channelCount; ++channel) {
    for (auto i = std::uint32_t{0}; i < MAX_COUNT; ++i) {
      channels[channel].samples[i] = sample(channel, i);
    }
    inputs.push_back(channels[channel].samples);
    gains.push_back(gain(channel));
  }
  auto output = Channel{};
  for (auto &value : output.samples) {
    value = 3;
  }
  ix::av::mix(inputs, gains, output.samples, count);
  for (auto i = std::uint32_t{0}; i < MAX_COUNT; ++i) {
    auto expected = 3.0F;
    for (auto channel = std::size_t{0}; i < count && channel < channelCount;
         ++channel) {
      expected += sample(channel, i) * gain(channel);
    }
    check(output.samples[i] == expected, std::to_string(channelCount)
                                             + " inputs, sample "
                                             + std::to_string(i));
  }
}

void testSlopes() {
  auto const slope = ix::av::GainSlope{0.25F, 0.5F / 480};
  auto input = Channel{};
  auto mixed = Channel{};
  auto scaled = Channel{};
  for (auto i = std::uint32_t{0}; i < MAX_COUNT; ++i) {
    input.samples[i] = scaled.samples[i] = sample(1, i);
    mixed.samples[i] = 3;
  }
  ix::av::mix(input.samples, slope, mixed.samples, 480);
  ix::av::scale(scaled.samples, slope, 480);
  for (auto i = std::uint32_t{0}; i < 480; ++i) {
    auto const expected = sample(1, i) * (0.25 + 0.5 * i / 480);
    check(isNear(mixed.samples[i], 3 + expected), "mix with a slope");
    check(isNear(scaled.samples[i], expected), "scale with a slope");
  }
  check(mixed.samples[480] == 3 && scaled.samples[480] == sample(1, 480),
        "samples after the slope");
  ix::av::scale(input.samples, 0.5F, 48);
  check(input.samples[47] == sample(1, 47) / 2
            && input.samples[48] == sample(1, 48),
        "scale");
}

void testRamp() {
  auto ramp = ix::av::GainRamp{1};
  check(ramp.remaining(0) == 0 && ramp.at(0) == 1, "constant gain");
  check(!ramp.set(1, 1000, 480), "the same target");
  check(ramp.set(0, 1000, 480), "another target");
  check(ramp.at(1000) == 1 && ramp.at(1120) == 0.75F && ramp.at(1480) == 0,
        "gains of the ramp");
  check(ramp.remaining(1120) == 360, "remaining samples");
  check(!ramp.isSilent(1479) && ramp.isSilent(1480), "end of the ramp");
  check(ramp.slope(1240).start == 0.5F
            && isNear(ramp.slope(1240).step * 480, -1),
        "slope");

  check(!ramp.set(0, 1240, 48), "a ramp does not start again");
  check(ramp.remaining(1240) == 240, "the ramp continues");
  check(ramp.set(1, 1240, 240), "a new target during the ramp");
  check(ramp.at(1240) == 0.5F && ramp.at(1360) == 0.75F && ramp.at(1480) == 1,
        "the new ramp begins with the current gain");
  check(ramp.set(0, 2000, 0) && ramp.isSilent(2000), "change without a ramp");
}
} // namespace

int main() {
  try {
    for (auto const channelCount : {0, 1, 7, 8, 9, 16, 64}) {
      for (auto const count : {48, 480, 2400}) {
        testMix(channelCount, count);
      }
    }
    testSlopes();
    testRamp();
    return 0;
  } catch (std::exception const &exception) {
    std::fprintf(stderr, "failed: %s\n", exception.what());
    return 1;
  }
}
