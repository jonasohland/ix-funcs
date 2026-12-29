#pragma once

#include <stddef.h>

#include <ix/capi.h>
#include <jpeg_xs_cpu_encoder.native.h>

#ifdef __cplusplus
extern "C" {
#endif

ix_processor_type const *ix_jpeg_xs_cpu_encoder(void);

/* Writes the size of each codestream and the smallest size for the format, in
 * bytes. Fails if the format or the bit rate is not supported. */
ix_status ix_jpeg_xs_cpu_encoder_codestream_size(
    ix_jpeg_xs_cpu_encoder_config const *config, size_t *size, size_t *min_size,
    ix_error *error);

#ifdef __cplusplus
}
#endif
