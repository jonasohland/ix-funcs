#include <ix/av/gpu_scaler.hpp>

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

__global__ void filterGroupsHorizontally(ScaleStep step, V210Output output,
                                         std::uint32_t lineCount) {
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x;
       i < output.groups * lineCount; i += gridDim.x * blockDim.x) {
    filterHorizontally(step, output, i / output.groups, i % output.groups);
  }
}

__global__ void filterPairsHorizontally(ScaleStep step,
                                        MutablePlanarFrame<Gpu> output) {
  auto const pairCount = output.width / 2;
  for (auto i = blockIdx.x * blockDim.x + threadIdx.x;
       i < pairCount * output.height; i += gridDim.x * blockDim.x) {
    filterHorizontally(step, output, i / pairCount, i % pairCount);
  }
}
} // namespace

GpuFilter::GpuFilter(std::uint32_t maxInputSize, std::uint32_t maxOutputSize)
    : _bank{maxInputSize, maxOutputSize}
    , _host{_bank.maxStarts() * sizeof(std::uint32_t)
            + _bank.maxWeights() * sizeof(std::int16_t)}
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

std::size_t GpuPictureScaler::bufferSize(PictureSize maxInput,
                                         PictureSize maxOutput) {
  return std::size_t{groupsPerLine(maxInput.width)} * ScaleStep::SAMPLES
         * maxOutput.height * sizeof(std::int16_t);
}

GpuPictureScaler::GpuPictureScaler(PictureSize maxInput, PictureSize maxOutput,
                                   GpuMemory const &buffer)
    : _maxInput{maxInput}
    , _maxOutput{maxOutput}
    , _buffer{buffer}
    , _luma{maxInput.width, maxOutput.width}
    , _chroma{(maxInput.width + 1) / 2, maxOutput.width / 2}
    , _vertical{maxInput.height, maxOutput.height} {
  if (buffer.size() < bufferSize(maxInput, maxOutput)) {
    throw std::invalid_argument{"the buffer of the scaler is too small"};
  }
}

void GpuPictureScaler::updateFilters(Stream &stream, PictureSize input,
                                     PictureRegion const &region,
                                     PictureSize output) {
  if (input == _input && region == _region && output == _output) {
    return;
  }
  auto const sources = pictureSources(input, region, output);
  _luma.update(stream, sources.luma);
  _chroma.update(stream, sources.chroma);
  _vertical.update(stream, sources.vertical);
  _firstGroup = sources.luma.first / V210Group::PIXELS;
  _groupCount = sources.luma.last / V210Group::PIXELS + 1 - _firstGroup;
  _input = input;
  _region = region;
  _output = output;
}

ScaleStep GpuPictureScaler::begin(Stream &stream, Frame<Gpu> const &input,
                                  PictureRegion const &region,
                                  SampleLimits limits, PictureSize output) {
  auto const &from = input.layout;
  if (from.pixel != IX_PIXEL_V210) {
    throw std::invalid_argument{"the input is not a v210 frame"};
  }
  if (from.width > _maxInput.width || from.height > _maxInput.height
      || from.strides[0] != groupsPerLine(from.width) * GROUP_BYTES
      || output.width == 0 || output.width % 2 != 0 || output.height == 0
      || output.width > _maxOutput.width || output.height > _maxOutput.height) {
    throw std::invalid_argument{"a frame has a wrong size"};
  }
  updateFilters(stream, {from.width, from.height}, region, output);

  auto const step = ScaleStep{
      static_cast<std::uint32_t const *>(input.planes[0]),
      static_cast<std::int16_t *>(_buffer.data()),
      _vertical.view(),
      _luma.view(),
      _chroma.view(),
      limits,
      static_cast<std::uint32_t>(from.strides[0] / GROUP_BYTES),
  };
  IX_LOG_TRACE("scale {}x{} to {}x{}", from.width, from.height, output.width,
               output.height);
  filterGroupsVertically<<<BLOCKS, THREADS, 0, stream.native()>>>(
      step, _firstGroup, _groupCount, output.height);
  checkCuda(cudaGetLastError(), "launch filterGroupsVertically");
  return step;
}

void GpuPictureScaler::scale(Stream &stream, Frame<Gpu> const &input,
                             PictureRegion const &region, SampleLimits limits,
                             MutableFrame<Gpu> const &output) {
  auto const &to = output.layout;
  if (to.pixel != IX_PIXEL_V210) {
    throw std::invalid_argument{"the output is not a v210 frame"};
  }
  auto const step = begin(stream, input, region, limits, {to.width, to.height});
  filterGroupsHorizontally<<<BLOCKS, THREADS, 0, stream.native()>>>(
      step,
      V210Output{static_cast<std::uint32_t *>(output.planes[0]),
                 static_cast<std::uint32_t>(to.strides[0] / GROUP_BYTES),
                 to.width},
      to.height);
  checkCuda(cudaGetLastError(), "launch filterGroupsHorizontally");
}

void GpuPictureScaler::scale(Stream &stream, Frame<Gpu> const &input,
                             PictureRegion const &region, SampleLimits limits,
                             MutablePlanarFrame<Gpu> const &output) {
  if (output.alpha != nullptr) {
    throw std::invalid_argument{"the output has an alpha channel"};
  }
  auto const step
      = begin(stream, input, region, limits, {output.width, output.height});
  filterPairsHorizontally<<<BLOCKS, THREADS, 0, stream.native()>>>(step,
                                                                   output);
  checkCuda(cudaGetLastError(), "launch filterPairsHorizontally");
}
} // namespace ix::av
