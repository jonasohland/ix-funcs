#include <ix/av/gpu_scaler.hpp>

#include <cassert>
#include <cstring>
#include <stdexcept>

#include <ix/log.hpp>

namespace ix::av {
namespace {
constexpr auto BLOCKS = 256;
constexpr auto THREADS = 256;
constexpr auto GROUP_BYTES = V210Group::WORDS * sizeof(std::uint32_t);

// A v210 line has 128 bytes for each started block of 48 pixels.
std::uint32_t groupsPerLine(std::uint32_t width) {
  return (width + 47) / 48 * 8;
}

__global__ void filterGroupsVertically(ScaleStep step, std::uint32_t firstGroup,
                                       std::uint32_t groupCount,
                                       std::uint32_t lineCount) {
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x;
       i < groupCount * lineCount; i += gridDim.x * blockDim.x) {
    filterVertically(step, i / groupCount, firstGroup + i % groupCount);
  }
}

__global__ void filterGroupsHorizontally(ScaleStep step,
                                         std::uint32_t lineCount) {
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x;
       i < step.outputGroups * lineCount; i += gridDim.x * blockDim.x) {
    filterHorizontally(step, i / step.outputGroups, i % step.outputGroups);
  }
}
} // namespace

GpuFilter::GpuFilter(std::uint32_t maxInputSize, std::uint32_t outputSize)
    : _bank{maxInputSize, outputSize}
    , _host{weightsOffset() + _bank.maxWeights() * sizeof(std::int16_t)}
    , _gpu{_host.size()} {}

void GpuFilter::update(Stream &stream, FilterSource const &source) {
  _bank.update(source);
  auto const starts = _bank.starts();
  auto const weights = _bank.weights();
  auto *const host = static_cast<std::byte *>(_host.data());
  std::memcpy(host, starts.data(), starts.size_bytes());
  std::memcpy(host + weightsOffset(), weights.data(), weights.size_bytes());
  stream.copy(_gpu.data(), host, weightsOffset() + weights.size_bytes());
}

FilterView GpuFilter::view() const {
  auto const *const data = static_cast<std::byte const *>(_gpu.data());
  return {reinterpret_cast<std::uint32_t const *>(data),
          reinterpret_cast<std::int16_t const *>(data + weightsOffset()),
          _bank.taps(), _bank.paddedTaps()};
}

GpuPictureScaler::GpuPictureScaler(PictureSize maxInput, PictureSize output,
                                   SampleLimits limits)
    : _maxInput{maxInput}
    , _size{output}
    , _limits{limits}
    , _luma{maxInput.width, output.width}
    , _chroma{(maxInput.width + 1) / 2, output.width / 2}
    , _vertical{maxInput.height, output.height}
    , _filtered{std::size_t{groupsPerLine(maxInput.width)} * ScaleStep::SAMPLES
                * output.height * sizeof(std::int16_t)} {
  assert(output.width % 2 == 0);
}

void GpuPictureScaler::setSource(Stream &stream, PictureSize input,
                                 PictureRegion const &region) {
  if (input == _input && region == _region) {
    return;
  }
  auto const sources = pictureSources(input, region, _size);
  _luma.update(stream, sources.luma);
  _chroma.update(stream, sources.chroma);
  _vertical.update(stream, sources.vertical);
  _firstGroup = sources.luma.first / V210Group::PIXELS;
  _groupCount = sources.luma.last / V210Group::PIXELS + 1 - _firstGroup;
  _input = input;
  _region = region;
}

void GpuPictureScaler::scale(Stream &stream, Frame<Gpu> const &input,
                             PictureRegion const &region,
                             MutableFrame<Gpu> const &output) {
  auto const &from = input.layout;
  auto const &to = output.layout;
  if (from.pixel != IX_PIXEL_V210 || to.pixel != IX_PIXEL_V210) {
    throw std::invalid_argument{"the frames are not v210 frames"};
  }
  if (from.width > _maxInput.width || from.height > _maxInput.height
      || from.strides[0] != groupsPerLine(from.width) * GROUP_BYTES
      || to.width != _size.width || to.height != _size.height) {
    throw std::invalid_argument{"a frame has a wrong size"};
  }
  setSource(stream, {from.width, from.height}, region);

  auto const step = ScaleStep{
      static_cast<std::uint32_t const *>(input.planes[0]),
      static_cast<std::int16_t *>(_filtered.data()),
      static_cast<std::uint32_t *>(output.planes[0]),
      _vertical.view(),
      _luma.view(),
      _chroma.view(),
      _limits,
      static_cast<std::uint32_t>(from.strides[0] / GROUP_BYTES),
      static_cast<std::uint32_t>(to.strides[0] / GROUP_BYTES),
      _size.width,
  };
  IX_LOG_TRACE("scale {}x{} to {}x{}", from.width, from.height, to.width,
               to.height);
  filterGroupsVertically<<<BLOCKS, THREADS, 0, stream.native()>>>(
      step, _firstGroup, _groupCount, _size.height);
  checkCuda(cudaGetLastError(), "launch filterGroupsVertically");
  filterGroupsHorizontally<<<BLOCKS, THREADS, 0, stream.native()>>>(
      step, _size.height);
  checkCuda(cudaGetLastError(), "launch filterGroupsHorizontally");
}
} // namespace ix::av
