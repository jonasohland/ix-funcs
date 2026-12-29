// Tests the decoder with codestreams of the encoder, also with damaged ones.
// The first argument is the number of damaged codestreams, and the second one
// the first seed.

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <exception>
#include <memory>
#include <optional>
#include <random>
#include <stdexcept>
#include <string>
#include <vector>

#include <sys/mman.h>
#include <unistd.h>

#include <SvtJpegxsEnc.h>

#include "../../../jpeg-xs-cpu-encoder/processor/jpeg_xs_cpu_encoder.hpp"
#include "../jpeg_xs_cpu_decoder.hpp"

namespace {
using Bytes = std::vector<std::uint8_t>;
using Words = std::vector<std::uint32_t>;

void check(bool condition, std::string const &what) {
  if (!condition) {
    throw std::runtime_error{what};
  }
}

// The memory after the last byte cannot be read or written.
class GuardedMemory {
public:
  explicit GuardedMemory(std::size_t size)
      : _page{static_cast<std::size_t>(sysconf(_SC_PAGESIZE))}
      , _size{(size + _page - 1) / _page * _page} {
    auto *const memory = mmap(nullptr, _size + _page, PROT_READ | PROT_WRITE,
                              MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    check(memory != MAP_FAILED, "mmap");
    _memory = static_cast<std::uint8_t *>(memory);
    check(mprotect(_memory + _size, _page, PROT_NONE) == 0, "mprotect");
  }

  GuardedMemory(GuardedMemory const &) = delete;
  GuardedMemory &operator=(GuardedMemory const &) = delete;

  ~GuardedMemory() { munmap(_memory, _size + _page); }

  std::uint8_t *last(std::size_t size) { return _memory + _size - size; }

private:
  std::size_t _page;
  std::size_t _size;
  std::uint8_t *_memory;
};

ix_video_format makeFormat(std::uint32_t width, std::uint32_t height) {
  auto format = ix_video_format{};
  format.pixel = IX_PIXEL_V210;
  format.width = width;
  format.height = height;
  format.rate = {50, 1};
  return format;
}

ix::VideoLayout makeLayout(ix_video_format const &format) {
  return {IX_PIXEL_V210,
          format.width,
          format.height,
          {(format.width + 47) / 48 * 128, 0}};
}

std::size_t wordCount(ix_video_format const &format) {
  auto const layout = makeLayout(format);
  return std::size_t{layout.strides[0]} / 4 * layout.height;
}

// A picture with smooth areas and an edge. The samples after the width are 0.
Words makePicture(ix_video_format const &format, std::uint32_t seed) {
  auto const stride = makeLayout(format).strides[0] / 4;
  auto words = Words(wordCount(format));
  for (auto y = std::uint32_t{0}; y < format.height; ++y) {
    for (auto i = std::uint32_t{0}; i < format.width * 2; ++i) {
      auto const wave = 200 * std::sin((i + seed * 40) / 90.0)
                        * std::cos((y + seed) / 17.0);
      auto const edge = i / 2 > format.width / 3 ? 100 : 0;
      auto const sample = static_cast<std::uint32_t>(400 + wave + edge);
      words[y * stride + i / 3] |= sample << (i % 3 * 10);
    }
  }
  return words;
}

int maxDifference(Words const &a, Words const &b) {
  auto result = 0;
  for (auto i = std::size_t{0}; i < a.size(); ++i) {
    for (auto const shift : {0, 10, 20}) {
      auto const sample = [&](Words const &words) {
        return static_cast<int>(words[i] >> shift & 0x3ff);
      };
      result = std::max(result, std::abs(sample(a) - sample(b)));
    }
  }
  return result;
}

Bytes encode(ix_video_format const &format, float bits, Words const &words) {
  auto config = JpegXsCpuEncoder::Config{};
  config.format = format;
  config.bits_per_pixel = bits;
  config.threads = 2;
  auto frame = ix_video_frame{};
  frame.layout = makeLayout(format);
  frame.planes[0] = const_cast<std::uint32_t *>(words.data());
  auto input = ix::Input{.slot = JpegXsCpuEncoder::inputs[0]};
  input.frames = &frame;
  auto codestream = Bytes(JpegXsCpuEncoder::codestreamSize(config));
  auto size = std::size_t{0};
  auto output = ix::Output{.slot = JpegXsCpuEncoder::outputs[0]};
  output.block = {codestream.data(), codestream.size(), &size};
  auto encoder = JpegXsCpuEncoder{config};
  encoder.process({}, {}, {}, {&input, 1}, {&output, 1});
  check(size == codestream.size(), "the size of the codestream");
  return codestream;
}

struct Tools {
  ColourFormat_t format = COLOUR_FORMAT_PLANAR_YUV422;
  std::uint8_t bitDepth = 10;
  std::uint32_t horizontal = 5;
  std::uint32_t vertical = 2;
  bool rawMode = true;
  std::uint32_t signs = 0;
  std::uint32_t prediction = 0;
};

// Encodes noise with settings that our encoder does not use.
Bytes encodeWith(ix_video_format const &format, Tools const &tools) {
  auto const pixels = format.width * format.height;
  auto encoder = svt_jpeg_xs_encoder_api_t{};
  svt_jpeg_xs_encoder_load_default_parameters(
      SVT_JPEGXS_API_VER_MAJOR, SVT_JPEGXS_API_VER_MINOR, &encoder);
  encoder.source_width = format.width;
  encoder.source_height = format.height;
  encoder.input_bit_depth = tools.bitDepth;
  encoder.colour_format = tools.format;
  encoder.bpp_numerator = 8;
  encoder.ndecomp_h = tools.horizontal;
  encoder.ndecomp_v = tools.vertical;
  encoder.coding_raw_disable = tools.rawMode ? 0 : 1;
  encoder.coding_signs_handling = tools.signs;
  encoder.coding_vertical_prediction_mode = tools.prediction;
  encoder.threads_num = 3;
  encoder.verbose = VERBOSE_NONE;
  check(svt_jpeg_xs_encoder_init(SVT_JPEGXS_API_VER_MAJOR,
                                 SVT_JPEGXS_API_VER_MINOR, &encoder)
            == SvtJxsErrorNone,
        "the encoder of the library");
  auto random = std::mt19937{1};
  auto samples = std::vector<std::uint16_t>(pixels);
  auto const limit = 1u << tools.bitDepth;
  std::ranges::generate(samples, [&] { return random() % limit; });
  auto codestream = Bytes(pixels);
  auto frame = svt_jpeg_xs_frame_t{};
  for (auto plane = 0; plane < 4; ++plane) {
    frame.image.data_yuv[plane] = samples.data();
    frame.image.stride[plane]
        = plane == 1 || plane == 2 ? format.width / 2 : format.width;
    frame.image.alloc_size[plane] = pixels * 2;
  }
  frame.bitstream.buffer = codestream.data();
  frame.bitstream.allocation_size = pixels;
  auto const sent = svt_jpeg_xs_encoder_send_picture(&encoder, &frame, 1);
  auto const received = svt_jpeg_xs_encoder_get_packet(&encoder, &frame, 1);
  svt_jpeg_xs_encoder_close(&encoder);
  check(sent == SvtJxsErrorNone && received == SvtJxsErrorNone,
        "the codestream of the library");
  return codestream;
}

class Decoder {
public:
  Decoder(ix_video_format const &format, std::uint32_t threads)
      : _format{format}
      , _input{wordCount(format) * 8}
      , _output{wordCount(format) * 4}
      , _decoder{makeConfig(format, threads)} {}

