#include "picture_header.hpp"

#include <algorithm>

namespace {
constexpr auto PICTURE_HEADER = 0xff12;
constexpr auto COMMENT = 0xff15;
constexpr auto MARKER_SIZE = std::size_t{2};
constexpr auto LENGTH_SIZE = std::size_t{2};
constexpr auto CODESTREAM_SIZE_SIZE = std::size_t{4};
} // namespace

PictureHeader::PictureHeader(std::span<std::uint8_t const> header)
    : _bytes{header.begin(), header.end()} {
  auto const number = [&](std::size_t position) {
    return header[position] << 8 | header[position + 1];
  };
  // The first marker, SOC, has no content.
  auto position = MARKER_SIZE;
  while (position + MARKER_SIZE + LENGTH_SIZE <= header.size()) {
    auto const marker = number(position);
    auto const length
        = static_cast<std::size_t>(number(position + MARKER_SIZE));
    auto const content = position + MARKER_SIZE + LENGTH_SIZE;
    auto const end = std::min(position + MARKER_SIZE + length, header.size());
    if (marker == PICTURE_HEADER) {
      _codestreamSize
          = {content, std::min(content + CODESTREAM_SIZE_SIZE, header.size())};
    } else if (marker == COMMENT && content < end) {
      _comments.push_back({content, end});
    }
    position = std::max(end, content);
  }
}

bool PictureHeader::adapt(std::span<std::uint8_t> other) const {
  if (_bytes.empty() || other.size() != _bytes.size()) {
    return false;
  }
  auto position = std::size_t{0};
  auto const isSameUntil = [&](std::size_t end) {
    return std::equal(_bytes.begin() + position, _bytes.begin() + end,
                      other.begin() + position);
  };
  auto const skip = [&](Range const &range) {
    auto const isSame = isSameUntil(range.begin);
    position = range.end;
    return isSame;
  };
  // The picture header is before all comments.
  if (!skip(_codestreamSize) || !std::ranges::all_of(_comments, skip)
      || !isSameUntil(_bytes.size())) {
    return false;
  }
  for (auto const &[begin, end] : _comments) {
    std::copy(_bytes.begin() + begin, _bytes.begin() + end,
              other.begin() + begin);
  }
  return true;
}
