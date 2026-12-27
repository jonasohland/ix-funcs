// Compares the scaler with a calculation in double precision, and the kernels
// for this CPU with the portable ones. Tests the conversions between v210 and
// planar pictures.

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <exception>
#include <numbers>
#include <numeric>
#include <random>
#include <stdexcept>
#include <string>
#include <vector>

#include <ix/av/picture_scaler.hpp>
#include <ix/av/v210.hpp>

#include "glyph_atlas.hpp"
#include "planar.hpp"

namespace {
using namespace ix::av;

constexpr auto NARROW = SampleLimits{4, 1019};
constexpr auto FULL = SampleLimits{0, 1023};
constexpr auto UNUSED = 0xffffffffU;

void check(bool condition, std::string const &what) {
  if (!condition) {
    throw std::runtime_error{what};
  }
}

// The samples of one component.
struct Plane {
  std::uint32_t width;
  std::uint32_t height;
  std::vector<std::uint32_t> samples;

  Plane(std::uint32_t width, std::uint32_t height)
      : width{width}, height{height}, samples(std::size_t{width} * height) {}

  std::uint32_t &at(std::uint32_t x, std::uint32_t y) {
    return samples[std::size_t{y} * width + x];
  }

  double clamped(std::int64_t x, std::int64_t y) const {
    return samples[static_cast<std::size_t>(y) * width
                   + static_cast<std::size_t>(x)];
  }

  bool operator==(Plane const &) const = default;
};

struct Picture {
  PictureSize size;
  Plane y;
  Plane cb;
  Plane cr;

  explicit Picture(PictureSize size)
      : size{size}
      , y{size.width, size.height}
      , cb{(size.width + 1) / 2, size.height}
      , cr{(size.width + 1) / 2, size.height} {}

