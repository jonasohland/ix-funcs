#pragma once

#include <cstdint>

#include <cuda_runtime.h>

namespace ix::av
{
    // Six pixels in 4:2:2, which v210 stores in four words. Each word has three 10-bit samples.
    struct V210Group
    {
        static constexpr std::uint32_t PIXELS = 6;
        static constexpr std::uint32_t WORDS = 4;

        std::uint32_t y[PIXELS];
        // At the position of the pixels 0, 2 and 4.
        std::uint32_t cb[PIXELS / 2];
        std::uint32_t cr[PIXELS / 2];
    };

    __host__ __device__ inline V210Group unpackV210(std::uint32_t const* words)
    {
        auto const sample = [words](std::uint32_t word, std::uint32_t position) {
            return (words[word] >> (10 * position)) & 0x3ffU;
        };
        return {
            {sample(0, 1), sample(1, 0), sample(1, 2), sample(2, 1), sample(3, 0), sample(3, 2)},
            {sample(0, 0), sample(1, 1), sample(2, 2)},
            {sample(0, 2), sample(2, 0), sample(3, 1)},
        };
    }

    // The samples must not be above 1023.
    __host__ __device__ inline void packV210(V210Group const& group, std::uint32_t* words)
    {
        auto const word = [](std::uint32_t a, std::uint32_t b, std::uint32_t c) { return a | (b << 10) | (c << 20); };
        words[0] = word(group.cb[0], group.y[0], group.cr[0]);
        words[1] = word(group.y[1], group.cb[1], group.y[2]);
        words[2] = word(group.cr[1], group.y[3], group.cb[2]);
        words[3] = word(group.y[4], group.cr[2], group.y[5]);
    }
}