  // Returns the error, or an empty string.
  std::string decode(Bytes const &codestream) {
    auto *const data = _input.last(codestream.size());
    std::ranges::copy(codestream, data);
    auto input = ix::Input{.slot = JpegXsCpuDecoder::inputs[0]};
    input.block = {data, codestream.size(), codestream.size()};
    auto output = ix::Output{.slot = JpegXsCpuDecoder::outputs[0]};
    output.layout = makeLayout(_format);
    output.planes[0] = _output.last(wordCount(_format) * 4);
    _decoder.process({}, {}, {}, {&input, 1}, {&output, 1});
    try {
      _decoder.finish();
      return "";
    } catch (ix::InvalidInput const &error) {
      return error.what();
    }
  }

  Words picture() {
    auto words = Words(wordCount(_format));
    std::memcpy(words.data(), _output.last(words.size() * 4), words.size() * 4);
    return words;
  }

private:
  static JpegXsCpuDecoder::Config makeConfig(ix_video_format const &format,
                                             std::uint32_t threads) {
    auto config = JpegXsCpuDecoder::Config{};
    config.format = format;
    config.max_bits_per_pixel = 36;
    config.threads = threads;
    return config;
  }

  ix_video_format _format;
  GuardedMemory _input;
  GuardedMemory _output;
  JpegXsCpuDecoder _decoder;
};

void testPictures() {
  for (auto const &[width, height] :
       {std::pair{96u, 48u}, {66u, 19u}, {640u, 360u}, {1920u, 1080u}}) {
    auto const format = makeFormat(width, height);
    for (auto const threads : {1u, 4u}) {
      auto decoder = Decoder{format, threads};
      for (auto seed = 0u; seed < 3; ++seed) {
        auto const picture = makePicture(format, seed);
        auto const error = decoder.decode(encode(format, 10, picture));
        check(error.empty(), error);
        auto const difference = maxDifference(decoder.picture(), picture);
        check(difference <= 8, "a sample of " + std::to_string(width) + "x"
                                   + std::to_string(height) + " differs by "
                                   + std::to_string(difference));
      }
    }
  }
}

// Changes the bit depth of a component in the component table (CDT).
Bytes withBitDepth(Bytes codestream, int component, std::uint8_t bitDepth) {
  auto const marker = Bytes{0xff, 0x13, 0x00, 0x08};
  auto const table = std::ranges::search(codestream, marker);
  check(!table.empty(), "the component table");
  auto &value = table.end()[component * 2];
  check(value == 10, "the bit depth in the component table");
  value = bitDepth;
  return codestream;
}

void testRejections() {
  auto const format = makeFormat(96, 48);
  auto const picture = makePicture(format, 0);
  auto const good = encode(format, 8, picture);
  auto decoder = Decoder{format, 2};
  auto const expect = [&](Bytes const &codestream, std::string const &reason) {
    auto const error = decoder.decode(codestream);
    check(error.find(reason) != std::string::npos,
          "'" + error + "' instead of '" + reason + "'");
    check(decoder.decode(good).empty(), "a good codestream after " + reason);
    check(maxDifference(decoder.picture(), picture) <= 8,
          "the picture after " + reason);
  };
  auto const other = makeFormat(128, 48);
  auto const yuva = Tools{.format = COLOUR_FORMAT_PLANAR_YUV422_ALPHA};
  for (auto i = 0; i < 2; ++i) {
    expect({}, "the codestream is empty");
    expect(encode(other, 8, makePicture(other, 0)),
           "the codestream has 128x48 pixels instead of 96x48");
    expect(encodeWith(format, yuva), "the codestream has an alpha channel");
    expect(encodeWith(format, {.bitDepth = 8}),
           "the codestream is not 4:2:2 with 10 bits");
    expect({good.begin(), good.end() - 1}, "the codestream has 4607 bytes");
    expect({good.begin(), good.begin() + 20},
           "the header of the codestream is not complete");
    expect(Bytes(4608, 0xff), "the codestream has no start marker");
    // The library would read the byte after the length of the segment.
    expect({0xff, 0x10, 0xff, 0x17, 0x00, 0x03},
           "the header of the codestream is not complete");
    expect({0xff, 0x10, 0xff, 0x17, 0x00, 0x02},
           "the header of the codestream is not complete");
    expect({0xff, 0x10, 0xff, 0x10, 0xff, 0x17, 0x00, 0x02},
           "the codestream has the marker 0xff10 in its header");
    for (auto const component : {0, 1, 2}) {
      expect(withBitDepth(good, component, 12),
             "the codestream is not 4:2:2 with 10 bits");
    }
  }
}

// The bytes after the size in the header are not used.
void testLongEntry() {
  auto const format = makeFormat(96, 48);
  auto const picture = makePicture(format, 0);
  auto codestream = encode(format, 8, picture);
  codestream.resize(codestream.size() + 100, 0xff);
  auto decoder = Decoder{format, 2};
  auto const error = decoder.decode(codestream);
  check(error.empty(), error);
  check(maxDifference(decoder.picture(), picture) <= 8,
        "the picture of an entry with more bytes");
}

std::vector<Bytes> makeCodestreams(ix_video_format const &format) {
  auto const picture = makePicture(format, 1);
  auto result
      = std::vector{encode(format, 4, picture), encode(format, 20, picture)};
  for (auto const &tools :
       {Tools{}, Tools{.horizontal = 1, .vertical = 0},
        Tools{.horizontal = 3, .vertical = 1, .rawMode = false, .signs = 2},
        Tools{.signs = 1, .prediction = 2}}) {
    result.push_back(encodeWith(format, tools));
  }
  return result;
}

void testHeaderChange() {
  auto const format = makeFormat(96, 48);
  auto const codestreams = makeCodestreams(format);
  auto pictures = std::vector<Words>{};
  for (auto const &codestream : codestreams) {
    auto decoder = Decoder{format, 2};
    check(decoder.decode(codestream).empty(), "a codestream for the change");
    pictures.push_back(decoder.picture());
  }
  auto decoder = Decoder{format, 2};
  for (auto i = std::size_t{0}; i < codestreams.size() * 3; ++i) {
    auto const index = i * 5 % codestreams.size();
    check(decoder.decode(codestreams[index]).empty(), "a changed header");
    check(decoder.picture() == pictures[index],
          "the picture after a changed header");
  }
}

void damage(Bytes &codestream, std::mt19937 &random) {
  constexpr auto HEADER = std::size_t{120};
  auto const below = [&](std::size_t limit) { return random() % limit; };
  auto const size = codestream.size();
  auto const fill = [&](std::size_t begin, std::size_t end) {
    for (auto i = begin; i < std::min(end, size); ++i) {
      codestream[i] = static_cast<std::uint8_t>(random());
    }
  };
  switch (below(6)) {
  case 0:
    codestream.resize(below(size));
    break;
  case 1: {
    // The size in the header fits to the shorter codestream.
    auto const shorter = 14 + below(size - 14);
    codestream.resize(shorter);
    for (auto i = 0; i < 4; ++i) {
      codestream[static_cast<std::size_t>(10 + i)]
          = static_cast<std::uint8_t>(shorter >> (24 - 8 * i));
    }
    break;
  }
  case 2:
    codestream[below(size)] ^= static_cast<std::uint8_t>(1u << below(8));
    break;
  case 3:
    codestream[below(HEADER)] = static_cast<std::uint8_t>(random());
    break;
  case 4: {
    auto const begin = below(size);
    fill(begin, begin + below(200));
    break;
  }
  default:
    fill(HEADER + below(size - HEADER), size);
    break;
  }
}

void testDamagedCodestreams(int count, std::uint32_t firstSeed) {
  auto errors = 0;
  for (auto const &[width, height] :
       {std::pair{96u, 48u}, {66u, 19u}, {640u, 64u}}) {
    auto const format = makeFormat(width, height);
    auto const codestreams = makeCodestreams(format);
    auto const picture = makePicture(format, 1);
    auto decoder = Decoder{format, 3};
    for (auto i = 0; i < count; ++i) {
      auto random = std::mt19937{firstSeed + static_cast<std::uint32_t>(i)};
      auto codestream = codestreams[random() % codestreams.size()];
      damage(codestream, random);
      errors += decoder.decode(codestream).empty() ? 0 : 1;
      if (i % 8 == 0) {
        check(decoder.decode(codestreams[1]).empty(),
              "a good codestream after the seed "
                  + std::to_string(firstSeed + static_cast<std::uint32_t>(i)));
        check(maxDifference(decoder.picture(), picture) <= 8,
              "the picture after a damaged codestream");
      }
    }
  }
  check(errors > count, "most damaged codestreams give an error");
}
} // namespace

int main(int argc, char **argv) {
  try {
    testPictures();
    testRejections();
    testLongEntry();
    testHeaderChange();
    testDamagedCodestreams(argc > 1 ? std::atoi(argv[1]) : 1000,
                           argc > 2 ? static_cast<std::uint32_t>(
                                          std::strtoul(argv[2], nullptr, 10))
                                    : 1);
  } catch (std::exception const &error) {
    std::fprintf(stderr, "failed: %s\n", error.what());
    return 1;
  }
}
