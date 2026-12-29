// Tests the comparison of picture headers. It needs no GPU.

#include <cstdint>
#include <cstdio>
#include <exception>
#include <stdexcept>
#include <vector>

#include "../picture_header.hpp"

namespace {
using Bytes = std::vector<std::uint8_t>;

void check(bool condition, char const *what) {
  if (!condition) {
    throw std::runtime_error{what};
  }
}

// The content of the segments is not valid, but their lengths are.
Bytes makeHeader(std::uint8_t size, std::uint8_t level, Bytes const &comment) {
  auto header = Bytes{
      0xff, 0x10,                               // SOC
      0xff, 0x50, 0, 2,                         // CAP
      0xff, 0x12, 0, 8, 0, 0, 0, size, 9, level // PIH
  };
  header.insert(header.end(),
                {0xff, 0x15, 0, static_cast<std::uint8_t>(comment.size() + 2)});
  header.insert(header.end(), comment.begin(), comment.end());
  header.insert(header.end(), {0xff, 0x13, 0, 3, 7}); // CDT
  return header;
}

void testAdapt() {
  auto const header = PictureHeader{makeHeader(1, 2, {0, 1, 5})};
  auto same = makeHeader(1, 2, {0, 1, 5});
  check(header.adapt(same) && same == makeHeader(1, 2, {0, 1, 5}),
        "the same header");
  auto otherSize = makeHeader(8, 2, {0, 1, 5});
  check(header.adapt(otherSize) && otherSize == makeHeader(8, 2, {0, 1, 5}),
        "another size of the codestream");
  auto otherComment = makeHeader(8, 2, {3, 4, 6});
  check(header.adapt(otherComment)
            && otherComment == makeHeader(8, 2, {0, 1, 5}),
        "another comment");
}

void testOtherHeaders() {
  auto const header = PictureHeader{makeHeader(1, 2, {0, 1, 5})};
  auto otherLevel = makeHeader(1, 3, {3, 4, 6});
  check(!header.adapt(otherLevel) && otherLevel == makeHeader(1, 3, {3, 4, 6}),
        "another level");
  auto otherEnd = makeHeader(1, 2, {0, 1, 5});
  otherEnd.back() = 8;
  check(!header.adapt(otherEnd), "another component table");
  auto longerComment = makeHeader(1, 2, {0, 1, 5, 6});
  check(!header.adapt(longerComment), "a longer comment");
  check(!PictureHeader{}.adapt(otherLevel), "no header");
}
} // namespace

int main() {
  try {
    testAdapt();
    testOtherHeaders();
  } catch (std::exception const &error) {
    std::fprintf(stderr, "failed: %s\n", error.what());
    return 1;
  }
  std::puts("all tests passed");
  return 0;
}
