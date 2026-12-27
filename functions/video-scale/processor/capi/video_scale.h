#pragma once

#include <ix/capi.h>

#ifdef __cplusplus
extern "C" {
#endif

ix_processor_type const *ix_video_scale(void);
ix_processor_type const *ix_video_scale_gpu(void);

#ifdef __cplusplus
}
#endif
