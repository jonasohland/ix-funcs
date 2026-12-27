#pragma once

#include <ix/av/v210_kernels.hpp>

namespace ix::av {
#ifdef __aarch64__
// All 64-bit ARM CPUs have NEON.
extern V210Kernels const NEON_V210_KERNELS;
#endif
} // namespace ix::av
