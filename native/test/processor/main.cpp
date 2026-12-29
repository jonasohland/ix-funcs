// Calls processors with tables, assets, audio, data and video through their
// C functions, without a GPU.

#include <cstdio>
#include <exception>

#include "support.hpp"

int useGpuCalls = 0;
int waitForCalls = 0;

namespace ix {
// Replace the functions in ix_gpu, which fail without a GPU.
void useGpu(std::int32_t) { ++useGpuCalls; }

void waitFor(Stream &, Input const &) { ++waitForCalls; }
} // namespace ix

int main() {
  try {
    testTables();
    testAssets();
    testAudio();
    testData();
    testVideo();
    return 0;
  } catch (std::exception const &exception) {
    std::fprintf(stderr, "failed: %s\n", exception.what());
    return 1;
  }
}
