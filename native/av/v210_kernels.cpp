#include <ix/av/v210_kernels.hpp>

#include <algorithm>
#include <cstddef>
#include <vector>

#include <ix/av/v210.hpp>

#include "v210_kernels_arm.hpp"
#include "v210_kernels_x86.hpp"

namespace ix::av {
namespace {
void unpack(std::uint32_t const *words, std::uint32_t groups, std::int16_t *y,
            std::int16_t *cb, std::int16_t *cr) {
  for (auto i = std::uint32_t{0}; i < groups; ++i) {
    auto const group = unpackV210(words + std::size_t{i} * V210Group::WORDS);
    y = std::ranges::copy(group.y, y).out;
    cb = std::ranges::copy(group.cb, cb).out;
    cr = std::ranges::copy(group.cr, cr).out;
  }
}

void pack(std::int16_t const *y, std::int16_t const *cb, std::int16_t const *cr,
          std::uint32_t groups, std::uint32_t *words) {
  for (auto i = std::uint32_t{0}; i < groups; ++i) {
    auto group = V210Group{};
    y = std::ranges::copy_n(y, V210Group::PIXELS, group.y).in;
    cb = std::ranges::copy_n(cb, V210Group::PIXELS / 2, group.cb).in;
    cr = std::ranges::copy_n(cr, V210Group::PIXELS / 2, group.cr).in;
    packV210(group, words + std::size_t{i} * V210Group::WORDS);
  }
}

void unpackAlpha(std::uint32_t const *words, std::uint32_t count,
                 std::int16_t *alpha) {
  for (auto i = std::uint32_t{0}; i < count; ++i) {
    unpackV210Alpha(words[i], alpha + std::size_t{i} * V210Alpha::PIXELS);
  }
}

void packAlpha(std::int16_t const *alpha, std::uint32_t count,
               std::uint32_t *words) {
  for (auto i = std::uint32_t{0}; i < count; ++i) {
    words[i] = packV210Alpha(alpha + std::size_t{i} * V210Alpha::PIXELS);
  }
}

std::vector<V210Kernels> supportedKernels() {
  auto kernels = std::vector<V210Kernels>{};
#ifdef __x86_64__
  if (__builtin_cpu_supports("avx2")) {
    kernels.push_back(AVX2_V210_KERNELS);
  }
#endif
#ifdef __aarch64__
  kernels.push_back(NEON_V210_KERNELS);
#endif
  kernels.push_back({"portable", unpack, pack, unpackAlpha, packAlpha});
  return kernels;
}
} // namespace

std::span<V210Kernels const> v210Kernels() {
  static auto const kernels = supportedKernels();
  return kernels;
}
} // namespace ix::av
