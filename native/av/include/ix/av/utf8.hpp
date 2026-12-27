#pragma once

#include <algorithm>
#include <cstddef>
#include <string_view>

namespace ix::av {
// The text in a string field of a generated struct.
template <std::size_t N>
constexpr std::string_view fieldText(char const (&field)[N]) {
  return {field, std::ranges::find(field, '\0')};
}

// Removes the first character from the text and returns its code point. The
// text is UTF-8 and not empty. For invalid UTF-8 the code point can have any
// value, but nothing after the end of the text is read.
constexpr char32_t takeCharacter(std::string_view &text) {
  auto const first = static_cast<unsigned char>(text.front());
  auto const length = first < 0x80   ? 1
                      : first < 0xe0 ? 2
                      : first < 0xf0 ? 3
                                     : 4;
  auto character = char32_t{first};
  if (length > 1) {
    character &= 0x7fU >> length;
  }
  auto const bytes = text.substr(0, length);
  for (auto const byte : bytes.substr(1)) {
    character = character << 6 | (static_cast<unsigned char>(byte) & 0x3fU);
  }
  text.remove_prefix(bytes.size());
  return character;
}
} // namespace ix::av
