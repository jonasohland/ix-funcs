#pragma once

#include <ix/av/scaler_kernels.hpp>

namespace ix::av {
#ifdef __x86_64__
extern ScalerKernels const AVX2_KERNELS;
// Needs BW, VL and VNNI.
extern ScalerKernels const AVX512_KERNELS;
#endif
} // namespace ix::av
