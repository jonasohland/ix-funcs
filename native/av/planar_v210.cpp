#include <ix/av/planar_v210.hpp>

#include <algorithm>
#include <cstddef>
#include <stdexcept>

#include <ix/av/v210.hpp>

namespace ix::av {
namespace {
void check(VideoLayout const &layout, std::uint32_t width, std::uint32_t height,
           std::uint32_t firstLine) {
  if (layout.pixel != IX_PIXEL_V210 && layout.pixel != IX_PIXEL_V210A) {
    throw std::invalid_argument{"the frame is not a v210 frame"};
  }
  if (layout.width != width || firstLine > layout.height
      || height > layout.height - firstLine) {
    throw std::invalid_argument{"the lines are not in the v210 frame"};
  }
}

template <typename Word, typename Data>
Word *lineOf(Data *plane, std::uint32_t stride, std::uint32_t line) {
  return static_cast<Word *>(plane)
         + std::size_t{line} * (stride / sizeof(Word));
}

void packAlphaLine(V210Kernels const &kernels, std::int16_t const *alpha,
                   std::uint32_t width, std::uint32_t *words) {
  auto const complete = width / V210Alpha::PIXELS;
  kernels.packAlpha(alpha, complete, words);
  if (auto const rest = width % V210Alpha::PIXELS; rest > 0) {
    words[complete] = packV210Alpha(
        alpha + std::size_t{complete} * V210Alpha::PIXELS, rest);
  }
}
} // namespace

void unpack(V210Kernels const &kernels, Frame<Host> const &input,
            std::uint32_t firstLine, MutablePlanarFrame<Host> const &output) {
  auto const &layout = input.layout;
  auto const width = output.width;
  check(layout, width, output.height, firstLine);
  auto const inputHasAlpha = layout.pixel == IX_PIXEL_V210A;
  if (inputHasAlpha && output.alpha == nullptr) {
    throw std::invalid_argument{"the planar frame has no alpha channel"};
  }

  auto const groups = (width + V210Group::PIXELS - 1) / V210Group::PIXELS;
  auto const alphaWords = (width + V210Alpha::PIXELS - 1) / V210Alpha::PIXELS;
  for (auto line = std::uint32_t{0}; line < output.height; ++line) {
    kernels.unpack(lineOf<std::uint32_t const>(
                       input.planes[0], layout.strides[0], firstLine + line),
                   groups, output.yLine(line), output.cbLine(line),
                   output.crLine(line));
    if (inputHasAlpha) {
      kernels.unpackAlpha(lineOf<std::uint32_t const>(input.planes[1],
                                                      layout.strides[1],
                                                      firstLine + line),
                          alphaWords, output.alphaLine(line));
    } else if (output.alpha != nullptr) {
      std::fill_n(output.alphaLine(line), width, V210Alpha::OPAQUE);
    }
  }
}

void pack(V210Kernels const &kernels, PlanarFrame<Host> const &input,
          MutableFrame<Host> const &output, std::uint32_t firstLine) {
  auto const &layout = output.layout;
  check(layout, input.width, input.height, firstLine);
  if ((layout.pixel == IX_PIXEL_V210A) != (input.alpha != nullptr)) {
    throw std::invalid_argument{"only one of the frames has an alpha channel"};
  }

  for (auto line = std::uint32_t{0}; line < input.height; ++line) {
    packLine(kernels, input.yLine(line), input.cbLine(line), input.crLine(line),
             input.width,
             lineOf<std::uint32_t>(output.planes[0], layout.strides[0],
                                   firstLine + line),
             layout.strides[0] / sizeof(std::uint32_t));
    if (input.alpha != nullptr) {
      packAlphaLine(kernels, input.alphaLine(line), input.width,
                    lineOf<std::uint32_t>(output.planes[1], layout.strides[1],
                                          firstLine + line));
    }
  }
}

void packLine(V210Kernels const &kernels, std::int16_t const *y,
              std::int16_t const *cb, std::int16_t const *cr,
              std::uint32_t width, std::uint32_t *words,
              std::uint32_t strideWords) {
  auto const groups = width / V210Group::PIXELS;
  kernels.pack(y, cb, cr, groups, words);

  auto *rest = words + std::size_t{groups} * V210Group::WORDS;
  auto const restPixels = width % V210Group::PIXELS;
  if (restPixels > 0) {
    auto const first = groups * V210Group::PIXELS;
    auto const restChroma = (restPixels + 1) / 2;
    auto last = V210Group{};
    std::ranges::copy_n(y + first, restPixels, last.y);
    std::ranges::copy_n(cb + first / 2, restChroma, last.cb);
    std::ranges::copy_n(cr + first / 2, restChroma, last.cr);
    packV210(last, rest);
    rest += V210Group::WORDS;
  }
  std::fill(rest, words + strideWords, 0U);
}
} // namespace ix::av
