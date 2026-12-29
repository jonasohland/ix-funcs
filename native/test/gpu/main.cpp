// Runs steps on the first GPU. Returns 77 if there is none.

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <deque>
#include <exception>
#include <stdexcept>
#include <utility>
#include <vector>

#include <ix/av/gpu_canvas.hpp>
#include <ix/av/gpu_planar.hpp>
#include <ix/av/gpu_scaler.hpp>
#include <ix/av/gpu_text.hpp>

#include "../canvas_cases.hpp"
#include "../planar_cases.hpp"
#include "../scaler_cases.hpp"
#include "../transition_cases.hpp"

namespace {
using namespace ix::test;

constexpr auto SKIPPED = 77;
constexpr auto UNUSED = 0xffffffffU;

std::size_t bytes(std::vector<std::uint32_t> const &words) {
  return words.size() * sizeof(std::uint32_t);
}

std::vector<std::uint32_t> scaleOnGpu(ix::Stream &stream,
                                      ix::av::GpuPictureScaler &scaler,
                                      ScalerCase const &test,
                                      std::vector<std::uint32_t> const &input) {
  auto output = std::vector<std::uint32_t>(wordCount(test.output), UNUSED);
  auto const from = ix::GpuMemory{bytes(input)};
  auto const to = ix::GpuMemory{bytes(output)};
  stream.copy(from.data(), input.data(), from.size());
  stream.copy(to.data(), output.data(), to.size());
  scaler.scale(stream, {v210Layout(test.input), {from.data(), nullptr}},
               test.region, LIMITS,
               {v210Layout(test.output), {to.data(), nullptr}});
  stream.copy(output.data(), to.data(), to.size());
  ix::checkCuda(cudaStreamSynchronize(stream.native()),
                "cudaStreamSynchronize");
  return output;
}

void expectSame(ix::Stream &stream, ix::av::GpuPictureScaler &scaler,
                ScalerCase const &test) {
  auto const input = noise(test.input);
  if (scaleOnGpu(stream, scaler, test, input) != scaleOnCpu(test, input)) {
    throw std::runtime_error{test.name() + " is different from the CPU"};
  }
}

ix::GpuMemory scaleBuffer(ix::av::PictureSize maxInput,
                          ix::av::PictureSize maxOutput) {
  return ix::GpuMemory{
      ix::av::GpuPictureScaler::bufferSize(maxInput, maxOutput)};
}

void testScaler(ix::Stream &stream) {
  for (auto const &test : scalerCases()) {
    auto const buffer = scaleBuffer(test.input, test.output);
    auto scaler = ix::av::GpuPictureScaler{test.input, test.output, buffer};
    expectSame(stream, scaler, test);
  }
}

// One scaler for changing sizes and regions.
void testScalerChanges(ix::Stream &stream) {
  auto const input = ix::av::PictureSize{192, 96};
  auto const output = ix::av::PictureSize{96, 48};
  auto const buffer = scaleBuffer(input, output);
  auto scaler = ix::av::GpuPictureScaler{input, output, buffer};
  for (auto const &test : {ScalerCase{{192, 96}, output, {0, 0, 192, 96}},
                           {{64, 30}, output, {0, 0, 64, 30}},
                           {{64, 30}, output, {20, 10, 40, 20}},
                           {{64, 30}, {38, 20}, {20, 10, 40, 20}},
                           {{192, 96}, {2, 48}, {20, 10, 40, 20}},
                           {{192, 96}, output, {20, 10, 40, 20}},
                           {{192, 96}, output, {0, 0, 192, 96}}}) {
    expectSame(stream, scaler, test);
  }
}

// A scaler and the test that it runs.
using Tile = std::pair<ix::av::GpuPictureScaler *, TileCase>;

// Adds all tiles to the stream before it waits, and compares the complete
// canvas.
void expectTiles(ix::Stream &stream, std::vector<Tile> const &tiles) {
  auto expected = noiseCanvas();
  auto samples = expected;
  auto const canvas = ix::av::GpuPlanarBuffer{CANVAS};
  auto const size = samples.size() * sizeof(std::int16_t);
  auto words = std::vector<std::vector<std::uint32_t>>{};
  auto inputs = std::deque<ix::GpuMemory>{};
  stream.copy(canvas.frame().y, samples.data(), size);
  for (auto const &[scaler, test] : tiles) {
    auto const &input = words.emplace_back(noise(test.scaler.input));
    auto const &memory = inputs.emplace_back(bytes(input));
    drawTileOnCpu(test, input, expected);
    stream.copy(memory.data(), input.data(), memory.size());
    scaler->scale(stream,
                  {v210Layout(test.scaler.input), {memory.data(), nullptr}},
                  test.scaler.region, test.limits,
                  canvas.frame().part(test.x, test.y, test.scaler.output.width,
                                      test.scaler.output.height));
  }
  stream.copy(samples.data(), canvas.frame().y, size);
  ix::checkCuda(cudaStreamSynchronize(stream.native()),
                "cudaStreamSynchronize");
  if (samples != expected) {
    throw std::runtime_error{"the tile " + tiles.back().second.name()
                             + " is different from the CPU"};
  }
}

void testTiles(ix::Stream &stream) {
  for (auto const &test : tileCases()) {
    auto const &[input, output, region] = test.scaler;
    auto const buffer = scaleBuffer(input, output);
    auto scaler = ix::av::GpuPictureScaler{input, output, buffer};
    expectTiles(stream, {{&scaler, test}});
  }
}

// Two scalers with one buffer, and with changing sizes and positions.
void testSharedBuffer(ix::Stream &stream) {
  auto const buffer = scaleBuffer(MAX_TILE_INPUT, CANVAS_SIZE);
  auto first = ix::av::GpuPictureScaler{MAX_TILE_INPUT, CANVAS_SIZE, buffer};
  auto second = ix::av::GpuPictureScaler{MAX_TILE_INPUT, CANVAS_SIZE, buffer};
  auto const tests = tileCases();
  for (auto i = std::size_t{1}; i < tests.size(); ++i) {
    expectTiles(stream, {{&first, tests[i - 1]}, {&second, tests[i]}});
  }
  auto moved = tests.front();
  for (auto const x : {0U, 2U, 544U}) {
    moved.x = x;
    expectTiles(stream, {{&first, moved}});
  }
}

void testPlanar(ix::Stream &stream) {
  for (auto const &test : planarCases()) {
    auto const input = noisePicture(test);
    auto const expected = unpackOnCpu(input, test.planarAlpha);
    auto output = V210Picture{outputLayout(test)};
    auto const from = ix::GpuMemory{bytes(input.words)};
    auto const to = ix::GpuMemory{bytes(output.words)};
    auto const buffer = ix::av::GpuPlanarBuffer{expected.layout()};
    auto const planes
        = [](ix::GpuMemory const &memory, V210Picture const &picture) {
            auto *const words = static_cast<std::uint32_t *>(memory.data());
            return std::pair{words, words + picture.alphaOffset()};
          };
    auto const [fromFill, fromAlpha] = planes(from, input);
    auto const [toFill, toAlpha] = planes(to, output);
    auto samples = std::vector<std::int16_t>(expected.layout().sampleCount());

    stream.copy(from.data(), input.words.data(), from.size());
    ix::av::unpack(stream, {input.layout, {fromFill, fromAlpha}},
                   buffer.frame());
    ix::av::pack(stream, buffer.frame(), {output.layout, {toFill, toAlpha}});
    stream.copy(samples.data(), buffer.frame().y,
                samples.size() * sizeof(std::int16_t));
    stream.copy(output.words.data(), to.data(), to.size());
    ix::checkCuda(cudaStreamSynchronize(stream.native()),
                  "cudaStreamSynchronize");

    auto const planar
        = ix::av::PlanarFrame<ix::Host>::at(expected.layout(), samples.data());
    if (!samePictures(planar, expected.frame())
        || output.words != packOnCpu(test, expected).words) {
      throw std::runtime_error{"the conversion of " + test.name()
                               + " is different from the CPU"};
    }
  }
}

void testTransitions(ix::Stream &stream) {
  for (auto const &test : transitionCases()) {
    auto const from = randomWords(test, 1);
    auto const to = randomWords(test, 2);
    auto output = std::vector<std::uint32_t>(from.size(), UNUSED);
    auto const first = ix::GpuMemory{bytes(from)};
    auto const second = ix::GpuMemory{bytes(to)};
    auto const result = ix::GpuMemory{bytes(output)};
    stream.copy(first.data(), from.data(), first.size());
    stream.copy(second.data(), to.data(), second.size());
    auto const layout = test.layout();
    auto const a = ix::Frame<ix::Gpu>{layout, {first.data(), nullptr}};
    auto const b = ix::Frame<ix::Gpu>{layout, {second.data(), nullptr}};
    auto const target
        = ix::MutableFrame<ix::Gpu>{layout, {result.data(), nullptr}};
    switch (test.kind) {
    case TransitionKind::MIX:
      ix::av::mix(stream, a, b, test.amount, target);
      break;
    case TransitionKind::WIPE_RIGHT:
      ix::av::wipeRight(stream, a, b, test.amount, target);
      break;
    case TransitionKind::WIPE_DOWN:
      ix::av::wipeDown(stream, a, b, test.amount, target);
      break;
    }
    stream.copy(output.data(), result.data(), result.size());
    ix::checkCuda(cudaStreamSynchronize(stream.native()),
                  "cudaStreamSynchronize");
    if (output != expectedTransition(test, from, to)) {
      throw std::runtime_error{test.name() + " is wrong"};
    }
  }
}

// Runs all tests, each on its own canvas, before it waits.
template <typename Case, typename Run>
void expectRounded(ix::Stream &stream, std::vector<Case> const &tests,
                   std::vector<ExactSamples> const &expected, Run run) {
  auto const noise = noiseCanvas();
  auto const size = noise.size() * sizeof(std::int16_t);
  auto buffers = std::deque<ix::av::GpuPlanarBuffer>{};
  auto results = std::vector<Samples>(tests.size(), Samples(noise.size()));
  for (auto i = std::size_t{0}; i < tests.size(); ++i) {
    auto const canvas = buffers.emplace_back(CANVAS).frame();
    stream.copy(canvas.y, noise.data(), size);
    run(tests[i], tests[i].rectangle.in(canvas));
    stream.copy(results[i].data(), canvas.y, size);
  }
  ix::checkCuda(cudaStreamSynchronize(stream.native()),
                "cudaStreamSynchronize");
  for (auto i = std::size_t{0}; i < tests.size(); ++i) {
    if (!isRounded(results[i], expected[i])) {
      throw std::runtime_error{tests[i].name() + " is wrong"};
    }
  }
}

template <typename Case>
std::vector<ExactSamples> expectedCanvases(std::vector<Case> const &tests) {
  auto expected = std::vector<ExactSamples>(tests.size(), exactNoiseCanvas());
  for (auto i = std::size_t{0}; i < tests.size(); ++i) {
    tests[i].drawExpected(expected[i]);
  }
  return expected;
}

void testFill(ix::Stream &stream) {
  auto const tests = fillCases();
  expectRounded(stream, tests, expectedCanvases(tests),
                [&stream](FillCase const &test, auto const &target) {
                  if (test.border == 0) {
                    ix::av::fill(stream, target, test.ink);
                  } else {
                    ix::av::drawBorder(stream, target, test.border, test.ink);
                  }
                });
}

void testConvertColor(ix::Stream &stream) {
  auto const tests = convertCases();
  expectRounded(stream, tests, expectedCanvases(tests),
                [&stream](ConvertCase const &test, auto const &target) {
                  ix::av::convertColor(stream, target,
                                       ix::av::colorCoding(test.from),
                                       ix::av::colorCoding(test.to));
                });
}

// Draws all texts in each tick, and also more glyphs than the maximum.
void testText(ix::Stream &stream) {
  auto const atlas = TestAtlas{};
  auto const coverage = ix::GpuMemory{atlas.coverage().size()};
  stream.copy(coverage.data(), atlas.coverage().data(), coverage.size());
  auto const tests = textCases();
  for (auto const maxGlyphs : {1000U, 100U}) {
    auto expected = std::vector<ExactSamples>{};
    auto remaining = maxGlyphs;
    for (auto const &test : tests) {
      remaining -= test.drawExpected(
          atlas, expected.emplace_back(exactNoiseCanvas()), remaining);
    }
    if ((remaining == 0) != (maxGlyphs == 100)) {
      throw std::runtime_error{"the texts have a wrong number of glyphs"};
    }
    auto painter = ix::av::GpuTextPainter{maxGlyphs};
    for (auto tick = 0; tick < 2; ++tick) {
      painter.beginTick();
      expectRounded(stream, tests, expected,
                    [&](TextCase const &test, auto const &target) {
                      painter.draw(
                          stream, target, atlas.view(),
                          static_cast<std::uint8_t const *>(coverage.data()),
                          test.line, test.ink);
                    });
    }
  }
}

// The stream starts to read the frame while another stream still copies it.
void testWaitFor(ix::Stream &stream) {
  constexpr auto SIZE = std::size_t{64} << 20;
  auto uploads = ix::Stream{0};
  auto const ready = ix::Event{0};
  auto const from = ix::RegisteredMemory{SIZE};
  auto const to = ix::RegisteredMemory{SIZE};
  auto const memory = ix::GpuMemory{SIZE};
  auto const copy = ix::GpuMemory{SIZE};
  auto frame = ix_video_frame{};
  frame.ready = reinterpret_cast<ix_event *>(const_cast<ix::Event *>(&ready));
  auto const input = ix::Input{
      .slot = {"input", IX_MEDIA_VIDEO, IX_LOCATION_GPU}, .frames = &frame};
  for (auto tick = 1; tick < 5; ++tick) {
    std::memset(from.data(), tick, SIZE);
    uploads.copy(memory.data(), from.data(), SIZE);
    uploads.record(ready);
    ix::waitFor(stream, input);
    stream.copy(copy.data(), memory.data(), SIZE);
    stream.copy(to.data(), copy.data(), SIZE);
    ix::checkCuda(cudaStreamSynchronize(stream.native()),
                  "cudaStreamSynchronize");
    if (std::memcmp(from.data(), to.data(), SIZE) != 0) {
      throw std::runtime_error{"the stream did not wait for the frame"};
    }
  }
}
void testClearedMemory(ix::Stream &stream) {
  constexpr auto SIZE = std::size_t{8} << 20;
  auto content = std::vector<std::uint8_t>(SIZE, 0xff);
  // CUDA can return the memory of the first allocation again.
  for (auto i = 0; i < 2; ++i) {
    auto const memory = ix::GpuMemory{SIZE};
    stream.copy(content.data(), memory.data(), SIZE);
    ix::checkCuda(cudaStreamSynchronize(stream.native()),
                  "cudaStreamSynchronize");
    if (std::ranges::any_of(content, [](auto byte) { return byte != 0; })) {
      throw std::runtime_error{"new memory is not filled with 0"};
    }
    std::ranges::fill(content, 0xff);
    stream.copy(memory.data(), content.data(), SIZE);
    ix::checkCuda(cudaStreamSynchronize(stream.native()),
                  "cudaStreamSynchronize");
  }
}

} // namespace

int main() {
  try {
    auto count = 0;
    if (cudaGetDeviceCount(&count) != cudaSuccess || count == 0) {
      std::puts("skipped, there is no GPU");
      return SKIPPED;
    }
    auto stream = ix::Stream{0};
    testScaler(stream);
    testScalerChanges(stream);
    testTiles(stream);
    testSharedBuffer(stream);
    testPlanar(stream);
    testTransitions(stream);
    testFill(stream);
    testConvertColor(stream);
    testText(stream);
    testClearedMemory(stream);
    testWaitFor(stream);
    return 0;
  } catch (std::exception const &exception) {
    std::fprintf(stderr, "failed: %s\n", exception.what());
    return 1;
  }
}
