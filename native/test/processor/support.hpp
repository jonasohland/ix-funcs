#pragma once

#include <cstddef>
#include <cstdint>
#include <stdexcept>

#include <ix/capi/processor.hpp>

inline void check(bool condition, char const *what) {
  if (!condition) {
    throw std::runtime_error{what};
  }
}

struct Gain {
  float gain;
  std::uint32_t mute;
};

class Plain {
public:
  using Config = ix::None;
  using Params = ix::None;
  using Values = ix::None;
  using Status = ix::None;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};

  explicit Plain(Config const &) {}

  void process(ix::Tick const &, Params const &, Values const &, ix::Inputs,
               ix::Outputs, ix::Stream &) {}
};

// Calls a processor through its C functions.
template <typename T> class Instance {
public:
  static constexpr auto type = ix::capi::ProcessorType<T>::make("test");

  ix_process_info info = {};
  ix_error error = {};

  Instance() {
    info.inputs = &_input;
    info.outputs = &_output;
    info.stream = reinterpret_cast<ix_stream *>(&_stream);
    check(type.create(nullptr, 0, &_processor, &error) == IX_OK, "create");
  }

  Instance(Instance const &) = delete;
  Instance &operator=(Instance const &) = delete;

  ~Instance() { type.destroy(_processor); }

  ix_status process() { return type.process(_processor, &info, &error); }

  ix_status finish() { return type.finish(_processor, &error); }

private:
  ix_input _input = {};
  ix_output _output = {};
  // The processors do not use the stream.
  std::byte _stream = {};
  ix_processor *_processor = nullptr;
};

void testTables();
void testAssets();
void testAudio();
void testData();
void testVideo();
