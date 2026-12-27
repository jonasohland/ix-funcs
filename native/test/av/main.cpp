// Runs the calculations of the GPU steps on the CPU.

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <exception>
#include <limits>
#include <random>
#include <stdexcept>
#include <string>
#include <vector>

#include <ix/av/gpu_planar.hpp>
#include <ix/av/gpu_scaler.hpp>
#include <ix/av/lut.hpp>

#include "../planar_cases.hpp"
#include "../scaler_cases.hpp"
#include "../transition_cases.hpp"

namespace {
using namespace ix::av;

void check(bool condition, std::string const &what) {
  if (!condition) {
    throw std::runtime_error{what};
  }
}

bool close(float a, float b) { return std::abs(a - b) < 1e-5F; }

bool close(Rgb const &a, Rgb const &b) {
  return close(a.r, b.r) && close(a.g, b.g) && close(a.b, b.b);
}

ColorCoding coding(std::uint32_t colorspace, std::uint32_t range) {
  auto format = ix_video_format{};
  format.colorspace = colorspace;
  format.range = range;
  return colorCoding(format);
}

// The entries have the values of the function at their position.
template <typename Function>
std::vector<float4> makeLut(std::uint32_t size, Function function) {
  auto entries = std::vector<float4>{};
  auto const value = [size](std::uint32_t index) {
    return static_cast<float>(index) / static_cast<float>(size - 1);
  };
  for (auto b = 0U; b < size; ++b) {
    for (auto g = 0U; g < size; ++g) {
      for (auto r = 0U; r < size; ++r) {
        auto const color = function(Rgb{value(r), value(g), value(b)});
        entries.push_back({color.r, color.g, color.b, 0});
      }
    }
  }
  return entries;
}

struct Picture {
  std::uint32_t width;
  std::uint32_t height;
  std::uint32_t groups;
  std::vector<std::uint32_t> words;

