#include <algorithm>

#include "support.hpp"

extern int useGpuCalls;

namespace {
// Exchanges the two channels.
class Swap {
public:
  using Config = ix::None;
  using Params = ix::None;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_AUDIO, IX_LOCATION_HOST}};
  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_AUDIO, IX_LOCATION_HOST}};

  explicit Swap(Config const &) {}

  void process(ix::Tick const &, Params const &, Values const &, ix::Inputs in,
               ix::Outputs out) {
    auto const &input = in[0].audio();
    auto const &output = out[0].audio();
    std::ranges::copy(input.channel(0), output.channel(1).begin());
    std::ranges::copy(input.channel(1), output.channel(0).begin());
  }
};

// Has the argument for a stream, but no slot on the GPU.
class Wrong : public Swap {
public:
  using Swap::Swap;

  void process(ix::Tick const &, Params const &, Values const &, ix::Inputs,
               ix::Outputs, ix::Stream &) {}
};

static_assert(ix::Processor<Swap>);
static_assert(!ix::Processor<Wrong>);
static_assert(ix::USES_GPU<Plain> && !ix::USES_GPU<Swap>);
} // namespace

void testAudio() {
  float const left[] = {1, 2}, right[] = {3, 4};
  float first[2] = {}, second[2] = {};
  float const *const sources[] = {left, right};
  float *const targets[] = {first, second};
  auto input = ix_input{};
  input.media = IX_MEDIA_AUDIO;
  input.audio = {.channels = sources,
                 .channel_count = 2,
                 .sample_count = 2,
                 .before = 0,
                 .after = 0};
  auto output = ix_output{};
  output.media = IX_MEDIA_AUDIO;
  output.audio = {.channels = targets, .channel_count = 2, .sample_count = 2};

  auto const calls = useGpuCalls;
  auto instance = Instance<Swap>{};
  check(instance.type.inputs[0].media == IX_MEDIA_AUDIO, "media of the slot");
  instance.info.inputs = &input;
  instance.info.outputs = &output;
  instance.info.stream = nullptr;
  check(instance.process() == IX_OK, "process with audio");
  check(std::ranges::equal(first, right) && std::ranges::equal(second, left),
        "samples of the output");
  check(useGpuCalls == calls, "no use of the GPU");
}
