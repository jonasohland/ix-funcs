#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum ix_status
{
    IX_OK = 0,
    IX_ERR_INVALID_ARGUMENT,
    IX_ERR_OUT_OF_MEMORY,
    IX_ERR_GPU,
    IX_ERR_INTERNAL,
} ix_status;

typedef struct ix_error
{
    char message[256];
} ix_error;

typedef enum ix_location
{
    IX_LOCATION_HOST,
    IX_LOCATION_GPU,
} ix_location;

/* Media */

typedef enum ix_media
{
    IX_MEDIA_VIDEO,
    IX_MEDIA_AUDIO,
    IX_MEDIA_DATA,
} ix_media;

typedef enum ix_pixel
{
    IX_PIXEL_V210,
    IX_PIXEL_V210A,
} ix_pixel;

typedef struct ix_video_format
{
    uint32_t pixel;
    uint32_t width;
    uint32_t height;
    uint32_t strides[2]; /* bytes, the second plane is the alpha channel */
} ix_video_format;

typedef struct ix_video_frame
{
    ix_video_format format;
    void const* planes[2];
} ix_video_frame;

typedef struct ix_video_input
{
    ix_video_frame const* frames; /* the frame at the position */
    uint32_t before;              /* frames[-before] to frames[after] are valid */
    uint32_t after;
    float phase;
} ix_video_input;

typedef struct ix_audio_input
{
    float const* const* channels; /* first sample of the tick */
    uint32_t channel_count;
    uint32_t sample_count;
    uint32_t before;
    uint32_t after;
} ix_audio_input;

typedef struct ix_data_input
{
    uint8_t const* data;
    size_t size;
} ix_data_input;

typedef enum ix_input_state
{
    IX_INPUT_LIVE,
    IX_INPUT_REPEATED,
    IX_INPUT_REPLACED,
    IX_INPUT_SKIPPED,
    IX_INPUT_UNCONNECTED,
} ix_input_state;

typedef struct ix_input
{
    uint32_t media;
    uint32_t state;
    int64_t age_ns;
    union
    {
        ix_video_input video;
        ix_audio_input audio;
        ix_data_input data;
    };
} ix_input;

typedef struct ix_video_output
{
    ix_video_format format;
    void* planes[2];
} ix_video_output;

typedef struct ix_audio_output
{
    float* const* channels;
    uint32_t channel_count;
    uint32_t sample_count;
} ix_audio_output;

typedef struct ix_data_output
{
    uint8_t* data;
    size_t capacity;
    size_t size; /* set by process */
} ix_data_output;

typedef struct ix_output
{
    uint32_t media;
    union
    {
        ix_video_output video;
        ix_audio_output audio;
        ix_data_output data;
    };
} ix_output;

/* Processor */

typedef struct ix_processor ix_processor;
typedef struct ix_stream ix_stream;

typedef struct ix_slot
{
    char const* name;
    uint32_t media;
    uint32_t location;
} ix_slot;

typedef struct ix_tick
{
    uint64_t index;
    uint64_t time; /* TAI, nanoseconds */
} ix_tick;

typedef struct ix_process_info
{
    ix_tick tick;
    void const* params;
    void const* values;
    ix_input const* inputs;
    ix_output* outputs;
    ix_stream* stream; /* null if the processor has no GPU slot */
} ix_process_info;

typedef struct ix_processor_type
{
    char const* name;
    ix_slot const* inputs;
    size_t input_count;
    ix_slot const* outputs;
    size_t output_count;
    size_t config_size;
    size_t params_size;
    size_t values_size;
    size_t status_size;

    ix_status (*create)(void const* config, int32_t gpu, ix_processor** processor, ix_error* error);
    ix_status (*process)(ix_processor* processor, ix_process_info const* info, ix_error* error);
    void (*read_status)(ix_processor* processor, void* status);
    void (*destroy)(ix_processor* processor);
} ix_processor_type;

/* GPU helper */

typedef struct ix_completion
{
    uint32_t finished; /* incremented for each signal */
    uint32_t* wake;    /* then incremented, with a futex wake */
} ix_completion;

ix_status ix_gpu_alloc(int32_t gpu, ix_location location, size_t size, void** memory, ix_error* error);
void ix_gpu_free(int32_t gpu, ix_location location, void* memory);
ix_status ix_gpu_register(int32_t gpu, void* memory, size_t size, ix_error* error);
void ix_gpu_unregister(int32_t gpu, void* memory);

ix_status ix_stream_create(int32_t gpu, ix_stream** stream, ix_error* error);
ix_status ix_stream_copy(ix_stream* stream, void* target, void const* source, size_t size, ix_error* error);
ix_status ix_stream_signal(ix_stream* stream, ix_completion* completion, ix_error* error);
ix_status ix_stream_check(ix_stream* stream, ix_error* error);
void ix_stream_destroy(ix_stream* stream); /* waits for the work */

#ifdef __cplusplus
}
#endif
