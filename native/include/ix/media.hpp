#pragma once

#include <cassert>
#include <cstddef>
#include <cstdint>
#include <span>

#include <ix/types.h>
#include <ix/v1/media.native.h>

namespace ix {
using Tick = ix_tick;
using VideoLayout = ix_video_layout;
using VideoColor = ix_video_color;

struct Host {
  static constexpr auto location = IX_LOCATION_HOST;
};

struct Gpu {
  static constexpr auto location = IX_LOCATION_GPU;
};

template <typename Location> struct Frame {
  VideoLayout layout;
  void const *planes[2];
  VideoColor color = {};
};

template <typename Location> struct MutableFrame {
  VideoLayout layout;
  void *planes[2];
  VideoColor color = {};
};

// Declares an input or output of a processor.
struct Slot {
  char const *name;
  ix_media media;
  ix_location location;
};

// The samples of one tick. The memory of each channel starts at a multiple of
// AUDIO_ALIGNMENT bytes, and the number of samples is a multiple of
// AUDIO_GRANULARITY.
template <typename Sample> struct AudioBlock {
  std::span<Sample *const> channels;
  std::uint32_t sampleCount;

  std::span<Sample> channel(std::size_t index) const {
    assert(index < channels.size());
    return {channels[index], sampleCount};
  }
};

inline constexpr std::size_t AUDIO_ALIGNMENT = 64;
inline constexpr std::uint32_t AUDIO_GRANULARITY = 48;

// The coded media of one tick in host memory. It is a copy, so the processor
// can change it.
struct DataInput {
  void *data;
  std::size_t capacity; // the maximum size
  std::size_t size;
};

// Host memory for the coded media of one tick.
struct DataBlock {
  void *data;
  std::size_t capacity;
  // The processor sets it in process, also if the GPU writes the data later.
  // The loop fails if it is 0.
  std::size_t *size;
};

struct Input {
  Slot slot;
  ix_input_state state = IX_INPUT_LIVE;
  std::int64_t ageNs = 0;
  // frames[-before] to frames[after] are valid.
  ix_video_frame const *frames = nullptr;
  std::uint32_t before = 0;
  std::uint32_t after = 0;
  float phase = 0;
  AudioBlock<float const> samples = {};
  DataInput block = {};

  template <typename Location>
  Frame<Location> video(std::int32_t offset = 0) const {
    assert(slot.media == IX_MEDIA_VIDEO && slot.location == Location::location);
    auto const &frame = frames[offset];
    return {frame.layout, {frame.planes[0], frame.planes[1]}, frame.color};
  }

  AudioBlock<float const> const &audio() const {
    assert(slot.media == IX_MEDIA_AUDIO);
    return samples;
  }

  DataInput const &data() const {
    assert(slot.media == IX_MEDIA_DATA);
    return block;
  }
};

struct Output {
  Slot slot;
  VideoLayout layout = {};
  void *planes[2] = {};
  VideoColor color = {};
  AudioBlock<float> samples = {};
  DataBlock block = {};

  template <typename Location> MutableFrame<Location> video() const {
    assert(slot.media == IX_MEDIA_VIDEO && slot.location == Location::location);
    return {layout, {planes[0], planes[1]}, color};
  }

  AudioBlock<float> const &audio() const {
    assert(slot.media == IX_MEDIA_AUDIO);
    return samples;
  }

  DataBlock const &data() const {
    assert(slot.media == IX_MEDIA_DATA);
    return block;
  }
};

using Inputs = std::span<Input const>;
using Outputs = std::span<Output const>;
} // namespace ix
