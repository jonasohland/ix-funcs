#pragma once

#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <cstdint>

#include <ix/av/color.hpp>
#include <ix/av/host_device.hpp>
#include <ix/av/planar.hpp>
#include <ix/gpu.hpp>
#include <ix/media.hpp>

// Steps that change a planar picture on the GPU. The target of each function
// has no alpha channel and an even width, and can be a part of a larger
// picture. The functions add the work to the stream.
namespace ix::av {
// Throws an exception if the functions cannot draw into the frame.
void checkTarget(MutablePlanarFrame<Gpu> const &target);

void fill(Stream &stream, MutablePlanarFrame<Gpu> const &target,
          Ink const &ink);

// The border is inside of the target. Its thickness is even. It covers the
// complete target if the target is too small.
void drawBorder(Stream &stream, MutablePlanarFrame<Gpu> const &target,
                std::uint32_t thickness, Ink const &ink);

// Converts the matrix and the range, but not the transfer characteristic or the
// gamut. Does nothing if both codings are the same.
void convertColor(Stream &stream, MutablePlanarFrame<Gpu> const &target,
                  ColorCoding const &from, ColorCoding const &to);

// The four rectangles of a border, which do not overlap. Some can be empty.
inline std::array<MutablePlanarFrame<Gpu>, 4>
borderParts(MutablePlanarFrame<Gpu> const &target, std::uint32_t thickness) {
  auto const top = std::min(thickness, target.height);
  auto const bottom = std::min(thickness, target.height - top);
  auto const left = std::min(thickness, target.width);
  auto const right = std::min(thickness, target.width - left);
  auto const inner = target.height - top - bottom;
  return {target.part(0, 0, target.width, top),
          target.part(0, top + inner, target.width, bottom),
          target.part(0, top, left, inner),
          target.part(target.width - right, top, right, inner)};
}

// `amount` is from 0 to 1. fmaf has the same result on the CPU and the GPU.
IX_HOST_DEVICE inline void blend(std::int16_t &sample, float color,
                                 float amount) {
  auto const old = static_cast<float>(sample);
  sample = static_cast<std::int16_t>(fmaf(color - old, amount, old) + 0.5F);
}

IX_HOST_DEVICE inline void fillPair(MutablePlanarFrame<Gpu> const &target,
                                    Ink const &ink, std::uint32_t line,
                                    std::uint32_t pair) {
  auto *const y = target.yLine(line) + std::size_t{pair} * 2;
  blend(y[0], ink.color.y, ink.opacity);
  blend(y[1], ink.color.y, ink.opacity);
  blend(target.cbLine(line)[pair], ink.color.cb, ink.opacity);
  blend(target.crLine(line)[pair], ink.color.cr, ink.opacity);
}

struct ConvertStep {
  MutablePlanarFrame<Gpu> target;
  ColorCoding from;
  ColorCoding to;
};

// Y depends on the chroma of two pairs, so the chroma must still have the old
// coding. The chroma of an odd pixel is the average of its neighbors.
__host__ __device__ inline void
convertLuma(ConvertStep const &step, std::uint32_t line, std::uint32_t pair) {
  auto *const y = step.target.yLine(line) + std::size_t{pair} * 2;
  auto const *const cb = step.target.cbLine(line) + pair;
  auto const *const cr = step.target.crLine(line) + pair;
  auto const next = pair + 1 < step.target.width / 2 ? 1 : 0;
  auto const convert = [&step](std::int16_t &sample, float cb, float cr) {
    auto const color = toYcbcr(
        step.to, toRgb(step.from, {static_cast<float>(sample), cb, cr}));
    sample = static_cast<std::int16_t>(toSample(step.to, color.y));
  };
  convert(y[0], static_cast<float>(cb[0]), static_cast<float>(cr[0]));
  convert(y[1], static_cast<float>(cb[0] + cb[next]) / 2,
          static_cast<float>(cr[0] + cr[next]) / 2);
}

// The new chroma does not depend on Y.
__host__ __device__ inline void
convertChroma(ConvertStep const &step, std::uint32_t line, std::uint32_t pair) {
  auto &cb = step.target.cbLine(line)[pair];
  auto &cr = step.target.crLine(line)[pair];
  auto const color = toYcbcr(
      step.to, toRgb(step.from, {step.from.yZero, static_cast<float>(cb),
                                 static_cast<float>(cr)}));
  cb = static_cast<std::int16_t>(toSample(step.to, color.cb));
  cr = static_cast<std::int16_t>(toSample(step.to, color.cr));
}
} // namespace ix::av
