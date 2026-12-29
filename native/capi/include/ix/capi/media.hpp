#pragma once

#include <array>
#include <cstddef>
#include <utility>

#include <ix/capi.h>
#include <ix/media.hpp>

namespace ix::capi {
inline Input fromC(Slot const &slot, ix_input const &input) {
  auto result = Input{
      .slot = slot,
      .state = static_cast<ix_input_state>(input.state),
      .ageNs = input.age_ns,
  };
  if (slot.media == IX_MEDIA_AUDIO) {
    auto const &audio = input.audio;
    result.samples
        = {{audio.channels, audio.channel_count}, audio.sample_count};
  } else if (slot.media == IX_MEDIA_DATA) {
    result.block = {.data = input.data.data,
                    .capacity = input.data.capacity,
                    .size = input.data.size};
  } else {
    result.frames = input.video.frames;
    result.before = input.video.before;
    result.after = input.video.after;
    result.phase = input.video.phase;
  }
  return result;
}

inline Output fromC(Slot const &slot, ix_output &output) {
  auto result = Output{.slot = slot};
  if (slot.media == IX_MEDIA_AUDIO) {
    auto const &audio = output.audio;
    result.samples
        = {{audio.channels, audio.channel_count}, audio.sample_count};
  } else if (slot.media == IX_MEDIA_DATA) {
    result.block = {.data = output.data.data,
                    .capacity = output.data.capacity,
                    .size = &output.data.size};
  } else {
    result.layout = output.video.layout;
    result.planes[0] = output.video.planes[0];
    result.planes[1] = output.video.planes[1];
    result.color = output.video.color;
  }
  return result;
}

// The array of media has one element for each slot.
template <typename Media, std::size_t N>
auto fromC(Slot const (&slots)[N], Media *media) {
  return [&]<std::size_t... I>(std::index_sequence<I...>) {
    return std::array{fromC(slots[I], media[I])...};
  }(std::make_index_sequence<N>{});
}
} // namespace ix::capi
