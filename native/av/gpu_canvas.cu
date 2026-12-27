#include <ix/av/gpu_canvas.hpp>

#include <algorithm>
#include <stdexcept>

#include <ix/log.hpp>

namespace ix::av {
namespace {
constexpr auto BLOCKS = 256U;
constexpr auto THREADS = 256U;

__global__ void fillPairs(MutablePlanarFrame<Gpu> target, Ink ink) {
  auto const pairCount = target.width / 2;
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x;
       i < pairCount * target.height; i += gridDim.x * blockDim.x) {
    fillPair(target, ink, i / pairCount, i % pairCount);
  }
}

__global__ void convertAllLuma(ConvertStep step) {
  auto const pairCount = step.target.width / 2;
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x;
       i < pairCount * step.target.height; i += gridDim.x * blockDim.x) {
    convertLuma(step, i / pairCount, i % pairCount);
  }
}

__global__ void convertAllChroma(ConvertStep step) {
  auto const pairCount = step.target.width / 2;
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x;
       i < pairCount * step.target.height; i += gridDim.x * blockDim.x) {
    convertChroma(step, i / pairCount, i % pairCount);
  }
}

// 0 if the target is empty.
std::uint32_t blockCount(MutablePlanarFrame<Gpu> const &target) {
  auto const pairs = target.width / 2 * target.height;
  return std::min(BLOCKS, (pairs + THREADS - 1) / THREADS);
}
} // namespace

void checkTarget(MutablePlanarFrame<Gpu> const &target) {
  if (target.alpha != nullptr || target.width % 2 != 0) {
    throw std::invalid_argument{
        "the target has an alpha channel or an odd width"};
  }
}

void fill(Stream &stream, MutablePlanarFrame<Gpu> const &target,
          Ink const &ink) {
  checkTarget(target);
  auto const blocks = blockCount(target);
  if (blocks == 0 || ink.opacity == 0) {
    return;
  }
  IX_LOG_TRACE("fill {}x{}", target.width, target.height);
  fillPairs<<<blocks, THREADS, 0, stream.native()>>>(target, ink);
  checkCuda(cudaGetLastError(), "launch fillPairs");
}

void drawBorder(Stream &stream, MutablePlanarFrame<Gpu> const &target,
                std::uint32_t thickness, Ink const &ink) {
  checkTarget(target);
  if (thickness % 2 != 0) {
    throw std::invalid_argument{"the thickness of the border is odd"};
  }
  for (auto const &part : borderParts(target, thickness)) {
    fill(stream, part, ink);
  }
}

void convertColor(Stream &stream, MutablePlanarFrame<Gpu> const &target,
                  ColorCoding const &from, ColorCoding const &to) {
  checkTarget(target);
  auto const blocks = blockCount(target);
  if (blocks == 0 || from == to) {
    return;
  }
  auto const step = ConvertStep{target, from, to};
  IX_LOG_TRACE("convert the color of {}x{}", target.width, target.height);
  convertAllLuma<<<blocks, THREADS, 0, stream.native()>>>(step);
  checkCuda(cudaGetLastError(), "launch convertAllLuma");
  convertAllChroma<<<blocks, THREADS, 0, stream.native()>>>(step);
  checkCuda(cudaGetLastError(), "launch convertAllChroma");
}
} // namespace ix::av
