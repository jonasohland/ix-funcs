#pragma once

// For functions that device code and libraries without CUDA use.
#ifdef __CUDACC__
#define IX_HOST_DEVICE __host__ __device__
#else
#define IX_HOST_DEVICE
#endif
