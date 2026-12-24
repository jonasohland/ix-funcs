#pragma once

/* Written by hand until the generator exists. */

#include <ix/types.h>

typedef struct ix_video_invert_config
{
    ix_video_format format;
} ix_video_invert_config;

typedef struct ix_video_invert_params
{
    uint32_t enabled;
} ix_video_invert_params;
