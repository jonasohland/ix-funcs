#pragma once

#include <cassert>
#include <cstddef>
#include <cstdint>
#include <stdexcept>
#include <type_traits>

#include <ix/av/aligned.hpp>
#include <ix/av/host_device.hpp>
#include <ix/media.hpp>

namespace ix::av {
// The memory of a planar 4:2:2 picture with 10 bits, which only exists inside
// of a processor. All strides and offsets are in samples.
//
// The planes are Y, Cb, Cr and the optional alpha channel. A sample is a value
// from 0 to 1023 in 16 bits. The chroma samples have the positions of the even
// pixels. For alpha, 0 is transparent and 1023 is opaque in each video range,
// and the color is premultiplied: Y is scaled toward black, and Cb and Cr
// toward 512.
struct PlanarLayout {
  // Each line has room for this number of samples after its last v210 group.
  // Their values are undefined.
  static constexpr std::uint32_t PADDING = 16;
  // Strides are a multiple of this, which is 128 bytes.
  static constexpr std::uint32_t LINE_GRANULARITY = 64;

  std::uint32_t width;
  std::uint32_t height;
  bool hasAlpha;

  IX_HOST_DEVICE constexpr std::uint32_t chromaWidth() const {
    return (width + 1) / 2;
  }

  // Of Y and alpha.
  IX_HOST_DEVICE constexpr std::uint32_t lumaStride() const {
    return stride(groups() * 6);
  }

  // Of Cb and Cr.
  IX_HOST_DEVICE constexpr std::uint32_t chromaStride() const {
    return stride(groups() * 3);
  }

  IX_HOST_DEVICE constexpr std::size_t cbOffset() const {
    return std::size_t{lumaStride()} * height;
  }

  IX_HOST_DEVICE constexpr std::size_t crOffset() const {
    return cbOffset() + std::size_t{chromaStride()} * height;
  }

  IX_HOST_DEVICE constexpr std::size_t alphaOffset() const {
    return crOffset() + std::size_t{chromaStride()} * height;
  }

  // Of all planes.
  IX_HOST_DEVICE constexpr std::size_t sampleCount() const {
    return alphaOffset() + (hasAlpha ? cbOffset() : 0);
  }

  bool operator==(PlanarLayout const &) const = default;

private:
  // A v210 group has six pixels.
  IX_HOST_DEVICE constexpr std::uint32_t groups() const {
    return (width + 5) / 6;
  }

  IX_HOST_DEVICE static constexpr std::uint32_t stride(std::uint32_t samples) {
    return (samples + PADDING + LINE_GRANULARITY - 1) / LINE_GRANULARITY
           * LINE_GRANULARITY;
  }
};

// A picture, or some lines of it.
template <typename Location, typename Sample> struct BasicPlanarFrame {
  std::uint32_t width;
  std::uint32_t height;
  // In samples.
  std::uint32_t lumaStride;
  std::uint32_t chromaStride;
  Sample *y;
  Sample *cb;
  Sample *cr;
  // Null if there is no alpha channel.
  Sample *alpha;

  // `samples` has the size of the layout.
  static BasicPlanarFrame at(PlanarLayout const &layout, Sample *samples) {
    return {layout.width,
            layout.height,
            layout.lumaStride(),
            layout.chromaStride(),
            samples,
            samples + layout.cbOffset(),
            samples + layout.crOffset(),
            layout.hasAlpha ? samples + layout.alphaOffset() : nullptr};
  }

  IX_HOST_DEVICE Sample *yLine(std::uint32_t line) const {
    return y + std::size_t{line} * lumaStride;
  }

  IX_HOST_DEVICE Sample *cbLine(std::uint32_t line) const {
    return cb + std::size_t{line} * chromaStride;
  }

  IX_HOST_DEVICE Sample *crLine(std::uint32_t line) const {
    return cr + std::size_t{line} * chromaStride;
  }

  IX_HOST_DEVICE Sample *alphaLine(std::uint32_t line) const {
    return alpha + std::size_t{line} * lumaStride;
  }

  BasicPlanarFrame lines(std::uint32_t first, std::uint32_t count) const {
    assert(first + count <= height);
    return {width,         count,
            lumaStride,    chromaStride,
            yLine(first),  cbLine(first),
            crLine(first), alpha == nullptr ? nullptr : alphaLine(first)};
  }

  // A rectangle of the picture. x is even. Throws an exception if it is not
  // inside of the picture.
  BasicPlanarFrame part(std::uint32_t x, std::uint32_t line,
                        std::uint32_t partWidth,
                        std::uint32_t partHeight) const {
    if (x % 2 != 0 || x > width || partWidth > width - x || line > height
        || partHeight > height - line) {
      throw std::invalid_argument{"the rectangle is not valid"};
    }
    return {partWidth,
            partHeight,
            lumaStride,
            chromaStride,
            yLine(line) + x,
            cbLine(line) + x / 2,
            crLine(line) + x / 2,
            alpha == nullptr ? nullptr : alphaLine(line) + x};
  }

  // From a mutable frame to one that is not.
  template <typename Other>
    requires(std::is_same_v<Other, Sample const> && !std::is_const_v<Sample>)
  operator BasicPlanarFrame<Location, Other>() const {
    return {width, height, lumaStride, chromaStride, y, cb, cr, alpha};
  }
};

template <typename Location>
using PlanarFrame = BasicPlanarFrame<Location, std::int16_t const>;
template <typename Location>
using MutablePlanarFrame = BasicPlanarFrame<Location, std::int16_t>;

// A picture on the host. The memory is allocated in the constructor.
class PlanarBuffer {
public:
  explicit PlanarBuffer(PlanarLayout const &layout)
      : _layout{layout}, _samples(layout.sampleCount()) {}

  PlanarLayout const &layout() const { return _layout; }

  MutablePlanarFrame<Host> frame() {
    return MutablePlanarFrame<Host>::at(_layout, _samples.data());
  }

  PlanarFrame<Host> frame() const {
    return PlanarFrame<Host>::at(_layout, _samples.data());
  }

private:
  PlanarLayout _layout;
  AlignedVector<std::int16_t> _samples;
};
} // namespace ix::av
