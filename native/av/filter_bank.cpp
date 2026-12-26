#include <ix/av/filter_bank.hpp>

#include <algorithm>
#include <cassert>
#include <cmath>
#include <numbers>

namespace ix::av {
namespace {
constexpr auto LOBES = 3.0;

double lanczos(double x) {
  if (x == 0) {
    return 1;
  }
  if (std::abs(x) >= LOBES) {
    return 0;
  }
  auto const angle = std::numbers::pi * x;
  return LOBES * std::sin(angle) * std::sin(angle / LOBES) / (angle * angle);
}

// The filter is wider if the output is smaller than the input.
double filterScale(double step) { return std::max(1.0, step); }

std::uint32_t tapsFor(double step) {
  return static_cast<std::uint32_t>(std::ceil(2 * LOBES * filterScale(step)));
}

std::uint32_t padded(std::uint32_t count, std::uint32_t granularity) {
  return (count + granularity - 1) / granularity * granularity;
}
} // namespace

FilterBank::FilterBank(std::uint32_t maxInputSize, std::uint32_t outputSize)
    : _outputSize{outputSize}
    , _maxTaps{std::min(tapsFor(static_cast<double>(maxInputSize) / outputSize),
                        maxInputSize)}
    , _starts(padded(outputSize, OUTPUT_GRANULARITY))
    , _weights(_starts.size() * padded(_maxTaps, TAP_GRANULARITY))
    , _exact(_maxTaps) {}

void FilterBank::update(FilterSource const &source) {
  auto const first = static_cast<std::int64_t>(source.first);
  auto const last = static_cast<std::int64_t>(source.last);
  assert(first <= last);
  auto const scale = filterScale(source.step);
  auto const filterTaps = tapsFor(source.step);
  _taps = static_cast<std::uint32_t>(
      std::min<std::int64_t>({filterTaps, last - first + 1, _maxTaps}));
  _paddedTaps = padded(_taps, TAP_GRANULARITY);
  std::ranges::fill(_weights, std::int16_t{0});

  for (auto index = std::uint32_t{0}; index < outputSize(); ++index) {
    auto const center = source.start + source.step * index;
    auto const begin
        = static_cast<std::int64_t>(std::floor(center - LOBES * scale)) + 1;
    auto const start = std::clamp(begin, first, last + 1 - _taps);
    _starts[index] = static_cast<std::uint32_t>(start);

    // The weight of a position outside of the source is added to the closest
    // sample, so the loops for the pixels need no special case for the edges.
    auto sum = 0.0;
    std::fill_n(_exact.begin(), _taps, 0.0);
    for (auto position = begin; position < begin + filterTaps; ++position) {
      auto const weight
          = lanczos((static_cast<double>(position) - center) / scale);
      auto const tap = std::clamp(position, first, last) - start;
      _exact[static_cast<std::size_t>(
          std::clamp<std::int64_t>(tap, 0, _taps - 1))]
          += weight;
      sum += weight;
    }

    // Rounding the sum up to each tap keeps the total exact.
    auto *const weights = _weights.data() + std::size_t{index} * _paddedTaps;
    auto exact = 0.0;
    auto rounded = std::int32_t{0};
    for (auto tap = std::uint32_t{0}; tap < _taps; ++tap) {
      exact += _exact[tap];
      auto const next = static_cast<std::int32_t>(
          std::lround(exact / sum * (1 << WEIGHT_BITS)));
      weights[tap] = static_cast<std::int16_t>(next - rounded);
      rounded = next;
    }
  }
}
} // namespace ix::av
