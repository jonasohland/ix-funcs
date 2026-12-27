#include "planar.hpp"

#include <algorithm>
#include <cstdint>
#include <stdexcept>
#include <string>
#include <vector>

#include <ix/av/planar_v210.hpp>

#include "../planar_cases.hpp"

namespace {
using namespace ix::av;
using namespace ix::test;

constexpr auto UNUSED = std::int16_t{-1};

void check(bool condition, std::string const &what) {
  if (!condition) {
    throw std::runtime_error{what};
  }
}

// A sample of a line in the order Cb Y Cr Y, with the word and bit positions of
// the v210 definition.
std::int16_t storedSample(V210Picture const &picture, std::uint32_t line,
                          std::uint32_t position) {
  auto const word
      = std::size_t{line} * picture.layout.strides[0] / 4 + position / 3;
  return static_cast<std::int16_t>((picture.words[word] >> (position % 3 * 10))
                                   & 0x3ffU);
}

std::int16_t storedAlpha(V210Picture const &picture, std::uint32_t line,
                         std::uint32_t x) {
  auto const word = picture.alphaOffset()
                    + std::size_t{line} * picture.layout.strides[1] / 4 + x / 3;
  return static_cast<std::int16_t>((picture.words[word] >> (x % 3 * 10))
                                   & 0x3ffU);
}

void checkSamples(PlanarCase const &test, V210Picture const &input,
                  PlanarFrame<ix::Host> const &planar,
                  std::string const &name) {
  for (auto line = 0U; line < test.height; ++line) {
    for (auto x = 0U; x < test.width; ++x) {
      auto const pair = x / 2 * 4;
      auto const alpha
          = test.v210Alpha ? storedAlpha(input, line, x) : std::int16_t{1023};
      check(planar.yLine(line)[x] == storedSample(input, line, x * 2 + 1)
                && planar.cbLine(line)[x / 2] == storedSample(input, line, pair)
                && planar.crLine(line)[x / 2]
                       == storedSample(input, line, pair + 2)
                && (!test.planarAlpha || planar.alphaLine(line)[x] == alpha),
            name + "wrong sample after unpack");
    }
  }
}

void testCase(V210Kernels const &kernels, PlanarCase const &test) {
  auto const name = std::string{kernels.name} + ", " + test.name() + ": ";
  auto const input = noisePicture(test);
  auto const layout = PlanarLayout{test.width, test.height, test.planarAlpha};
  auto const size = layout.sampleCount();
  auto samples = std::vector<std::int16_t>(size + 16, UNUSED);
  auto const planar = MutablePlanarFrame<ix::Host>::at(layout, samples.data());
  unpack(kernels, input.frame(), 0, planar);
  checkSamples(test, input, planar, name);
  check(std::all_of(samples.begin() + static_cast<std::ptrdiff_t>(size),
                    samples.end(), [](auto value) { return value == UNUSED; }),
        name + "write after the end of the planar frame");

  auto output = V210Picture{outputLayout(test)};
  auto const words = output.words.size();
  output.words.resize(words + 8, 0xffffffffU);
  pack(kernels, planar, output.mutableFrame(), 0);
  check(std::all_of(output.words.begin() + static_cast<std::ptrdiff_t>(words),
                    output.words.end(),
                    [](auto word) { return word == 0xffffffffU; }),
        name + "write after the end of the v210 frame");
  output.words.resize(words);
  check(output.words
            == packOnCpu(test, unpackOnCpu(input, test.planarAlpha)).words,
        name + "different from portable");

  // The samples of the picture are the same, and the ones after it are 0.
  auto again = PlanarBuffer{layout};
  unpack(kernels, output.frame(), 0, again.frame());
  check(samePictures(again.frame(), planar), name + "changed by pack");
  for (auto line = 0U; line < test.height; ++line) {
    for (auto x = (test.width + 1) / 2 * 2; x < (test.width + 47) / 48 * 48;
         ++x) {
      check(storedSample(output, line, x * 2) == 0
                && storedSample(output, line, x * 2 + 1) == 0,
            name + "a sample after the width is not 0");
    }
  }
}

// Converts a few lines at a time with a small buffer.
void testParts(V210Kernels const &kernels) {
  auto const test = PlanarCase{100, 32, true, true};
  auto const input = noisePicture(test);
  auto output = V210Picture{outputLayout(test)};
  auto buffer = PlanarBuffer{{test.width, 5, true}};
  for (auto line = 0U; line < test.height; line += 5) {
    auto const part = buffer.frame().lines(0, std::min(5U, test.height - line));
    unpack(kernels, input.frame(), line, part);
    pack(kernels, part, output.mutableFrame(), line);
  }
  check(output.words == packOnCpu(test, unpackOnCpu(input, true)).words,
        "the conversion in parts has another result");
}

template <typename Function> bool fails(Function function) {
  try {
    function();
    return false;
  } catch (std::invalid_argument const &) {
    return true;
  }
}

void testErrors() {
  auto const &kernels = v210Kernels().back();
  auto withAlpha = noisePicture({48, 4, true, true});
  auto withoutAlpha = noisePicture({48, 4, false, false});
  auto planar = PlanarBuffer{{48, 4, false}};
  auto planarAlpha = PlanarBuffer{{48, 4, true}};
  auto narrow = PlanarBuffer{{42, 4, false}};
  check(fails([&] { unpack(kernels, withAlpha.frame(), 0, planar.frame()); }),
        "unpack drops the alpha channel");
  check(fails([&] {
          pack(kernels, planar.frame(), withAlpha.mutableFrame(), 0);
        }) && fails([&] {
          pack(kernels, planarAlpha.frame(), withoutAlpha.mutableFrame(), 0);
        }),
        "pack accepts frames with different channels");
  check(
      fails([&] { unpack(kernels, withoutAlpha.frame(), 0, narrow.frame()); }),
      "unpack accepts another width");
  check(
      fails([&] { unpack(kernels, withoutAlpha.frame(), 1, planar.frame()); }),
      "unpack accepts lines after the end");
  auto const part = [&](std::uint32_t x, std::uint32_t line,
                        std::uint32_t width, std::uint32_t height) {
    return fails([&] { planar.frame().part(x, line, width, height); });
  };
  check(!part(0, 0, 48, 4) && !part(46, 3, 2, 1) && part(1, 0, 2, 1)
            && part(46, 0, 4, 1) && part(50, 0, 0, 1) && part(0, 3, 2, 2)
            && part(2, 0, UINT32_MAX, 1),
        "part accepts a wrong rectangle");
}
} // namespace

void testPlanar() {
  for (auto const &kernels : v210Kernels()) {
    for (auto const &test : planarCases()) {
      testCase(kernels, test);
    }
    testParts(kernels);
  }
  testErrors();
}
