#pragma once

#include <cstdint>
#include <span>

#include <ix/av/gain.hpp>

// The inner loops for audio. The count is a multiple of 48 samples, and all
// addresses of samples are multiples of 64 bytes. The output does not overlap
// with an input.
namespace ix::av {
// Adds the inputs, each multiplied by its gain, to the output.
void mix(std::span<float const *const> inputs, std::span<float const> gains,
         float *output, std::uint32_t count);

void mix(float const *input, GainSlope gain, float *output,
         std::uint32_t count);

void scale(float *samples, float gain, std::uint32_t count);

void scale(float *samples, GainSlope gain, std::uint32_t count);
} // namespace ix::av
