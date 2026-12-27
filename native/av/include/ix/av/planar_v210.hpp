#pragma once

#include <cstdint>

#include <ix/av/planar.hpp>
#include <ix/av/v210_kernels.hpp>
#include <ix/media.hpp>

namespace ix::av {
// Conversions on the host between v210 or v210a and planar pictures.
//
// The planar frame has the width of the v210 frame and can be a part of its
// lines, which starts at `firstLine`. A processor can then convert and process
// a few lines at a time, so that they stay in the cache.

// The alpha channel is opaque if only the planar frame has one. Throws an
// exception if only the v210 frame has one.
void unpack(V210Kernels const &kernels, Frame<Host> const &input,
            std::uint32_t firstLine, MutablePlanarFrame<Host> const &output);

// Both frames have an alpha channel, or none of them. Samples after the width
// are 0.
void pack(V210Kernels const &kernels, PlanarFrame<Host> const &input,
          MutableFrame<Host> const &output, std::uint32_t firstLine);

// Packs one line without alpha. `strideWords` is the length of the line in the
// v210 frame.
void packLine(V210Kernels const &kernels, std::int16_t const *y,
              std::int16_t const *cb, std::int16_t const *cr,
              std::uint32_t width, std::uint32_t *words,
              std::uint32_t strideWords);
} // namespace ix::av
