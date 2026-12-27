#pragma once

#include <algorithm>
#include <cstdint>
#include <random>
#include <span>
#include <string>
#include <vector>

#include <ix/av/planar_v210.hpp>
#include <ix/media.hpp>

// Pictures for the tests of the conversions between v210 and planar pictures.
namespace ix::test {
struct PlanarCase {
  std::uint32_t width;
  std::uint32_t height;
  bool v210Alpha;
  bool planarAlpha;

  std::string name() const {
    return std::to_string(width) + "x" + std::to_string(height)
           + (v210Alpha ? " v210a" : " v210")
           + (planarAlpha ? " with alpha" : "");
  }
};

// All sizes of the last group, of the last word of the alpha channel, and of
// the last vector.
inline std::vector<PlanarCase> planarCases() {
  auto cases = std::vector<PlanarCase>{};
  auto const add = [&cases](std::uint32_t width, std::uint32_t height) {
    cases.push_back({width, height, false, false});
    cases.push_back({width, height, false, true});
    cases.push_back({width, height, true, true});
  };
  for (auto width = 1U; width <= 50; ++width) {
    add(width, 5);
  }
  add(1280, 20);
  add(1920, 1080);
  return cases;
}

inline VideoLayout planarCaseLayout(std::uint32_t width, std::uint32_t height,
                                    bool alpha) {
  return {alpha ? IX_PIXEL_V210A : IX_PIXEL_V210,
          width,
          height,
          {(width + 47) / 48 * 128, alpha ? (width + 2) / 3 * 4 : 0}};
}

// The planes of a v210 or v210a frame, which follow each other. The memory has
// exactly the size of the frame.
struct V210Picture {
  VideoLayout layout;
  std::vector<std::uint32_t> words;

  explicit V210Picture(VideoLayout const &layout)
      : layout{layout}
      , words(alphaOffset()
                  + std::size_t{layout.strides[1]} / 4 * layout.height,
              0xffffffffU) {}

  std::size_t alphaOffset() const {
    return std::size_t{layout.strides[0]} / 4 * layout.height;
  }

  Frame<Host> frame() const {
    return {layout, {words.data(), words.data() + alphaOffset()}};
  }

  MutableFrame<Host> mutableFrame() {
    return {layout, {words.data(), words.data() + alphaOffset()}};
  }
};

inline V210Picture noisePicture(PlanarCase const &test) {
  auto picture
      = V210Picture{planarCaseLayout(test.width, test.height, test.v210Alpha)};
  auto random = std::mt19937{test.width};
  std::ranges::generate(picture.words, [&] { return random() & 0x3fffffffU; });
  return picture;
}

// The packed picture has an alpha channel if the planar one has it.
inline VideoLayout outputLayout(PlanarCase const &test) {
  return planarCaseLayout(test.width, test.height, test.planarAlpha);
}

inline av::PlanarBuffer unpackOnCpu(V210Picture const &input, bool alpha) {
  auto buffer
      = av::PlanarBuffer{{input.layout.width, input.layout.height, alpha}};
  av::unpack(av::v210Kernels().back(), input.frame(), 0, buffer.frame());
  return buffer;
}

inline V210Picture packOnCpu(PlanarCase const &test,
                             av::PlanarBuffer const &planar) {
  auto output = V210Picture{outputLayout(test)};
  av::pack(av::v210Kernels().back(), planar.frame(), output.mutableFrame(), 0);
  return output;
}

// Ignores the padding.
inline bool samePictures(av::PlanarFrame<Host> const &a,
                         av::PlanarFrame<Host> const &b) {
  auto const same = [](std::int16_t const *left, std::int16_t const *right,
                       std::uint32_t count) {
    return std::ranges::equal(std::span{left, count}, std::span{right, count});
  };
  if (a.width != b.width || a.height != b.height
      || (a.alpha == nullptr) != (b.alpha == nullptr)) {
    return false;
  }
  auto const chromaWidth = (a.width + 1) / 2;
  for (auto line = 0U; line < a.height; ++line) {
    if (!same(a.yLine(line), b.yLine(line), a.width)
        || !same(a.cbLine(line), b.cbLine(line), chromaWidth)
        || !same(a.crLine(line), b.crLine(line), chromaWidth)
        || (a.alpha != nullptr
            && !same(a.alphaLine(line), b.alphaLine(line), a.width))) {
      return false;
    }
  }
  return true;
}
} // namespace ix::test
