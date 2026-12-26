#include <ix/av/picture_scaler.hpp>

#include <algorithm>
#include <cassert>
#include <cmath>

#include <ix/av/v210.hpp>

namespace ix::av {
namespace {
std::uint32_t aligned(std::uint32_t count) {
  constexpr auto GRANULARITY = ScalerKernels::ROW_GRANULARITY;
  return (count + GRANULARITY - 1) / GRANULARITY * GRANULARITY;
}

std::uint32_t groupCount(std::uint32_t width) {
  return (width + V210Group::PIXELS - 1) / V210Group::PIXELS;
}

FilterSource filterSource(double start, double length, std::uint32_t inputSize,
                          std::uint32_t outputSize) {
  auto const step = length / outputSize;
  auto const end = static_cast<std::int64_t>(std::ceil(start + length)) - 1;
  auto const last = std::clamp<std::int64_t>(end, 0, inputSize - 1);
  auto const first = std::clamp<std::int64_t>(
      static_cast<std::int64_t>(std::floor(start)), 0, last);
  return {start + step / 2 - 0.5, step, static_cast<std::uint32_t>(first),
          static_cast<std::uint32_t>(last)};
}

// Cb and Cr have the positions of the even pixels.
FilterSource chromaSource(FilterSource const &luma) {
  return {luma.start / 2, luma.step, luma.first / 2, luma.last / 2};
}
} // namespace

LineBuffer::LineBuffer(ScalerKernels const &kernels, std::uint32_t maxWidth,
                       std::uint32_t lineCount)
    : _kernels{kernels}
    , _lineCount{lineCount}
    , _cbOffset{aligned(groupCount(maxWidth) * V210Group::PIXELS
                        + ScalerKernels::PADDING)}
    , _crOffset{_cbOffset
                + aligned(groupCount(maxWidth) * V210Group::PIXELS / 2
                          + ScalerKernels::PADDING)}
    , _lineLength{_crOffset + (_crOffset - _cbOffset)}
    , _samples(_lineLength * lineCount) {}

void LineBuffer::add(std::uint32_t const *words, std::uint32_t width,
                     std::uint32_t index) {
  auto *const line = _samples.data() + index % _lineCount * _lineLength;
  assert(groupCount(width) * V210Group::PIXELS <= _cbOffset);
  _kernels.unpack(words, groupCount(width), line, line + _cbOffset,
                  line + _crOffset);
}

PictureScaler::PictureScaler(ScalerKernels const &kernels, PictureSize maxInput,
                             PictureSize output, SampleLimits limits)
    : _kernels{kernels}
    , _size{output}
    , _limits{limits}
    , _luma{FilterBank{maxInput.width, output.width}}
    , _chroma{FilterBank{(maxInput.width + 1) / 2, output.width / 2}}
    , _vertical{maxInput.height, output.height}
    , _rows(_vertical.maxTaps() + 1)
    , _filtered(aligned(maxInput.width) + ScalerKernels::PADDING)
    , _y(output.width + ScalerKernels::PADDING)
    , _cb(output.width / 2 + ScalerKernels::PADDING)
    , _cr(_cb.size()) {
  assert(output.width % 2 == 0);
}

void PictureScaler::Horizontal::update(FilterSource const &source) {
  constexpr auto GRANULARITY = ScalerKernels::ROW_GRANULARITY;
  filter.update(source);
  first = source.first / GRANULARITY * GRANULARITY;
  count = aligned(source.last + 1) - first;
}

void PictureScaler::setSource(PictureSize input, PictureRegion const &region) {
  if (input == _input && region == _region) {
    return;
  }
  _input = input;
  _region = region;
  auto const luma
      = filterSource(region.left, region.width, input.width, _size.width);
  auto const vertical
      = filterSource(region.top, region.height, input.height, _size.height);
  _luma.update(luma);
  _chroma.update(chromaSource(luma));
  _vertical.update(vertical);
  _firstLine = vertical.first;
  _lastLine = vertical.last;
}

void PictureScaler::begin(MutableFrame<Host> const &output) {
  assert(output.layout.width == _size.width
         && output.layout.height == _size.height);
  _output = output;
  _nextLine = 0;
}

void PictureScaler::advance(LineBuffer const &lines, std::uint32_t newest) {
  while (_nextLine < _size.height
         && _vertical.start(_nextLine) + _vertical.taps() <= newest + 1) {
    writeLine(lines, _nextLine);
    ++_nextLine;
  }
}

void PictureScaler::filter(LineBuffer const &lines, Plane plane,
                           Horizontal const &horizontal, std::uint32_t index,
                           std::int16_t *result) {
  auto const taps = _vertical.taps();
  auto const first = horizontal.first;
  for (auto tap = std::uint32_t{0}; tap < taps; ++tap) {
    _rows[tap] = (lines.*plane)(_vertical.start(index) + tap) + first;
  }
  // The kernels need an even number of rows. The weight of this one is 0.
  _rows[taps] = _rows[0];
  _kernels.filterRows({_rows.data(), taps + taps % 2}, _vertical.weights(index),
                      horizontal.count, _filtered.data() + first);
  _kernels.filterRow(_filtered.data(), horizontal.filter, _limits, result);
}

void PictureScaler::writeLine(LineBuffer const &lines, std::uint32_t index) {
  filter(lines, &LineBuffer::y, _luma, index, _y.data());
  filter(lines, &LineBuffer::cb, _chroma, index, _cb.data());
  filter(lines, &LineBuffer::cr, _chroma, index, _cr.data());

  auto const stride = _output.layout.strides[0];
  auto *const words = reinterpret_cast<std::uint32_t *>(
      static_cast<std::byte *>(_output.planes[0])
      + std::size_t{index} * stride);
  auto const groups = _size.width / V210Group::PIXELS;
  _kernels.pack(_y.data(), _cb.data(), _cr.data(), groups, words);

  auto *rest = words + std::size_t{groups} * V210Group::WORDS;
  auto const restPixels = _size.width % V210Group::PIXELS;
  if (restPixels > 0) {
    auto const first = groups * V210Group::PIXELS;
    auto last = V210Group{};
    std::ranges::copy_n(_y.data() + first, restPixels, last.y);
    std::ranges::copy_n(_cb.data() + first / 2, restPixels / 2, last.cb);
    std::ranges::copy_n(_cr.data() + first / 2, restPixels / 2, last.cr);
    packV210(last, rest);
    rest += V210Group::WORDS;
  }
  std::fill(rest, words + stride / sizeof(std::uint32_t), 0U);
}
} // namespace ix::av