  bool operator==(Picture const &) const = default;
};

std::uint32_t strideWords(std::uint32_t width) {
  return (width + 47) / 48 * 32;
}

// Samples outside of the picture are not changed.
template <typename Function>
void forEachSample(Picture &picture, std::vector<std::uint32_t> &words,
                   Function function) {
  auto const stride = strideWords(picture.size.width);
  for (auto line = 0U; line < picture.size.height; ++line) {
    for (auto x = 0U; x < picture.size.width; x += V210Group::PIXELS) {
      auto *const group = &words[std::size_t{line} * stride
                                 + x / V210Group::PIXELS * V210Group::WORDS];
      auto samples = unpackV210(group);
      for (auto i = 0U; i < V210Group::PIXELS && x + i < picture.size.width;
           ++i) {
        function(samples.y[i], picture.y.at(x + i, line));
        if (i % 2 == 0) {
          function(samples.cb[i / 2], picture.cb.at((x + i) / 2, line));
          function(samples.cr[i / 2], picture.cr.at((x + i) / 2, line));
        }
      }
      packV210(samples, group);
    }
  }
}

void testStride() {
  check(v210Stride(1) == 128 && v210Stride(48) == 128 && v210Stride(49) == 256
            && v210Stride(1280) == 3456 && v210Stride(1920) == 5120,
        "a line has 128 bytes for each started block of 48 pixels");
}

std::vector<std::uint32_t> toWords(Picture picture) {
  auto words = std::vector<std::uint32_t>(
      std::size_t{strideWords(picture.size.width)} * picture.size.height,
      0x3fffffffU);
  forEachSample(picture, words, [](std::uint32_t &stored, std::uint32_t value) {
    stored = value;
  });
  return words;
}

Picture fromWords(PictureSize size, std::vector<std::uint32_t> words) {
  auto picture = Picture{size};
  forEachSample(picture, words, [](std::uint32_t stored, std::uint32_t &value) {
    value = stored;
  });
  return picture;
}

// Has smooth parts and noise, which has the largest overshoots.
Picture testPicture(PictureSize size) {
  auto random = std::mt19937{1};
  auto noise = std::uniform_int_distribution<std::uint32_t>{0, 1023};
  auto picture = Picture{size};
  for (auto *plane : {&picture.y, &picture.cb, &picture.cr}) {
    for (auto y = 0U; y < plane->height; ++y) {
      for (auto x = 0U; x < plane->width; ++x) {
        plane->at(x, y) = y % 16 < 8 ? noise(random) : (x * 5 + y * 3) % 1024;
      }
    }
  }
  return picture;
}

Picture scale(ScalerKernels const &kernels, PictureScaler &scaler,
              Picture const &input, PictureSize outputSize,
              PictureRegion const &region) {
  auto const words = toWords(input);
  auto const stride = strideWords(outputSize.width);
  auto const lineWords = std::size_t{stride} * outputSize.height;
  auto output = std::vector<std::uint32_t>(lineWords + 16, UNUSED);
  auto const layout = ix::VideoLayout{
      IX_PIXEL_V210, outputSize.width, outputSize.height, {stride * 4, 0}};
  scaler.setSource(input.size, region);
  scaler.begin({layout, {output.data(), nullptr}});
  auto lines = LineBuffer{kernels, input.size.width, scaler.lineCount()};
  for (auto index = scaler.firstLine(); index <= scaler.lastLine(); ++index) {
    lines.add(&words[std::size_t{index} * strideWords(input.size.width)],
              input.size.width, index);
    scaler.advance(lines, index);
  }
  check(std::all_of(output.begin() + static_cast<std::ptrdiff_t>(lineWords),
                    output.end(), [](auto word) { return word == UNUSED; }),
        "write after the end of the output");
  check(
      std::ranges::none_of(std::span{output}.first(lineWords),
                           [](auto word) { return (word & 0xc0000000U) != 0; }),
      "a word of the output was not written");
  return fromWords(outputSize, std::move(output));
}

Picture scale(ScalerKernels const &kernels, Picture const &input,
              PictureSize outputSize, PictureRegion const &region,
              SampleLimits limits) {
  auto scaler = PictureScaler{kernels, input.size, outputSize, limits};
  return scale(kernels, scaler, input, outputSize, region);
}

double lanczos(double x) {
  auto const sinc = [](double value) {
    auto const angle = std::numbers::pi * value;
    return value == 0 ? 1 : std::sin(angle) / angle;
  };
  return std::abs(x) < 3 ? sinc(x) * sinc(x / 3) : 0;
}

struct Weight {
  std::int64_t position;
  double weight;
};

// The center is the position of the output sample in the input.
std::vector<Weight> weights(double center, double step, std::int64_t first,
                            std::int64_t last) {
  auto const scale = std::max(1.0, step);
  auto result = std::vector<Weight>{};
  auto sum = 0.0;
  auto const reach = static_cast<std::int64_t>(std::ceil(3 * scale)) + 1;
  auto const middle = static_cast<std::int64_t>(std::floor(center));
  for (auto i = middle - reach; i <= middle + reach; ++i) {
    auto const weight = lanczos((static_cast<double>(i) - center) / scale);
    result.push_back({std::clamp(i, first, last), weight});
    sum += weight;
  }
  for (auto &entry : result) {
    entry.weight /= sum;
  }
  return result;
}

void compare(Plane const &input, Plane output, PictureRegion const &region,
             std::uint32_t horizontalSubsampling, SampleLimits limits,
             std::string const &name) {
  auto const sub = static_cast<double>(horizontalSubsampling);
  auto const stepX = region.width / (output.width * sub);
  auto const stepY = region.height / output.height;
  auto const bounds = [](double start, double length) {
    return std::pair{static_cast<std::int64_t>(std::floor(start)),
                     static_cast<std::int64_t>(std::ceil(start + length)) - 1};
  };
  auto const [left, right] = bounds(region.left, region.width);
  auto const [top, bottom] = bounds(region.top, region.height);
  for (auto y = 0U; y < output.height; ++y) {
    auto const rows
        = weights(region.top + (y + 0.5) * stepY - 0.5, stepY, top, bottom);
    for (auto x = 0U; x < output.width; ++x) {
      auto const pixel = region.left + (x * sub + 0.5) * stepX - 0.5;
      auto const columns
          = weights(pixel / sub, stepX, left / horizontalSubsampling,
                    right / horizontalSubsampling);
      auto expected = 0.0;
      for (auto const &row : rows) {
        for (auto const &column : columns) {
          expected += input.clamped(column.position, row.position) * row.weight
                      * column.weight;
        }
      }
      expected = std::clamp<double>(expected, limits.min, limits.max);
      auto const actual = static_cast<double>(output.at(x, y));
      check(std::abs(actual - expected) <= 1.0,
            name + " at " + std::to_string(x) + ", " + std::to_string(y)
                + " is " + std::to_string(actual) + " instead of "
                + std::to_string(expected));
    }
  }
}

struct Case {
  PictureSize input;
  PictureSize output;
  PictureRegion region;
};

PictureRegion whole(PictureSize size) {
  return {0, 0, static_cast<double>(size.width),
          static_cast<double>(size.height)};
}

std::vector<Case> cases() {
  auto const small = PictureSize{192, 96};
  return {
      {small, {96, 48}, whole(small)},
      {small, {48, 24}, whole(small)},
      {small, {128, 64}, whole(small)},
      {small, {38, 20}, whole(small)},
      {small, {200, 100}, whole(small)},
      {small, {16, 16}, whole(small)},
      {{95, 33}, {64, 20}, whole({95, 33})},
      {small, {96, 48}, {30.25, 10.5, 100.5, 50.75}},
      {small, {96, 48}, {180, 90, 12, 6}},
      // Smaller than the filter, and smaller than a pixel.
      {small, {96, 48}, {190.5, 94.5, 1.5, 1.5}},
      {small, {96, 48}, {50.25, 20.25, 0.5, 0.5}},
  };
}

void testReference(ScalerKernels const &kernels) {
  for (auto const &[inputSize, outputSize, region] : cases()) {
    auto const input = testPicture(inputSize);
    for (auto const limits : {NARROW, FULL}) {
      auto const output = scale(kernels, input, outputSize, region, limits);
      auto const name = std::string{kernels.name} + ", "
                        + std::to_string(outputSize.width) + " pixels: ";
      compare(input.y, output.y, region, 1, limits, name + "Y");
      compare(input.cb, output.cb, region, 2, limits, name + "Cb");
      compare(input.cr, output.cr, region, 2, limits, name + "Cr");
    }
  }
}

void testSameResults(ScalerKernels const &kernels) {
  auto const &portable = scalerKernels().back();
  for (auto const &[inputSize, outputSize, region] : cases()) {
    auto const input = testPicture(inputSize);
    check(scale(kernels, input, outputSize, region, NARROW)
              == scale(portable, input, outputSize, region, NARROW),
          std::string{kernels.name} + " is different from portable");
  }
}

void testSameSize(ScalerKernels const &kernels) {
  for (auto const width : {96U, 98U, 100U}) {
    auto const size = PictureSize{width, 40};
    auto const input = testPicture(size);
    check(scale(kernels, input, size, whole(size), FULL) == input,
          "a picture with the same size has changed");
  }
}

// One scaler for changing sizes and regions has the same results as new ones.
void testChanges(ScalerKernels const &kernels) {
  auto const output = PictureSize{96, 48};
  auto scaler = PictureScaler{kernels, {192, 96}, output, NARROW};
  auto const large = testPicture({192, 96});
  auto const small = testPicture({64, 30});
  auto const part = PictureRegion{20, 10, 40, 20};
  for (auto const &[input, region] : {std::pair{&large, whole(large.size)},
                                      {&small, whole(small.size)},
                                      {&small, part},
                                      {&large, part},
                                      {&large, whole(large.size)}}) {
    check(scale(kernels, scaler, *input, output, region)
              == scale(kernels, *input, output, region, NARROW),
          "the result depends on the previous picture");
  }
}

// Compares a bank with new ones for the exact sizes. If the sizes can have all
// values, the memory is not larger than necessary.
void testFilterBank(std::uint32_t maxInputSize, std::uint32_t maxOutputSize,
                    std::vector<std::uint32_t> const &inputSizes,
                    std::vector<std::uint32_t> const &outputSizes,
                    bool allSizes) {
  auto bank = FilterBank{maxInputSize, maxOutputSize};
  auto largest = std::size_t{0};
  for (auto const inputSize : inputSizes) {
    for (auto const outputSize : outputSizes) {
      auto const name = std::to_string(inputSize) + " to "
                        + std::to_string(outputSize) + " samples: ";
      auto const length = static_cast<double>(inputSize);
      for (auto const &[start, size] :
           {std::pair{0.0, length}, {length * 0.3, length * 0.6}}) {
        auto const source = pictureSources({1, inputSize}, {0, start, 1, size},
                                           {2, outputSize})
                                .vertical;
        bank.update(source);
        auto expected = FilterBank{inputSize, outputSize};
        expected.update(source);
        check(bank.weights().size() <= bank.maxWeights()
                  && bank.starts().size() <= bank.maxStarts(),
              name + "the memory is too small");
        check(bank.taps() == expected.taps()
                  && std::ranges::equal(bank.starts(), expected.starts())
                  && std::ranges::equal(bank.weights(), expected.weights()),
              name + "the filter depends on the maximum sizes");
        largest = std::max(largest, bank.weights().size());
      }
    }
  }
  check(!allSizes || largest == bank.maxWeights(),
        "the memory of a filter is too large");
}

void testFilterBanks() {
  auto const upTo = [](std::uint32_t last) {
    auto sizes = std::vector<std::uint32_t>(last);
    std::iota(sizes.begin(), sizes.end(), 1U);
    return sizes;
  };
  for (auto const &[input, output] :
       {std::pair{64U, 40U}, {33U, 70U}, {7U, 7U}, {100U, 1U}}) {
    testFilterBank(input, output, upTo(input), upTo(output), true);
  }
  testFilterBank(3840, 1920, {1, 1279, 1280, 1920, 3839, 3840},
                 {1, 2, 9, 480, 719, 720, 1439, 1440, 1441, 1920}, false);
}
} // namespace

int main() {
  try {
    testStride();
    testFilterBanks();
    for (auto const &kernels : scalerKernels()) {
      std::printf("kernels: %s\n", kernels.name);
      testReference(kernels);
      testSameResults(kernels);
      testSameSize(kernels);
      testChanges(kernels);
    }
    testGlyphAtlas();
    testPlanar();
    return 0;
  } catch (std::exception const &exception) {
    std::fprintf(stderr, "failed: %s\n", exception.what());
    return 1;
  }
}
