// Tests the encoder without the C interface.

#include <cstdint>
#include <cstdio>
#include <exception>
#include <random>
#include <stdexcept>
#include <string>
#include <vector>

#include "../jpeg_xs_cpu_encoder.hpp"
#include "../level.hpp"

namespace {
void check(bool condition, std::string const &what) {
  if (!condition) {
    throw std::runtime_error{what};
  }
}

ix_video_format makeFormat(std::uint32_t width, std::uint32_t height,
                           std::uint32_t rate) {
  auto format = ix_video_format{};
  format.pixel = IX_PIXEL_V210;
  format.width = width;
  format.height = height;
  format.rate = {rate, 1};
  return format;
}

template <typename Function> bool fails(Function &&function) {
  try {
    function();
    return false;
  } catch (std::invalid_argument const &) {
    return true;
  }
}

void testLevels() {
  auto const expect = [](std::uint32_t width, std::uint32_t height,
                         std::uint32_t rate, float bits, std::uint16_t level) {
    check(selectLevel(makeFormat(width, height, rate), bits) == level,
          "the level of " + std::to_string(width) + "x" + std::to_string(height)
              + " at " + std::to_string(rate));
  };
  // From table 5 of VSF TR-08.
  expect(1280, 720, 60, 4, 0x0406);
  expect(1920, 1080, 60, 3, 0x1004);
  expect(1920, 1080, 50, 4, 0x1006);
  expect(3840, 2160, 60, 4, 0x2406);
  expect(3840, 2160, 25, 3, 0x2404);
  expect(7680, 4320, 60, 3, 0x3404);

  expect(1920, 1080, 120, 6, 0x2408);
  expect(3840, 2160, 120, 9, 0x280c);
  expect(7680, 4320, 120, 12, 0x3810);
  expect(10240, 4320, 60, 36, 0x4080);
  check(fails([] { selectLevel(makeFormat(10242, 2160, 60), 3); }),
        "a width without a level");
  check(fails([] { selectLevel(makeFormat(7680, 4320, 240), 3); }),
        "a rate without a level");
}

JpegXsCpuEncoder::Config makeConfig(std::uint32_t width, std::uint32_t height,
                                    float bits, std::uint32_t threads) {
  auto config = JpegXsCpuEncoder::Config{};
  config.format = makeFormat(width, height, 50);
  config.bits_per_pixel = bits;
  config.threads = threads;
  return config;
}

std::vector<std::uint8_t> encode(JpegXsCpuEncoder &encoder,
                                 JpegXsCpuEncoder::Config const &config,
                                 std::vector<std::uint32_t> const &words) {
  auto const &format = config.format;
  auto input = ix::Input{.slot = JpegXsCpuEncoder::inputs[0]};
  auto const stride = (format.width + 47) / 48 * 128;
  auto frame = ix_video_frame{};
  frame.layout = {IX_PIXEL_V210, format.width, format.height, {stride, 0}};
  frame.planes[0] = const_cast<std::uint32_t *>(words.data());
  input.frames = &frame;
  auto codestream
      = std::vector<std::uint8_t>(JpegXsCpuEncoder::codestreamSize(config));
  auto size = std::size_t{0};
  auto output = ix::Output{.slot = JpegXsCpuEncoder::outputs[0]};
  output.block = {codestream.data(), codestream.size(), &size};
  encoder.process({}, {}, {}, {&input, 1}, {&output, 1});
  check(size == codestream.size(), "the size of the codestream");
  return codestream;
}

std::vector<std::uint32_t> makeNoise(JpegXsCpuEncoder::Config const &config) {
  auto const words = std::size_t{(config.format.width + 47) / 48} * 32
                     * config.format.height;
  auto noise = std::vector<std::uint32_t>(words);
  auto random = std::mt19937{1};
  for (auto &word : noise) {
    word = random() & 0x3fffffff;
  }
  return noise;
}

// Noise needs the most data for its headers.
void testSmallestSizes() {
  for (auto const width : {64u, 66u, 96u, 200u, 640u, 1920u, 3840u, 10240u}) {
    for (auto const height : {4u, 5u, 8u, 9u, 16u, 17u, 100u}) {
      auto config = makeConfig(width, height, 1, 2);
      auto const pixels = static_cast<float>(width * height);
      auto const size
          = static_cast<float>(JpegXsCpuEncoder::minCodestreamSize(config) + 1);
      config.bits_per_pixel = size * 8 / pixels;
      auto encoder = JpegXsCpuEncoder{config};
      encode(encoder, config, makeNoise(config));
    }
  }
}

void testHeader() {
  auto const config = makeConfig(1920, 1080, 3, 4);
  auto encoder = JpegXsCpuEncoder{config};
  auto const codestream = encode(encoder, config, makeNoise(config));
  auto const expected = std::vector<std::uint8_t>{
      0xff, 0x10,                       // SOC
      0xff, 0x50, 0,    2,              // CAP
      0xff, 0x12, 0,    26,             // PIH
      0x00, 0x0b, 0xdd, 0x80,           // Lcod
      0x4a, 0x40, 0x10, 0x04,           // Ppih and Plev
      0x07, 0x80, 0x04, 0x38,           // Wf and Hf
      0,    0,    0,    4,              // Cw and Hsl
      3,    4,    8,    20,             // Nc, Ng, Ss and Bw
      0x84, 0,    0x52,                 // Fq, Br, Cpih, NL,x and NL,y
      0x10,                             // Lh, Rl, Qpih, Fs and Rm
      0xff, 0x13, 0,    8,    10, 0x11, // CDT
      10,   0x21, 10,   0x21,
  };
  check(std::equal(expected.begin(), expected.end(), codestream.begin()),
        "the picture header");
  check(codestream[codestream.size() - 2] == 0xff && codestream.back() == 0x11,
        "the end of the codestream");
}

void testThreads() {
  auto const reference = [] {
    auto const config = makeConfig(640, 360, 3, 1);
    auto encoder = JpegXsCpuEncoder{config};
    return encode(encoder, config, makeNoise(config));
  }();
  for (auto const threads : {2u, 7u, 64u}) {
    auto const config = makeConfig(640, 360, 3, threads);
    auto encoder = JpegXsCpuEncoder{config};
    for (auto i = 0; i < 20; ++i) {
      check(encode(encoder, config, makeNoise(config)) == reference,
            "the number of threads changes the codestream");
    }
  }
}
} // namespace

int main() {
  try {
    testLevels();
    testSmallestSizes();
    testHeader();
    testThreads();
  } catch (std::exception const &error) {
    std::fprintf(stderr, "failed: %s\n", error.what());
    return 1;
  }
}
