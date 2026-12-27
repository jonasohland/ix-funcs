// Calls processors with tables, assets, audio and video through their C
// functions, without a GPU.

#include <cstdio>
#include <exception>

#include "support.hpp"

int useGpuCalls = 0;

namespace ix {
// Replaces the function in ix_gpu, which fails without a GPU.
void useGpu(std::int32_t) { ++useGpuCalls; }
} // namespace ix

int main() {
  try {
    testTables();
    testAssets();
    testAudio();
    testVideo();
    return 0;
  } catch (std::exception const &exception) {
    std::fprintf(stderr, "failed: %s\n", exception.what());
    return 1;
  }
}
