#pragma once

#include <cstddef>
#include <cstdint>
#include <vector>

#include <audio_matrix.native.h>

#include <ix/av/gain.hpp>
#include <ix/processor.hpp>

class AudioMatrix {
public:
  using Config = ix_audio_matrix_config;
  using Params = ix_audio_matrix_params;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_AUDIO, IX_LOCATION_HOST}};
  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_AUDIO, IX_LOCATION_HOST}};
  static constexpr ix::TableSlot tables[]
      = {ix::tableSlot<ix_audio_matrix_crosspoint>("crosspoints"),
         ix::tableSlot<ix_audio_matrix_output>("outputs")};

  explicit AudioMatrix(Config const &config);

  void process(ix::Tick const &tick, Params const &params, Values const &values,
               ix::Tables tables, ix::Inputs in, ix::Outputs out);

private:
  struct Output {
    ix::av::GainRamp gain{1};
    // One for each input.
    std::vector<ix::av::GainRamp> crosspoints;
    // The crosspoints that are not silent. If one of them has a ramp or has
    // changed, the lists are created again in the next tick.
    std::vector<std::size_t> steadyInputs;
    std::vector<float> steadyGains;
    std::vector<std::size_t> rampInputs;
    bool isChanged = true;

    void updateLists(std::uint64_t now);
  };

  void updateGains(Params const &params, ix::Tables const &tables,
                   std::uint64_t now);
  void mix(Output &output, ix::AudioBlock<float const> const &input,
           float *target, std::uint64_t now);

  std::size_t _inputCount;
  std::uint32_t _blockSize;
  std::vector<Output> _outputs;
  ix::av::GainRamp _master{1};
  std::vector<float const *> _sources;
  // The gains begin without a ramp.
  bool _isFirstTick = true;
};
