#pragma once

#include <algorithm>
#include <cstdint>
#include <random>
#include <string>
#include <vector>

#include <ix/av/picture_scaler.hpp>
#include <ix/av/v210.hpp>

#include "planar_cases.hpp"

// Pictures for the comparison of the scaler for the GPU with the one for the
// CPU.
namespace ix::test {
struct ScalerCase {
  av::PictureSize input;
  av::PictureSize output;
  av::PictureRegion region;

  std::string name() const {
    return std::to_string(input.width) + "x" + std::to_string(input.height)
           + " to " + std::to_string(output.width) + "x"
           + std::to_string(output.height);
  }
};

inline constexpr auto LIMITS = av::SampleLimits{4, 1019};

inline std::vector<ScalerCase> scalerCases() {
  auto const whole = [](av::PictureSize size) {
    return av::PictureRegion{0, 0, static_cast<double>(size.width),
                             static_cast<double>(size.height)};
  };
  auto const small = av::PictureSize{192, 96};
  auto const hd = av::PictureSize{1920, 1080};
  auto const uhd = av::PictureSize{3840, 2160};
  return {
      {small, {96, 48}, whole(small)},
      {small, {38, 20}, whole(small)},
      {small, {192, 96}, whole(small)},
      {small, {16, 16}, whole(small)},
      {{95, 33}, {64, 20}, whole({95, 33})},
      {small, {200, 100}, {30.25, 10.5, 100.5, 50.75}},
      {small, {96, 48}, {190.5, 94.5, 1.5, 1.5}},
      {small, {96, 48}, {50.25, 20.25, 0.5, 0.5}},
      {hd, {960, 540}, whole(hd)},
      {hd, {480, 270}, whole(hd)},
      {hd, {1280, 720}, {123.4, 56.7, 1000.3, 800.9}},
      {uhd, {1920, 1080}, whole(uhd)},
      {uhd, {16, 16}, whole(uhd)},
  };
}

inline VideoLayout v210Layout(av::PictureSize size) {
  return {IX_PIXEL_V210,
          size.width,
          size.height,
          {(size.width + 47) / 48 * 128, 0}};
}

inline std::size_t wordCount(av::PictureSize size) {
  return std::size_t{v210Layout(size).strides[0]} / 4 * size.height;
}

inline std::vector<std::uint32_t> noise(av::PictureSize size) {
  auto random = std::mt19937{size.width};
  auto words = std::vector<std::uint32_t>(wordCount(size));
  std::ranges::generate(words, [&] { return random() & 0x3fffffffU; });
  return words;
}

inline std::vector<std::uint32_t>
scaleOnCpu(ScalerCase const &test, std::vector<std::uint32_t> const &input,
           av::SampleLimits limits = LIMITS) {
  auto const &kernels = av::scalerKernels().back();
  auto scaler = av::PictureScaler{kernels, test.input, test.output, limits};
  auto lines = av::LineBuffer{kernels, test.input.width, scaler.lineCount()};
  auto output = std::vector<std::uint32_t>(wordCount(test.output));
  scaler.setSource(test.input, test.region);
  scaler.begin({v210Layout(test.output), {output.data(), nullptr}});
  auto const stride = v210Layout(test.input).strides[0] / 4;
  for (auto line = scaler.firstLine(); line <= scaler.lastLine(); ++line) {
    lines.add(&input[std::size_t{line} * stride], test.input.width, line);
    scaler.advance(lines, line);
  }
  return output;
}

inline constexpr auto CANVAS = av::PlanarLayout{640, 360, false};
inline constexpr auto CANVAS_SIZE = av::PictureSize{640, 360};
inline constexpr auto MAX_TILE_INPUT = av::PictureSize{3840, 2160};

// The result of the scaler is drawn at a position of the canvas.
struct TileCase {
  ScalerCase scaler;
  std::uint32_t x;
  std::uint32_t y;
  av::SampleLimits limits = LIMITS;

  std::string name() const {
    return scaler.name() + " at " + std::to_string(x) + ", "
           + std::to_string(y);
  }
};

inline std::vector<TileCase> tileCases() {
  auto const whole = [](av::PictureSize size) {
    return av::PictureRegion{0, 0, static_cast<double>(size.width),
                             static_cast<double>(size.height)};
  };
  auto const full = av::SampleLimits{0, 1023};
  auto const small = av::PictureSize{192, 96};
  auto const odd = av::PictureSize{95, 33};
  auto const hd = av::PictureSize{1920, 1080};
  auto const uhd = MAX_TILE_INPUT;
  return {
      {{small, {96, 48}, whole(small)}, 0, 0},
      {{small, {38, 20}, whole(small)}, 2, 1, full},
      {{small, {40, 20}, whole(small)}, 4, 339},
      {{hd, {160, 90}, whole(hd)}, 480, 270, full},
      {{hd, {158, 87}, {123.4, 56.7, 1000.3, 800.9}}, 164, 92},
      {{hd, CANVAS_SIZE, whole(hd)}, 0, 0},
      {{odd, {64, 20}, whole(odd)}, 576, 0},
      {{odd, {2, 1}, whole(odd)}, 638, 359},
      {{small, CANVAS_SIZE, {30.25, 10.5, 100.5, 50.75}}, 0, 0, full},
      {{small, {96, 48}, {190.5, 94.5, 1.5, 1.5}}, 10, 20},
      {{uhd, {320, 180}, whole(uhd)}, 320, 0},
      {{uhd, {2, 360}, whole(uhd)}, 316, 0, full},
      {{uhd, {640, 1}, {1000, 500, 1920, 1080}}, 0, 359},
  };
}

// Includes the padding.
inline std::vector<std::int16_t> noiseCanvas() {
  auto random = std::mt19937{1};
  auto samples = std::vector<std::int16_t>(CANVAS.sampleCount());
  std::ranges::generate(
      samples, [&] { return static_cast<std::int16_t>(random() & 0x3ffU); });
  return samples;
}

inline void drawTileOnCpu(TileCase const &test,
                          std::vector<std::uint32_t> const &input,
                          std::vector<std::int16_t> &canvas) {
  auto const [width, height] = test.scaler.output;
  auto scaled = V210Picture{v210Layout(test.scaler.output)};
  scaled.words = scaleOnCpu(test.scaler, input, test.limits);
  auto const buffer = unpackOnCpu(scaled, false);
  auto const from = buffer.frame();
  auto const to = av::MutablePlanarFrame<Host>::at(CANVAS, canvas.data());
  for (auto line = 0U; line < height; ++line) {
    auto const target = test.y + line;
    std::copy_n(from.yLine(line), width, to.yLine(target) + test.x);
    std::copy_n(from.cbLine(line), width / 2, to.cbLine(target) + test.x / 2);
    std::copy_n(from.crLine(line), width / 2, to.crLine(target) + test.x / 2);
  }
}
} // namespace ix::test
