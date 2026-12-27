// Runs steps on the first GPU. Returns 77 if there is none.

#include <cstdio>
#include <exception>
#include <stdexcept>
#include <utility>
#include <vector>

#include <ix/av/gpu_planar.hpp>
#include <ix/av/gpu_scaler.hpp>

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
               test.region, {v210Layout(test.output), {to.data(), nullptr}});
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

void testScaler(ix::Stream &stream) {
  for (auto const &test : scalerCases()) {
    auto scaler = ix::av::GpuPictureScaler{test.input, test.output, LIMITS};
    expectSame(stream, scaler, test);
  }
}

// One scaler for changing sizes and regions.
void testScalerChanges(ix::Stream &stream) {
  auto const output = ix::av::PictureSize{96, 48};
  auto scaler = ix::av::GpuPictureScaler{{192, 96}, output, LIMITS};
  for (auto const &test : {ScalerCase{{192, 96}, output, {0, 0, 192, 96}},
                           {{64, 30}, output, {0, 0, 64, 30}},
                           {{64, 30}, output, {20, 10, 40, 20}},
                           {{192, 96}, output, {20, 10, 40, 20}},
                           {{192, 96}, output, {0, 0, 192, 96}}}) {
    expectSame(stream, scaler, test);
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
    testPlanar(stream);
    testTransitions(stream);
    return 0;
  } catch (std::exception const &exception) {
    std::fprintf(stderr, "failed: %s\n", exception.what());
    return 1;
  }
}
