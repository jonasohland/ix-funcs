#pragma once

#include <cstdint>
#include <random>
#include <string>
#include <vector>

#include <ix/av/transition.hpp>

namespace ix::test {
enum class TransitionKind { MIX, WIPE_RIGHT, WIPE_DOWN };

struct TransitionCase {
  TransitionKind kind;
  std::uint32_t amount;
  std::uint32_t width = 98;
  std::uint32_t height = 37;

  std::string name() const {
    return "the transition " + std::to_string(static_cast<int>(kind))
           + " with the amount " + std::to_string(amount);
  }

  VideoLayout layout() const {
    return {IX_PIXEL_V210, width, height, {(width + 47) / 48 * 128, 0}};
  }

  std::uint32_t wordsPerLine() const { return layout().strides[0] / 4; }
};

inline std::vector<TransitionCase> transitionCases() {
  auto cases = std::vector<TransitionCase>{};
  for (auto const kind : {TransitionKind::MIX, TransitionKind::WIPE_RIGHT,
                          TransitionKind::WIPE_DOWN}) {
    for (auto const amount : {0U, 1U, 655U, 5000U, 8192U, 16383U, 16384U}) {
      cases.push_back({kind, amount});
    }
  }
  return cases;
}

inline std::vector<std::uint32_t> randomWords(TransitionCase const &test,
                                              std::uint32_t seed) {
  auto random = std::mt19937{seed};
  auto words = std::vector<std::uint32_t>(test.wordsPerLine() * test.height);
  for (auto &word : words) {
    word = static_cast<std::uint32_t>(random()) & 0x3fffffffU;
  }
  return words;
}

// Calculates each sample alone, from its position in the v210 definition.
inline std::vector<std::uint32_t>
expectedTransition(TransitionCase const &test,
                   std::vector<std::uint32_t> const &from,
                   std::vector<std::uint32_t> const &to) {
  // Cb0 Y0 Cr0 Y1 Cb2 Y2 Cr2 Y3 ..., so four samples belong to two pixels.
  auto const part = static_cast<double>(test.amount) / av::TRANSITION_END;
  auto const round
      = [](double value) { return static_cast<std::uint32_t>(value + 0.5); };
  auto const columns = round(test.width / 2 * part) * 2;
  auto const lines = round(test.height * part);
  auto result = std::vector<std::uint32_t>(from.size());
  for (auto i = 0U; i < from.size() * 3; ++i) {
    auto const shift = i % 3 * 10;
    auto const a = (from[i / 3] >> shift) & 0x3ffU;
    auto const b = (to[i / 3] >> shift) & 0x3ffU;
    auto const line = i / 3 / test.wordsPerLine();
    auto const firstPixel = i % (test.wordsPerLine() * 3) / 4 * 2;
    auto sample = 0U;
    switch (test.kind) {
    case TransitionKind::MIX:
      sample = round(a * (1 - part) + b * part);
      break;
    case TransitionKind::WIPE_RIGHT:
      sample = firstPixel < columns ? b : a;
      break;
    case TransitionKind::WIPE_DOWN:
      sample = line < lines ? b : a;
      break;
    }
    result[i / 3] |= sample << shift;
  }
  return result;
}
} // namespace ix::test
