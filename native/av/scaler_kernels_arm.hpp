#pragma once

#include <ix/av/scaler_kernels.hpp>

namespace ix::av {
#ifdef __aarch64__
// All 64-bit ARM CPUs have NEON.
extern ScalerKernels const NEON_KERNELS;
#endif
} // namespace ix::av
