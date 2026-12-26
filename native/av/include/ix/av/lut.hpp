#pragma once

#include <cmath>
#include <cstddef>
#include <cstdint>

#include <cuda_runtime.h>

#include <ix/av/color.hpp>
#include <ix/av/v210.hpp>
#include <ix/gpu.hpp>
#include <ix/media.hpp>

namespace ix::av
{
    // A 3D LUT for the RGB values from 0 to 1.
    struct Lut
    {
        // size * size * size entries with red, green, blue and an unused value. Red changes fastest.
        float4 const* entries;
        // At least 2.
        std::uint32_t size;

        static constexpr std::size_t bytes(std::size_t size)
        {
            return size * size * size * sizeof(float4);
        }
    };

    struct LutStep
    {
        std::uint32_t const* input;
        std::uint32_t* output;
        ColorCoding inputCoding;
        ColorCoding outputCoding;
        Lut lut;
        std::uint32_t width;
        // Of a line, including the padding.
        std::uint32_t groups;
    };

    // Applies the LUT to a v210 frame. Both frames have the same layout. The chroma of an output pixel is
    // calculated from the pixel at the same position, without a filter, so a LUT that changes nothing
    // keeps the samples of all colors between 0 and 1.
    void applyLut(Stream& stream,
        Frame<Gpu> const& input,
        ColorCoding const& inputCoding,
        MutableFrame<Gpu> const& output,
        ColorCoding const& outputCoding,
        Lut const& lut);

    // Interpolates between the four corners of a tetrahedron. Values outside of 0 to 1 are limited.
    __host__ __device__ inline Rgb lookUp(Lut const& lut, Rgb const& color)
    {
        struct Axis
        {
            float fraction;
            std::uint32_t step;
        };

        auto position = std::uint32_t{0};
        auto const axis = [&](float value, std::uint32_t step) {
            auto const scaled = fminf(fmaxf(value, 0.0F), 1.0F) * static_cast<float>(lut.size - 1);
            auto const whole = static_cast<std::uint32_t>(scaled);
            auto const index = whole < lut.size - 1 ? whole : lut.size - 2;
            position += index * step;
            return Axis{scaled - static_cast<float>(index), step};
        };
        auto first = axis(color.r, 1);
        auto second = axis(color.g, lut.size);
        auto third = axis(color.b, lut.size * lut.size);

        auto const sort = [](Axis& a, Axis& b) {
            if (a.fraction < b.fraction)
            {
                auto const other = a;
                a = b;
                b = other;
            }
        };
        sort(first, second);
        sort(second, third);
        sort(first, second);

        auto result = Rgb{0, 0, 0};
        auto const add = [&](float weight) {
            auto const entry = lut.entries[position];
            result.r += weight * entry.x;
            result.g += weight * entry.y;
            result.b += weight * entry.z;
        };
        add(1 - first.fraction);
        position += first.step;
        add(first.fraction - second.fraction);
        position += second.step;
        add(second.fraction - third.fraction);
        position += third.step;
        add(third.fraction);
        return result;
    }

    // Calculates one group of the output. Pixels after the width of the frame are 0.
    __host__ __device__ inline void applyLutToGroup(LutStep const& step, std::uint32_t line, std::uint32_t group)
    {
        auto const offset = (std::size_t{line} * step.groups + group) * V210Group::WORDS;
        auto const firstPixel = group * V210Group::PIXELS;
        auto result = V210Group{};
        if (firstPixel < step.width)
        {
            auto const* words = step.input + offset;
            auto const source = unpackV210(words);
            auto const pixels = step.width - firstPixel < V210Group::PIXELS ? step.width - firstPixel : V210Group::PIXELS;
            for (auto pixel = 0U; pixel < pixels; ++pixel)
            {
                auto const chroma = pixel / 2;
                auto cb = static_cast<float>(source.cb[chroma]);
                auto cr = static_cast<float>(source.cr[chroma]);
                if (pixel % 2 == 1 && firstPixel + pixel + 1 < step.width)
                {
                    auto const inGroup = pixel + 1 < V210Group::PIXELS;
                    auto const nextCb = inGroup ? source.cb[chroma + 1] : words[V210Group::WORDS] & 0x3ffU;
                    auto const nextCr = inGroup ? source.cr[chroma + 1] : (words[V210Group::WORDS] >> 20) & 0x3ffU;
                    cb = (cb + static_cast<float>(nextCb)) / 2;
                    cr = (cr + static_cast<float>(nextCr)) / 2;
                }
                auto const rgb = toRgb(step.inputCoding, {static_cast<float>(source.y[pixel]), cb, cr});
                auto const color = toYcbcr(step.outputCoding, lookUp(step.lut, rgb));
                result.y[pixel] = toSample(step.outputCoding, color.y);
                if (pixel % 2 == 0)
                {
                    result.cb[chroma] = toSample(step.outputCoding, color.cb);
                    result.cr[chroma] = toSample(step.outputCoding, color.cr);
                }
            }
        }
        packV210(result, step.output + offset);
    }
}
