#include <ix/capi.h>
#include <ix/capi/guarded.hpp>
#include <ix/capi/stream.hpp>
#include <ix/gpu.hpp>

using ix::capi::guarded;
using ix::capi::unwrap;
using ix::capi::wrap;

ix_status ix_gpu_alloc(int32_t gpu, ix_location location, size_t size,
                       void **memory, ix_error *error) {
  return guarded(error, IX_ERR_GPU,
                 [&] { *memory = ix::allocate(gpu, location, size); });
}

void ix_gpu_free(int32_t gpu, ix_location location, void *memory) {
  ix::release(gpu, location, memory);
}

ix_status ix_gpu_register(int32_t gpu, void *memory, size_t size,
                          ix_error *error) {
  return guarded(error, IX_ERR_GPU,
                 [&] { ix::registerMemory(gpu, memory, size); });
}

void ix_gpu_unregister(int32_t gpu, void *memory) {
  ix::unregisterMemory(gpu, memory);
}

ix_status ix_event_create(int32_t gpu, ix_event **event, ix_error *error) {
  return guarded(error, IX_ERR_GPU, [&] { *event = wrap(new ix::Event{gpu}); });
}

void ix_event_destroy(ix_event *event) { delete &unwrap(event); }

ix_status ix_stream_create(int32_t gpu, ix_stream **stream, ix_error *error) {
  return guarded(error, IX_ERR_GPU,
                 [&] { *stream = wrap(new ix::Stream{gpu}); });
}

ix_status ix_stream_copy(ix_stream *stream, void *target, void const *source,
                         size_t size, ix_error *error) {
  return guarded(error, IX_ERR_GPU,
                 [&] { unwrap(stream).copy(target, source, size); });
}

ix_status ix_stream_signal(ix_stream *stream, ix_completion *completion,
                           ix_error *error) {
  return guarded(error, IX_ERR_GPU,
                 [&] { unwrap(stream).signal(*completion); });
}

ix_status ix_stream_record(ix_stream *stream, ix_event *event,
                           ix_error *error) {
  return guarded(error, IX_ERR_GPU,
                 [&] { unwrap(stream).record(unwrap(event)); });
}

ix_status ix_stream_wait(ix_stream *stream, ix_event *event, ix_error *error) {
  return guarded(error, IX_ERR_GPU,
                 [&] { unwrap(stream).wait(unwrap(event)); });
}

ix_status ix_stream_check(ix_stream *stream, ix_error *error) {
  return guarded(error, IX_ERR_GPU, [&] { unwrap(stream).check(); });
}

void ix_stream_destroy(ix_stream *stream) { delete &unwrap(stream); }
