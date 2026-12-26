#pragma once

#include <cstddef>
#include <cstdint>
#include <vector>

#include <ix/av/aligned.hpp>

#include <ix/av/filter_bank.hpp>
#include <ix/av/scaler_kernels.hpp>
#include <ix/media.hpp>

namespace ix::av {
struct PictureSize {
  std::uint32_t width;
  std::uint32_t height;

  bool operator==(PictureSize const &) const = default;
};

// A rectangle in a picture, in pixels. It can begin and end inside of a pixel.
struct PictureRegion {
  double left;
  double top;
  double width;
  double height;

  bool operator==(PictureRegion const &) const = default;
};

// The last lines of a v210 picture, with separate samples.
class LineBuffer {
public:
  LineBuffer(ScalerKernels const &kernels, std::uint32_t maxWidth,
             std::uint32_t lineCount);

  // Replaces the oldest line. The lines are added in their order.
  void add(std::uint32_t const *words, std::uint32_t width,
           std::uint32_t index);

  std::int16_t const *y(std::uint32_t index) const {
    return _samples.data() + index % _lineCount * _lineLength;
  }

  std::int16_t const *cb(std::uint32_t index) const {
    return y(index) + _cbOffset;
  }

  std::int16_t const *cr(std::uint32_t index) const {
    return y(index) + _crOffset;
  }

private:
  ScalerKernels const &_kernels;
  std::uint32_t _lineCount;
  std::size_t _cbOffset;
  std::size_t _crOffset;
  std::size_t _lineLength;
  AlignedVector<std::int16_t> _samples;
};

// Scales a region of a v210 picture to a fixed size on the CPU. Several scalers
// can use the same lines of an input. Only the constructor allocates memory.
class PictureScaler {
public:
  // The width of the output is even.
  PictureScaler(ScalerKernels const &kernels, PictureSize maxInput,
                PictureSize output, SampleLimits limits);

  // The number of lines that the buffer must have.
  std::uint32_t lineCount() const { return _vertical.maxTaps(); }

  // The first and last line that the region needs.
  std::uint32_t firstLine() const { return _firstLine; }
  std::uint32_t lastLine() const { return _lastLine; }

  // Calculates the filters if the values are new. The region is inside of the
  // input.
  void setSource(PictureSize input, PictureRegion const &region);

  // Starts a new picture.
  void begin(MutableFrame<Host> const &output);

  // Writes the lines of the output that need no input after this line, which is
  // the newest one in the buffer. It is called for each line from firstLine to
  // lastLine, and the output is complete after the last one.
  void advance(LineBuffer const &lines, std::uint32_t newest);

private:
  using Plane = std::int16_t const *(LineBuffer::*)(std::uint32_t) const;

  // The filter for the samples of one line, and the samples that it uses.
  struct Horizontal {
    FilterBank filter;
    std::uint32_t first = 0;
    std::uint32_t count = 0;

    void update(FilterSource const &source);
  };

  void writeLine(LineBuffer const &lines, std::uint32_t index);
  void filter(LineBuffer const &lines, Plane plane,
              Horizontal const &horizontal, std::uint32_t index,
              std::int16_t *result);

  ScalerKernels const &_kernels;
  PictureSize _size;
  SampleLimits _limits;

  PictureSize _input = {};
  PictureRegion _region = {};
  std::uint32_t _firstLine = 0;
  std::uint32_t _lastLine = 0;
  Horizontal _luma;
  Horizontal _chroma;
  FilterBank _vertical;

  std::vector<std::int16_t const *> _rows;
  // A line after the vertical filter.
  AlignedVector<std::int16_t> _filtered;
  AlignedVector<std::int16_t> _y;
  AlignedVector<std::int16_t> _cb;
  AlignedVector<std::int16_t> _cr;

  MutableFrame<Host> _output = {};
  std::uint32_t _nextLine = 0;
};
} // namespace ix::av
