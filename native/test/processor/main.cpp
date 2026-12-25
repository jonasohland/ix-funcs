// Calls processors with tables and assets through their C functions, without a GPU.

#include <cstdio>
#include <exception>

#include "support.hpp"

namespace ix
{
    // Replaces the function in ix_gpu, which fails without a GPU.
    void useGpu(std::int32_t)
    {}
}

int main()
{
    try
    {
        testTables();
        testAssets();
        return 0;
    }
    catch (std::exception const& exception)
    {
        std::fprintf(stderr, "failed: %s\n", exception.what());
        return 1;
    }
}
