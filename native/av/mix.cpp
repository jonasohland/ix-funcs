#include <ix/av/mix.hpp>

#include <cassert>
#include <cstddef>
#include <memory>

namespace ix::av {
namespace {
constexpr auto GRANULARITY = std::uint32_t{48};
constexpr auto ALIGNMENT = std::size_t{64};
// More inputs in one pass need fewer loads and stores of the output.
constexpr auto INPUTS_PER_PASS = std::size_t{8};

// Lets the compiler omit the code for the remaining samples.
std::uint32_t groups(std::uint32_t count) {
  assert(count % GRANULARITY == 0);
  return count / GRANULARITY;
}

template <std::size_t N>
void mixPass(float const *const *inputs, float const *gains,
             float *__restrict output, std::uint32_t count) {
  auto *const target = std::assume_aligned<ALIGNMENT>(output);
  for (auto group = std::uint32_t{0}; group < groups(count); ++group) {
    auto const first = std::size_t{group} * GRANULARITY;
    float sums[GRANULARITY];
    for (auto i = std::size_t{0}; i < GRANULARITY; ++i) {
      sums[i] = target[first + i];
    }
    for (auto input = std::size_t{0}; input < N; ++input) {
      auto const *source = inputs[input] + first;
      auto const gain = gains[input];
      for (auto i = std::size_t{0}; i < GRANULARITY; ++i) {
        sums[i] += source[i] * gain;
      }
    }
    for (auto i = std::size_t{0}; i < GRANULARITY; ++i) {
      target[first + i] = sums[i];
    }
  }
}
} // namespace

void mix(std::span<float const *const> inputs, std::span<float const> gains,
         float *output, std::uint32_t count) {
  assert(inputs.size() == gains.size());
  auto position = std::size_t{0};
  for (; position + INPUTS_PER_PASS <= inputs.size();
       position += INPUTS_PER_PASS) {
    mixPass<INPUTS_PER_PASS>(&inputs[position], &gains[position], output,
                             count);
  }
  for (; position < inputs.size(); ++position) {
    mixPass<1>(&inputs[position], &gains[position], output, count);
  }
}

void mix(float const *__restrict input, GainSlope gain,
         float *__restrict output, std::uint32_t count) {
  auto const length = static_cast<std::int32_t>(groups(count) * GRANULARITY);
  for (auto i = std::int32_t{0}; i < length; ++i) {
    output[i] += input[i] * (gain.start + gain.step * static_cast<float>(i));
  }
}

void scale(float *samples, float gain, std::uint32_t count) {
  auto const length = groups(count) * GRANULARITY;
  for (auto i = std::uint32_t{0}; i < length; ++i) {
    samples[i] *= gain;
  }
}

void scale(float *samples, GainSlope gain, std::uint32_t count) {
  auto const length = static_cast<std::int32_t>(groups(count) * GRANULARITY);
  for (auto i = std::int32_t{0}; i < length; ++i) {
    samples[i] *= gain.start + gain.step * static_cast<float>(i);
  }
}
} // namespace ix::av
