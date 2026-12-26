#include "audio_matrix.h"

#include <ix/capi/processor.hpp>

#include "../audio_matrix.hpp"

ix_processor_type const *ix_audio_matrix() {
  static constexpr auto type
      = ix::capi::ProcessorType<AudioMatrix>::make("audio-matrix");
  return &type;
}
