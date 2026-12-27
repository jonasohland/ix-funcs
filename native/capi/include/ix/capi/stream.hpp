#pragma once

#include <ix/capi.h>
#include <ix/stream.hpp>

namespace ix::capi {
inline ix_stream *wrap(Stream *stream) {
  return reinterpret_cast<ix_stream *>(stream);
}

inline Stream &unwrap(ix_stream *stream) {
  return *reinterpret_cast<Stream *>(stream);
}

inline ix_event *wrap(Event *event) {
  return reinterpret_cast<ix_event *>(event);
}

inline Event &unwrap(ix_event *event) {
  return *reinterpret_cast<Event *>(event);
}
} // namespace ix::capi
