#pragma once

#include <ix/api.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Written by hand until the generator exists. */
typedef struct ix_video_invert_config
{
    ix_video_format format;
} ix_video_invert_config;

typedef struct ix_video_invert_params
{
    uint32_t enabled;
} ix_video_invert_params;

ix_processor_type const* ix_video_invert(void);

#ifdef __cplusplus
}
#endif
