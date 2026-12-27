#pragma once

#include <cstddef>
#include <cstdint>
#include <span>
#include <vector>

#include <ix/av/aligned.hpp>

namespace ix::av {
// The samples of the input that a scaled row or column is calculated from.
struct FilterSource {
  // The number of output samples.
  std::uint32_t outputSize;
  // The position of the first output sample in the input. 0 is the center of
  // the first input sample.
  double start;
  // The distance between two output samples.
  double step;
  // The first and last input sample that can be used. Positions outside have
  // the value of the closest one.
  std::uint32_t first;
  std::uint32_t last;
};

// The weights of a Lanczos filter with three lobes for one dimension. The
// constructor allocates the memory for all inputs and outputs up to the maximum
// sizes.
class FilterBank {
public:
  // The sum of the weights of an output sample is 1 << WEIGHT_BITS.
  static constexpr std::int32_t WEIGHT_BITS = 14;
  // The weights of each output sample are filled up with zeros to a multiple of
  // this.
  static constexpr std::uint32_t TAP_GRANULARITY = 16;
  // The number of output samples is filled up to a multiple of this, with
  // samples whose weights are 0.
  static constexpr std::uint32_t OUTPUT_GRANULARITY = 8;

  // The largest number of taps for an input that is not larger than this one.
  static std::uint32_t maxTaps(std::uint32_t inputSize,
                               std::uint32_t outputSize);

  FilterBank(std::uint32_t maxInputSize, std::uint32_t maxOutputSize);

  // The input and the output have at most the maximum sizes.
  void update(FilterSource const &source);

  std::uint32_t outputSize() const { return _outputSize; }

  std::uint32_t paddedOutputSize() const { return _paddedOutputSize; }

  // The number of input samples for each output sample.
  std::uint32_t taps() const { return _taps; }

  std::uint32_t paddedTaps() const { return _paddedTaps; }

  // The first input sample. It does not decrease with the index.
  std::uint32_t start(std::uint32_t index) const { return _starts[index]; }

  // One for each output sample, including the padding.
  std::span<std::uint32_t const> starts() const {
    return std::span{_starts}.first(_paddedOutputSize);
  }

  // The largest size of starts().
  std::size_t maxStarts() const { return _starts.size(); }

  // The largest size of weights().
  std::size_t maxWeights() const { return _weights.size(); }

  // Of all output samples, including the padding.
  std::span<std::int16_t const> weights() const {
    return std::span{_weights}.first(std::size_t{_paddedOutputSize}
                                     * _paddedTaps);
  }

  std::int16_t const *weights(std::uint32_t index) const {
    return _weights.data() + std::size_t{index} * _paddedTaps;
  }

private:
  std::uint32_t _maxInputSize;
  std::uint32_t _outputSize = 0;
  std::uint32_t _paddedOutputSize = 0;
  std::uint32_t _taps = 0;
  std::uint32_t _paddedTaps = 0;
  std::vector<std::uint32_t> _starts;
  AlignedVector<std::int16_t> _weights;
  // The weights of one output sample.
  std::vector<double> _exact;
};
} // namespace ix::av
