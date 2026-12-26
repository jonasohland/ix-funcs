#include "audio_matrix.hpp"

#include <algorithm>

#include <ix/av/mix.hpp>
#include <ix/log.hpp>

namespace {
constexpr auto SAMPLES_PER_MS = std::uint32_t{48};
static_assert(SAMPLES_PER_MS % ix::AUDIO_GRANULARITY == 0);

void scale(float *samples, ix::av::GainRamp const &gain, std::uint64_t now,
           std::uint32_t count) {
  auto const rampCount = std::min(gain.remaining(now), count);
  if (rampCount > 0) {
    ix::av::scale(samples, gain.slope(now), rampCount);
  }
  if (rampCount < count && gain.target() != 1) {
    ix::av::scale(samples + rampCount, gain.target(), count - rampCount);
  }
}
} // namespace

AudioMatrix::AudioMatrix(Config const &config)
    : _inputCount{config.inputs}
    , _blockSize{config.block_size}
    , _outputs(config.outputs)
    , _sources(config.inputs) {
  for (auto &output : _outputs) {
    output.crosspoints.resize(_inputCount);
    output.steadyInputs.reserve(_inputCount);
    output.steadyGains.reserve(_inputCount);
    output.rampInputs.reserve(_inputCount);
  }
  IX_LOG_INFO("created for {} inputs, {} outputs and blocks of {} samples",
              config.inputs, config.outputs, config.block_size);
}

void AudioMatrix::updateGains(Params const &params, ix::Tables const &tables,
                              std::uint64_t now) {
  auto const length = [&](std::uint32_t milliseconds) {
    return _isFirstTick ? 0 : milliseconds * SAMPLES_PER_MS;
  };
  tables.get<ix_audio_matrix_crosspoint>(0).forEachChanged(
      [&](std::uint32_t index, ix_audio_matrix_crosspoint const &row) {
        auto &output = _outputs[index / _inputCount];
        auto &crosspoint = output.crosspoints[index % _inputCount];
        output.isChanged |= crosspoint.set(row.gain, now, length(row.ramp_ms));
      });
  tables.get<ix_audio_matrix_output>(1).forEachChanged(
      [&](std::uint32_t index, ix_audio_matrix_output const &row) {
        _outputs[index].gain.set(row.mute ? 0 : row.gain, now,
                                 length(row.ramp_ms));
      });
  _master.set(params.mute ? 0 : 1, now, length(params.mute_ramp_ms));
  _isFirstTick = false;
}

void AudioMatrix::Output::updateLists(std::uint64_t now) {
  if (!isChanged && rampInputs.empty()) {
    return;
  }
  isChanged = false;
  steadyInputs.clear();
  steadyGains.clear();
  rampInputs.clear();
  for (auto input = std::size_t{0}; input < crosspoints.size(); ++input) {
    auto const &crosspoint = crosspoints[input];
    if (crosspoint.remaining(now) > 0) {
      rampInputs.push_back(input);
    } else if (crosspoint.target() != 0) {
      steadyInputs.push_back(input);
      steadyGains.push_back(crosspoint.target());
    }
  }
}

void AudioMatrix::mix(Output &output, ix::AudioBlock<float const> const &input,
                      float *target, std::uint64_t now) {
  std::fill_n(target, _blockSize, 0.0F);
  if (_master.isSilent(now) || output.gain.isSilent(now)) {
    return;
  }
  output.updateLists(now);

  auto const steadyCount = output.steadyInputs.size();
  for (auto i = std::size_t{0}; i < steadyCount; ++i) {
    _sources[i] = input.channels[output.steadyInputs[i]];
  }
  ix::av::mix({_sources.data(), steadyCount}, output.steadyGains, target,
              _blockSize);

  for (auto const position : output.rampInputs) {
    auto const &gain = output.crosspoints[position];
    auto const *source = input.channels[position];
    auto const rampCount = std::min(gain.remaining(now), _blockSize);
    ix::av::mix(source, gain.slope(now), target, rampCount);
    if (rampCount < _blockSize && gain.target() != 0) {
      auto const *rest = source + rampCount;
      auto const steadyGain = gain.target();
      ix::av::mix({&rest, 1}, {&steadyGain, 1}, target + rampCount,
                  _blockSize - rampCount);
    }
  }

  scale(target, output.gain, now, _blockSize);
  scale(target, _master, now, _blockSize);
}

void AudioMatrix::process(ix::Tick const &tick, Params const &params,
                          Values const &, ix::Tables tables, ix::Inputs in,
                          ix::Outputs out) {
  auto const now = tick.index * _blockSize;
  updateGains(params, tables, now);
  auto const &input = in[0].audio();
  auto const &output = out[0].audio();
  for (auto position = std::size_t{0}; position < _outputs.size(); ++position) {
    mix(_outputs[position], input, output.channels[position], now);
  }
}
