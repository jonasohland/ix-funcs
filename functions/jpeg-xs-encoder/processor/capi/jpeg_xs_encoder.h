#pragma once

#include <stddef.h>

#include <ix/capi.h>
#include <jpeg_xs_encoder.native.h>

#ifdef __cplusplus
extern "C" {
#endif

ix_processor_type const *ix_jpeg_xs_encoder(void);

/* Writes the size of each codestream and the largest size for the format, in
 * bytes. Fails if JPEG XS does not support the format. Does not use CUDA. */
ix_status
ix_jpeg_xs_encoder_codestream_size(ix_jpeg_xs_encoder_config const *config,
                                   size_t *size, size_t *max_size,
                                   ix_error *error);

#ifdef __cplusplus
}
#endif