  Picture(std::uint32_t width, std::uint32_t height)
      : width{width}
      , height{height}
      , groups{(width + 47) / 48 * 8}
      , words(std::size_t{groups} * V210Group::WORDS * height) {}
};

// All colors are between 0 and 1. The words after the width have all bits set.
Picture randomPicture(std::uint32_t width, std::uint32_t height) {
  auto random = std::mt19937{1};
  auto y = std::uniform_int_distribution<std::uint32_t>{400, 600};
  auto chroma = std::uniform_int_distribution<std::uint32_t>{460, 560};
  auto picture = Picture{width, height};
  for (auto i = std::size_t{0}; i < picture.words.size() / V210Group::WORDS;
       ++i) {
    auto group = V210Group{};
    for (auto pixel = 0U; pixel < V210Group::PIXELS; ++pixel) {
      auto const valid = i % picture.groups * V210Group::PIXELS + pixel < width;
      group.y[pixel] = valid ? y(random) : 1023;
      if (pixel % 2 == 0) {
        group.cb[pixel / 2] = valid ? chroma(random) : 1023;
        group.cr[pixel / 2] = valid ? chroma(random) : 1023;
      }
    }
    packV210(group, &picture.words[i * V210Group::WORDS]);
  }
  return picture;
}

Picture apply(Picture const &input, ColorCoding const &inputCoding,
              ColorCoding const &outputCoding,
              std::vector<float4> const &entries, std::uint32_t size) {
  auto output = Picture{input.width, input.height};
  std::ranges::fill(output.words, 0xffffffffU);
  auto const step = LutStep{
      input.words.data(),     output.words.data(), inputCoding, outputCoding,
      {entries.data(), size}, input.width,         input.groups};
  for (auto line = 0U; line < input.height; ++line) {
    for (auto group = 0U; group < input.groups; ++group) {
      applyLutToGroup(step, line, group);
    }
  }
  return output;
}

struct Pixel {
  std::uint32_t y;
  std::uint32_t cb;
  std::uint32_t cr;
};

// Reads the samples with the word and bit positions of the v210 definition.
Pixel pixelAt(Picture const &picture, std::uint32_t line, std::uint32_t x) {
  // Cb0 Y0 Cr0 Y1 | Cb1 Y2 Cr1 Y3 | Cb2 Y4 Cr2 Y5
  auto const sample = [&](std::uint32_t position) {
    auto const index = x / 6 * 12 + position;
    return (picture.words[std::size_t{line} * picture.groups * 4 + index / 3]
            >> (index % 3 * 10))
           & 0x3ffU;
  };
  auto const pair = x % 6 / 2 * 4;
  return {sample(pair + 1 + x % 2 * 2), sample(pair), sample(pair + 2)};
}

void testV210() {
  std::uint32_t const words[]
      = {1U | (2U << 10) | (3U << 20), 4U | (5U << 10) | (6U << 20),
         7U | (8U << 10) | (9U << 20), 10U | (11U << 10) | (12U << 20)};
  auto const group = unpackV210(words);
  std::uint32_t const y[] = {2, 4, 6, 8, 10, 12};
  std::uint32_t const cb[] = {1, 5, 9};
  std::uint32_t const cr[] = {3, 7, 11};
  check(std::ranges::equal(group.y, y) && std::ranges::equal(group.cb, cb)
            && std::ranges::equal(group.cr, cr),
        "unpack");
  std::uint32_t packed[4];
  packV210(group, packed);
  check(std::ranges::equal(packed, words), "pack");
}

void testColor() {
  auto const codes
      = [](ColorCoding const &coding, Rgb const &color, Pixel const &expected) {
          auto const result = toYcbcr(coding, color);
          return toSample(coding, result.y) == expected.y
                 && toSample(coding, result.cb) == expected.cb
                 && toSample(coding, result.cr) == expected.cr;
        };
  auto const bt709 = coding(IX_COLORSPACE_BT709, IX_RANGE_NARROW);
  check(codes(bt709, {0, 0, 0}, {64, 512, 512}), "black");
  check(codes(bt709, {1, 1, 1}, {940, 512, 512}), "white");
  check(codes(bt709, {1, 0, 0}, {250, 409, 960}), "red in BT709");
  check(codes(bt709, {9, 9, 9}, {1019, 512, 512}), "narrow maximum");
  check(codes(bt709, {-9, -9, -9}, {4, 512, 512}), "narrow minimum");
  check(codes(coding(IX_COLORSPACE_BT2020, IX_RANGE_NARROW), {1, 0, 0},
              {294, 387, 960}),
        "red in BT2020");
  auto const full = coding(IX_COLORSPACE_BT709, IX_RANGE_FULL);
  check(codes(full, {1, 1, 1}, {1023, 512, 512})
            && codes(full, {0, 0, 0}, {0, 512, 512}),
        "full range");
  check(codes(coding(IX_COLORSPACE_BT709, IX_RANGE_FULLPROTECT), {1, 1, 1},
              {1019, 512, 512}),
        "protected range");
  check(toSample(bt709, std::numeric_limits<float>::quiet_NaN()) == 4, "NaN");

  for (auto const colorspace : {IX_COLORSPACE_BT601, IX_COLORSPACE_BT709,
                                IX_COLORSPACE_BT2020, IX_COLORSPACE_BT2100}) {
    for (auto const range :
         {IX_RANGE_NARROW, IX_RANGE_FULL, IX_RANGE_FULLPROTECT}) {
      auto const both = coding(colorspace, range);
      auto const color = Rgb{0.2F, 0.7F, 0.4F};
      check(close(toRgb(both, toYcbcr(both, color)), color),
            "conversion in both directions");
    }
  }
}

void testLookUp() {
  auto const identity = [](Rgb const &color) { return color; };
  for (auto const size : {2U, 17U, 65U}) {
    auto const entries = makeLut(size, identity);
    auto const lut = Lut{entries.data(), size};
    auto random = std::mt19937{1};
    auto value = std::uniform_real_distribution<float>{0, 1};
    for (auto i = 0; i < 1000; ++i) {
      auto const color = Rgb{value(random), value(random), value(random)};
      check(close(lookUp(lut, color), color), "identity");
    }
    check(close(lookUp(lut, {-1, 2, 1}), {0, 1, 1}), "limits");
    check(close(lookUp(lut, {std::numeric_limits<float>::quiet_NaN(), 0.5F, 0}),
                {0, 0.5F, 0}),
          "NaN");
  }

  // A linear function has no error between the entries.
  auto const linear = [](Rgb const &c) {
    return Rgb{0.5F * c.g + 0.1F, c.b - c.r, 0.2F * c.r + 0.3F * c.b};
  };
  auto const entries = makeLut(5, linear);
  auto const color = Rgb{0.33F, 0.81F, 0.57F};
  check(close(lookUp({entries.data(), 5}, color), linear(color)),
        "linear function");
}

void testIdentity() {
  auto const entries = makeLut(33, [](Rgb const &color) { return color; });
  for (auto const width : {1920U, 1280U, 50U, 7U}) {
    auto const input = randomPicture(width, 4);
    auto const narrow = coding(IX_COLORSPACE_BT709, IX_RANGE_NARROW);
    auto const output = apply(input, narrow, narrow, entries, 33);
    for (auto line = 0U; line < input.height; ++line) {
      for (auto x = 0U; x < input.groups * V210Group::PIXELS; ++x) {
        auto const [y, cb, cr] = pixelAt(output, line, x);
        auto const expected
            = x < width ? pixelAt(input, line, x) : Pixel{0, 0, 0};
        // The last chroma samples of an odd width belong to its last pixel.
        auto const sameChroma = (x == width && width % 2 == 1)
                                || (cb == expected.cb && cr == expected.cr);
        check(y == expected.y && sameChroma,
              "identity with the width " + std::to_string(width));
      }
    }
  }
}

// Compares with a calculation without a LUT.
void testReference() {
  auto const curve = [](Rgb const &c) {
    return Rgb{std::pow(c.r, 0.8F), std::pow(0.9F * c.g + 0.1F * c.r, 1.3F),
               std::pow(c.b, 1.1F)};
  };
  auto const input = randomPicture(1280, 8);
  auto const from = coding(IX_COLORSPACE_BT2100, IX_RANGE_NARROW);
  auto const to = coding(IX_COLORSPACE_BT709, IX_RANGE_NARROW);
  auto const output = apply(input, from, to, makeLut(33, curve), 33);
  auto const near = [](std::uint32_t sample, float expected) {
    return std::abs(static_cast<float>(sample) - expected) <= 1;
  };
  for (auto line = 0U; line < input.height; ++line) {
    for (auto x = 0U; x < input.width; ++x) {
      auto const pixel = pixelAt(input, line, x);
      auto const next = x % 2 == 1 && x + 1 < input.width
                            ? pixelAt(input, line, x + 1)
                            : pixel;
      auto const color = Ycbcr{static_cast<float>(pixel.y),
                               static_cast<float>(pixel.cb + next.cb) / 2,
                               static_cast<float>(pixel.cr + next.cr) / 2};
      auto const expected = toYcbcr(to, curve(toRgb(from, color)));
      auto const result = pixelAt(output, line, x);
      check(near(result.y, expected.y), "luma of the reference");
      check(
          x % 2 == 1
              || (near(result.cb, expected.cb) && near(result.cr, expected.cr)),
          "chroma of the reference");
    }
  }
}

FilterView view(FilterBank const &bank) {
  return {bank.starts().data(), bank.weights().data(), bank.taps(),
          bank.paddedTaps()};
}

std::uint32_t groupsPerLine(PictureSize size) {
  return ix::test::v210Layout(size).strides[0] / 16;
}

std::size_t filteredSize(PictureSize input, PictureSize output) {
  return std::size_t{groupsPerLine(input)} * ScaleStep::SAMPLES * output.height;
}

struct Filters {
  FilterBank luma;
  FilterBank chroma;
  FilterBank vertical;

