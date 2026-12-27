#pragma once

#include <ix/av/v210_kernels.hpp>

namespace ix::av {
#ifdef __x86_64__
extern V210Kernels const AVX2_V210_KERNELS;
#endif
} // namespace ix::av
