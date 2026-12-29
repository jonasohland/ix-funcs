#pragma once

/* The functions between Rust and C++. Only code in capi directories includes
 * this header. */

#include <stddef.h>
#include <stdint.h>

#include <ix/types.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum ix_status {
  IX_OK = 0,
  IX_ERR_INVALID_ARGUMENT,
  IX_ERR_OUT_OF_MEMORY,
  IX_ERR_GPU,
  IX_ERR_INTERNAL,
  /* Only from finish. An input could not be used, for example a damaged
   * codestream. The outputs are not valid, and the loop continues. */
  IX_ERR_INVALID_INPUT,
} ix_status;

typedef struct ix_error {
  char message[256];
} ix_error;

/* Media */

typedef struct ix_video_input {
  ix_video_frame const *frames; /* the frame at the position */
  uint32_t before;              /* frames[-before] to frames[after] are valid */
  uint32_t after;
  float phase;
} ix_video_input;

typedef struct ix_audio_input {
  /* First sample of the tick. The address of each channel is a multiple of 64
   * bytes. */
  float const *const *channels;
  uint32_t channel_count;
  uint32_t sample_count; /* a multiple of 48 */
  uint32_t before;
  uint32_t after;
} ix_audio_input;

typedef struct ix_data_input {
  uint8_t *data;   /* a copy, which the processor can change */
  size_t capacity; /* the maximum size */
  size_t size;
} ix_data_input;

typedef struct ix_input {
  uint32_t media;
  uint32_t state;
  int64_t age_ns;
  union {
    ix_video_input video;
    ix_audio_input audio;
    ix_data_input data;
  };
} ix_input;

typedef struct ix_video_output {
  ix_video_layout layout;
  void *planes[2];
  ix_video_color color; /* of the output format */
} ix_video_output;

typedef struct ix_audio_output {
  float *const *channels; /* aligned as in ix_audio_input */
  uint32_t channel_count;
  uint32_t sample_count;
} ix_audio_output;

typedef struct ix_data_output {
  uint8_t *data;
  size_t capacity;
  size_t size; /* set by process */
} ix_data_output;

typedef struct ix_output {
  uint32_t media;
  union {
    ix_video_output video;
    ix_audio_output audio;
    ix_data_output data;
  };
} ix_output;

/* Processor */

typedef struct ix_processor ix_processor;
typedef struct ix_stream ix_stream;

typedef struct ix_slot {
  char const *name;
  uint32_t media;
  uint32_t location;
} ix_slot;

typedef struct ix_table_slot {
  char const *name;
  size_t row_size;
} ix_table_slot;

typedef struct ix_asset_slot {
  char const *name;
  uint32_t location;
  size_t info_size;   /* 0 if the assets have no description */
  size_t object_size; /* 0 if the assets are raw data */
} ix_asset_slot;

typedef struct ix_process_info {
  ix_tick tick;
  void const *params;
  void const *values;
  ix_input const *inputs;
  ix_output *outputs;
  ix_table const *tables;
  uint64_t tables_version; /* of the last update */
  ix_asset const *assets;
  ix_stream *stream; /* null if the processor has no GPU slot */
} ix_process_info;

typedef struct ix_processor_type {
  char const *name;
  ix_slot const *inputs;
  size_t input_count;
  ix_slot const *outputs;
  size_t output_count;
  ix_table_slot const *tables;
  size_t table_count;
  ix_asset_slot const *assets;
  size_t asset_count;
  size_t config_size;
  size_t params_size;
  size_t values_size;
  size_t status_size;

  /* The argument gpu is not used if the processor has no GPU slot. */
  ix_status (*create)(void const *config, int32_t gpu, ix_processor **processor,
                      ix_error *error);
  ix_status (*process)(ix_processor *processor, ix_process_info const *info,
                       ix_error *error);
  /* Called after the work of the last process has finished and before the
   * outputs are committed. Does not block. Can be null. */
  ix_status (*finish)(ix_processor *processor, ix_error *error);
  void (*read_status)(ix_processor *processor, void *status);
  void (*destroy)(ix_processor *processor);
} ix_processor_type;

/* GPU helper, in the library ix_capi_gpu */

ix_status ix_gpu_alloc(int32_t gpu, ix_location location, size_t size,
                       void **memory, ix_error *error);
void ix_gpu_free(int32_t gpu, ix_location location, void *memory);
ix_status ix_gpu_register(int32_t gpu, void *memory, size_t size,
                          ix_error *error);
void ix_gpu_unregister(int32_t gpu, void *memory);

ix_status ix_event_create(int32_t gpu, ix_event **event, ix_error *error);
void ix_event_destroy(ix_event *event);

ix_status ix_stream_create(int32_t gpu, ix_stream **stream, ix_error *error);
ix_status ix_stream_copy(ix_stream *stream, void *target, void const *source,
                         size_t size, ix_error *error);
ix_status ix_stream_signal(ix_stream *stream, ix_completion *completion,
                           ix_error *error);
ix_status ix_stream_record(ix_stream *stream, ix_event *event, ix_error *error);
/* Later work in the stream starts after the event. Does not block. */
ix_status ix_stream_wait(ix_stream *stream, ix_event *event, ix_error *error);
ix_status ix_stream_check(ix_stream *stream, ix_error *error);
void ix_stream_destroy(ix_stream *stream); /* waits for the work */

/* Log */

typedef struct ix_log_handler {
  void (*register_site)(ix_log_site *site);
  void (*write)(ix_log_site const *site, char const *message, size_t length);
} ix_log_handler;

/* The first call sets the handler, and later calls have no effect. The handler
 * can be called from any thread. */
void ix_log_set_handler(ix_log_handler const *handler);

#ifdef __cplusplus
}
#endif
