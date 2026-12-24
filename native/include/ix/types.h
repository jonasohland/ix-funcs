#pragma once

/* Plain data that Rust and C++ share. This header has no functions and no handles. */

#include <stdint.h>

typedef enum ix_location
{
    IX_LOCATION_HOST,
    IX_LOCATION_GPU,
} ix_location;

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

typedef enum ix_input_state
{
    IX_INPUT_LIVE,
    IX_INPUT_REPEATED,
    IX_INPUT_REPLACED,
    IX_INPUT_SKIPPED,
    IX_INPUT_UNCONNECTED,
} ix_input_state;

typedef struct ix_tick
{
    uint64_t index;
    uint64_t time; /* TAI, nanoseconds */
} ix_tick;

typedef struct ix_completion
{
    uint32_t finished; /* incremented for each signal */
    uint32_t* wake;    /* then incremented, with a futex wake */
} ix_completion;

typedef enum ix_log_level
{
    IX_LOG_LEVEL_ERROR,
    IX_LOG_LEVEL_WARN,
    IX_LOG_LEVEL_INFO,
    IX_LOG_LEVEL_DEBUG,
    IX_LOG_LEVEL_TRACE,
} ix_log_level;

typedef enum ix_log_interest
{
    IX_LOG_INTEREST_UNKNOWN,   /* the site is not registered yet */
    IX_LOG_INTEREST_NEVER,
    IX_LOG_INTEREST_SOMETIMES,
} ix_log_interest;

/* One log statement in the source code. It exists until the process ends. */
typedef struct ix_log_site
{
    char const* target;
    char const* file;
    uint32_t line;
    uint32_t level;
    uint32_t interest;    /* atomic, written by the handler */
    void const* callsite; /* belongs to the handler */
} ix_log_site;
