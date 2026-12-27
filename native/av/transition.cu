#include <stdexcept>

#include <ix/av/transition.hpp>
#include <ix/log.hpp>

namespace ix::av {
namespace {
constexpr auto BLOCKS = 256;
constexpr auto THREADS = 256;

__global__ void mixAllWords(std::uint32_t const *from, std::uint32_t const *to,
                            std::uint32_t amount, std::uint32_t *output,
                            std::uint32_t count) {
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x; i < count;
       i += gridDim.x * blockDim.x) {
    output[i] = mixWords(from[i], to[i], amount);
  }
}

__global__ void wipeGroups(WipeStep step, std::uint32_t count) {
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x; i < count;
       i += gridDim.x * blockDim.x) {
    wipeGroup(step, i / step.groups, i % step.groups);
  }
}

bool sameLayout(VideoLayout const &a, VideoLayout const &b) {
  return a.pixel == b.pixel && a.width == b.width && a.height == b.height
         && a.strides[0] == b.strides[0];
}

void check(VideoLayout const &from, VideoLayout const &to,
           VideoLayout const &output, std::uint32_t amount) {
  if (from.pixel != IX_PIXEL_V210 || !sameLayout(from, to)
      || !sameLayout(from, output)) {
    throw std::invalid_argument{
        "the frames are not v210 frames with the same layout"};
  }
  if (amount > TRANSITION_END) {
    throw std::invalid_argument{"the amount of the transition is too large"};
  }
}

std::uint32_t const *words(Frame<Gpu> const &frame) {
  return static_cast<std::uint32_t const *>(frame.planes[0]);
}

void wipe(Stream &stream, Frame<Gpu> const &from, Frame<Gpu> const &to,
          std::uint32_t column, std::uint32_t line,
          MutableFrame<Gpu> const &output) {
  auto const groups
      = from.layout.strides[0]
        / static_cast<std::uint32_t>(V210Group::WORDS * sizeof(std::uint32_t));
  auto const step = WipeStep{
      words(from), words(to), static_cast<std::uint32_t *>(output.planes[0]),
      column,      line,      groups};
  IX_LOG_TRACE("wipe to the column {} and the line {}", column, line);
  wipeGroups<<<BLOCKS, THREADS, 0, stream.native()>>>(
      step, groups * from.layout.height);
  checkCuda(cudaGetLastError(), "launch wipeGroups");
}
} // namespace

void mix(Stream &stream, Frame<Gpu> const &from, Frame<Gpu> const &to,
         std::uint32_t amount, MutableFrame<Gpu> const &output) {
  check(from.layout, to.layout, output.layout, amount);
  auto const count = static_cast<std::uint32_t>(
      std::size_t{from.layout.strides[0]} * from.layout.height
      / sizeof(std::uint32_t));
  IX_LOG_TRACE("mix {} words with the amount {}", count, amount);
  mixAllWords<<<BLOCKS, THREADS, 0, stream.native()>>>(
      words(from), words(to), amount,
      static_cast<std::uint32_t *>(output.planes[0]), count);
  checkCuda(cudaGetLastError(), "launch mixAllWords");
}

void wipeRight(Stream &stream, Frame<Gpu> const &from, Frame<Gpu> const &to,
               std::uint32_t amount, MutableFrame<Gpu> const &output) {
  auto const &layout = from.layout;
  check(layout, to.layout, output.layout, amount);
  wipe(stream, from, to, wipePosition(layout.width, amount, 2), layout.height,
       output);
}

void wipeDown(Stream &stream, Frame<Gpu> const &from, Frame<Gpu> const &to,
              std::uint32_t amount, MutableFrame<Gpu> const &output) {
  auto const &layout = from.layout;
  check(layout, to.layout, output.layout, amount);
  // The padding of the lines is also copied.
  wipe(stream, from, to, UINT32_MAX, wipePosition(layout.height, amount, 1),
       output);
}
} // namespace ix::av
