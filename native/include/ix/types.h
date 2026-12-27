#pragma once

/* Plain data that Rust and C++ share. This header has no functions and no
 * handles. */

#include <stddef.h>
#include <stdint.h>

typedef enum ix_location {
  IX_LOCATION_HOST,
  IX_LOCATION_GPU,
} ix_location;

typedef enum ix_media {
  IX_MEDIA_VIDEO,
  IX_MEDIA_AUDIO,
  IX_MEDIA_DATA,
} ix_media;

/* How a frame is stored in memory. */
typedef struct ix_video_layout {
  uint32_t pixel; /* ix_pixel */
  uint32_t width;
  uint32_t height;
  uint32_t strides[2]; /* bytes, the second plane is the alpha channel */
} ix_video_layout;

/* The values of the enums in ix/v1/media.native.h. */
typedef struct ix_video_color {
  uint32_t colorspace; /* ix_colorspace */
  uint32_t transfer;   /* ix_transfer */
  uint32_t range;      /* ix_range */
} ix_video_color;

/* An ix::Event. */
typedef struct ix_event ix_event;

typedef struct ix_video_frame {
  ix_video_layout layout;
  void const *planes[2];
  ix_video_color color;
  /* The copy to the GPU has finished after this event. Null if the memory can
   * be used at once. */
  ix_event *ready;
} ix_video_frame;

typedef enum ix_input_state {
  IX_INPUT_LIVE,
  IX_INPUT_REPEATED,
  IX_INPUT_REPLACED,
  IX_INPUT_SKIPPED,
  IX_INPUT_UNCONNECTED,
} ix_input_state;

typedef struct ix_tick {
  uint64_t index;
  uint64_t time; /* TAI, nanoseconds */
} ix_tick;

/* The rows of a table are an array of the C struct of its message. */
typedef struct ix_table {
  void const *rows;
  uint32_t row_count;
  uint32_t const *changed; /* indexes, can have duplicates. Null if all rows can
                              have changed */
  uint32_t changed_count;
} ix_table;

typedef struct ix_asset {
  void const *info; /* the C struct of the description, or null */
  void const *data; /* null if the slot is empty */
  size_t size;
  uint64_t version; /* changes with each asset in the slot */
} ix_asset;

typedef struct ix_completion {
  uint32_t finished; /* incremented for each signal */
  uint32_t *wake;    /* then incremented, with a futex wake */
} ix_completion;

typedef enum ix_log_level {
  IX_LOG_LEVEL_ERROR,
  IX_LOG_LEVEL_WARN,
  IX_LOG_LEVEL_INFO,
  IX_LOG_LEVEL_DEBUG,
  IX_LOG_LEVEL_TRACE,
} ix_log_level;

typedef enum ix_log_interest {
  IX_LOG_INTEREST_UNKNOWN, /* the site is not registered yet */
  IX_LOG_INTEREST_NEVER,
  IX_LOG_INTEREST_SOMETIMES,
} ix_log_interest;

/* One log statement in the source code. It exists until the process ends. */
typedef struct ix_log_site {
  char const *target;
  char const *file;
  uint32_t line;
  uint32_t level;
  uint32_t interest;    /* atomic, written by the handler */
  void const *callsite; /* belongs to the handler */
} ix_log_site;
