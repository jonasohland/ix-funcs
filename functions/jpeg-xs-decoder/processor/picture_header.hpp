#pragma once

#include <cstddef>
#include <cstdint>
#include <span>
#include <vector>

// The header of a codestream, which ends before the first slice header. A
// decoder only accepts codestreams with the same header.
class PictureHeader {
public:
  // No codestream has this header.
  PictureHeader() = default;
  // The header must be valid.
  explicit PictureHeader(std::span<std::uint8_t const> header);

  // Returns whether the other header only differs in the size of the codestream
  // and in the content of comments. It then gets the comments of this one.
  bool adapt(std::span<std::uint8_t> other) const;

private:
  struct Range {
    std::size_t begin;
    std::size_t end;
  };

  std::vector<std::uint8_t> _bytes;
  // The ranges can be different in other headers. They are in order.
  Range _codestreamSize = {};
  std::vector<Range> _comments;
};
