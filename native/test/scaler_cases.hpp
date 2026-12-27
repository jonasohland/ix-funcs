#pragma once

#include <algorithm>
#include <cstdint>
#include <random>
#include <string>
#include <vector>

#include <ix/av/picture_scaler.hpp>
#include <ix/av/v210.hpp>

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
scaleOnCpu(ScalerCase const &test, std::vector<std::uint32_t> const &input) {
  auto const &kernels = av::scalerKernels().back();
  auto scaler = av::PictureScaler{kernels, test.input, test.output, LIMITS};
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
} // namespace ix::test
