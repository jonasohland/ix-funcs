// Runs steps on the first GPU. Returns 77 if there is none.

#include <cstdio>
#include <exception>
#include <stdexcept>
#include <vector>

#include <ix/av/gpu_scaler.hpp>

#include "../scaler_cases.hpp"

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
    return 0;
  } catch (std::exception const &exception) {
    std::fprintf(stderr, "failed: %s\n", exception.what());
    return 1;
  }
}