  Filters(PictureSize maxInput, PictureSize maxOutput)
      : luma{maxInput.width, maxOutput.width}
      , chroma{(maxInput.width + 1) / 2, maxOutput.width / 2}
      , vertical{maxInput.height, maxOutput.height} {}

  // Runs the vertical filter.
  ScaleStep begin(ix::test::ScalerCase const &test,
                  std::vector<std::uint32_t> const &input,
                  std::vector<std::int16_t> &filtered, SampleLimits limits) {
    auto const sources = pictureSources(test.input, test.region, test.output);
    luma.update(sources.luma);
    chroma.update(sources.chroma);
    vertical.update(sources.vertical);
    auto const step = ScaleStep{
        input.data(), filtered.data(), view(vertical),           view(luma),
        view(chroma), limits,          groupsPerLine(test.input)};
    for (auto line = 0U; line < test.output.height; ++line) {
      for (auto group = 0U; group < step.inputGroups; ++group) {
        filterVertically(step, line, group);
      }
    }
    return step;
  }
};

// Compares with the scaler for the CPU.
void testScaler() {
  for (auto const &test : ix::test::scalerCases()) {
    auto const input = ix::test::noise(test.input);
    auto filters = Filters{test.input, test.output};
    auto filtered
        = std::vector<std::int16_t>(filteredSize(test.input, test.output));
    auto words = std::vector<std::uint32_t>(ix::test::wordCount(test.output),
                                            0xffffffffU);
    auto const step = filters.begin(test, input, filtered, ix::test::LIMITS);
    auto const output = V210Output{words.data(), groupsPerLine(test.output),
                                   test.output.width};
    for (auto line = 0U; line < test.output.height; ++line) {
      for (auto group = 0U; group < output.groups; ++group) {
        filterHorizontally(step, output, line, group);
      }
    }
    check(words == ix::test::scaleOnCpu(test, input),
          test.name() + " is different from the CPU");
  }
}

// Compares the complete canvas. The filters for changing sizes have the same
// results as new ones, and all share the buffer for the vertical filter.
void testTiles() {
  using namespace ix::test;
  auto filtered
      = std::vector<std::int16_t>(filteredSize(MAX_TILE_INPUT, CANVAS_SIZE));
  auto reused = Filters{MAX_TILE_INPUT, CANVAS_SIZE};
  for (auto const &test : tileCases()) {
    auto const input = noise(test.scaler.input);
    auto expected = noiseCanvas();
    drawTileOnCpu(test, input, expected);
    auto created = Filters{test.scaler.input, test.scaler.output};
    for (auto *const filters : {&created, &reused}) {
      auto canvas = noiseCanvas();
      auto const [width, height] = test.scaler.output;
      auto const output = MutablePlanarFrame<ix::Gpu>::at(CANVAS, canvas.data())
                              .part(test.x, test.y, width, height);
      auto const step
          = filters->begin(test.scaler, input, filtered, test.limits);
      for (auto line = 0U; line < height; ++line) {
        for (auto pair = 0U; pair < width / 2; ++pair) {
          filterHorizontally(step, output, line, pair);
        }
      }
      check(canvas == expected, "the tile " + test.name() + " is wrong");
    }
  }
}

// Compares with the conversions for the CPU.
void testPlanar() {
  using namespace ix::test;
  for (auto const &test : planarCases()) {
    auto const input = noisePicture(test);
    auto const expected = unpackOnCpu(input, test.planarAlpha);
    auto const layout = expected.layout();
    auto samples = std::vector<std::int16_t>(layout.sampleCount());
    auto const planar = MutablePlanarFrame<ix::Gpu>::at(layout, samples.data());
    auto const &from = input.layout;
    auto const *const alpha
        = test.v210Alpha ? input.words.data() + input.alphaOffset() : nullptr;
    auto const unpackStep
        = UnpackStep{input.words.data(), alpha, from.strides[0] / 4,
                     from.strides[1] / 4, planar};
    for (auto line = 0U; line < from.height; ++line) {
      for (auto group = 0U; group < (from.width + 5) / 6; ++group) {
        unpackGroup(unpackStep, line, group);
      }
    }
    check(samePictures(PlanarFrame<ix::Host>::at(layout, samples.data()),
                       expected.frame()),
          "unpacked " + test.name() + " is different from the CPU");

    auto output = V210Picture{outputLayout(test)};
    auto const packStep = PackStep{
        planar, output.words.data(), output.words.data() + output.alphaOffset(),
        output.layout.strides[0] / 4, output.layout.strides[1] / 4};
    for (auto line = 0U; line < from.height; ++line) {
      for (auto group = 0U; group < packStep.stride / 4; ++group) {
        packGroup(packStep, line, group);
      }
    }
    check(output.words == packOnCpu(test, expected).words,
          "packed " + test.name() + " is different from the CPU");
  }
}

void testTransitions() {
  using ix::test::TransitionKind;
  for (auto const &test : ix::test::transitionCases()) {
    auto const from = ix::test::randomWords(test, 1);
    auto const to = ix::test::randomWords(test, 2);
    auto output = std::vector<std::uint32_t>(from.size(), 0xffffffffU);
    if (test.kind == TransitionKind::MIX) {
      for (auto i = std::size_t{0}; i < output.size(); ++i) {
        output[i] = mixWords(from[i], to[i], test.amount);
      }
    } else {
      auto const isRight = test.kind == TransitionKind::WIPE_RIGHT;
      auto const groups = test.wordsPerLine() / V210Group::WORDS;
      auto const step = WipeStep{
          from.data(),
          to.data(),
          output.data(),
          isRight ? wipePosition(test.width, test.amount, 2) : UINT32_MAX,
          isRight ? test.height : wipePosition(test.height, test.amount, 1),
          groups};
      for (auto line = 0U; line < test.height; ++line) {
        for (auto group = 0U; group < groups; ++group) {
          wipeGroup(step, line, group);
        }
      }
    }
    check(output == ix::test::expectedTransition(test, from, to),
          test.name() + " is wrong");
  }
  for (auto amount = 0U; amount <= TRANSITION_END; ++amount) {
    check(mixWords(0x3ff00401U, 0x3ff00401U, amount) == 0x3ff00401U,
          "a mix changes samples that are the same");
  }
}
} // namespace

int main() {
  try {
    testV210();
    testColor();
    testLookUp();
    testIdentity();
    testReference();
    testScaler();
    testTiles();
    testPlanar();
    testTransitions();
    return 0;
  } catch (std::exception const &exception) {
    std::fprintf(stderr, "failed: %s\n", exception.what());
    return 1;
  }
}
