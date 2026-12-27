#include "video_mixer.hpp"

#include <ix/av/copy.hpp>
#include <ix/av/transition.hpp>
#include <ix/log.hpp>

VideoMixer::VideoMixer(Config const &config) {
  IX_LOG_INFO("created for {}x{} v210", config.format.width,
              config.format.height);
}

void VideoMixer::logBlackInputs(ix::Inputs in) {
  for (auto i = std::size_t{0}; i < in.size(); ++i) {
    auto const state = in[i].state;
    if (state == IX_INPUT_SKIPPED) {
      continue;
    }
    auto const isBlack
        = state == IX_INPUT_REPLACED || state == IX_INPUT_UNCONNECTED;
    if (isBlack && !_isBlack[i]) {
      IX_LOG_WARN("{} is used but has no picture, it is black", inputs[i].name);
    } else if (!isBlack && _isBlack[i]) {
      IX_LOG_INFO("{} has a picture again", inputs[i].name);
    }
    _isBlack[i] = isBlack;
  }
}

void VideoMixer::process(ix::Tick const &, Params const &params,
                         Values const &values, ix::Inputs in, ix::Outputs out,
                         ix::Stream &stream) {
  logBlackInputs(in);

  auto const from = in[values.from].video<ix::Gpu>();
  auto const program = out[0].video<ix::Gpu>();
  if (values.amount == 0) {
    ix::av::copy(stream, from, program);
  } else {
    auto const to = in[values.to].video<ix::Gpu>();
    switch (params.transition.kind) {
    case IX_VIDEO_MIXER_TRANSITION_KIND_WIPE_RIGHT:
      ix::av::wipeRight(stream, from, to, values.amount, program);
      break;
    case IX_VIDEO_MIXER_TRANSITION_KIND_WIPE_DOWN:
      ix::av::wipeDown(stream, from, to, values.amount, program);
      break;
    default:
      ix::av::mix(stream, from, to, values.amount, program);
    }
  }

  ix::av::copy(stream,
               in[params.preview - IX_VIDEO_MIXER_INPUT_A].video<ix::Gpu>(),
               out[1].video<ix::Gpu>());
}
