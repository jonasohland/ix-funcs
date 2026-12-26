#pragma once

#include <cstddef>
#include <new>
#include <vector>

namespace ix::av {
// The size of a cache line and of the largest vector registers. A load that
// crosses two cache lines takes longer.
inline constexpr std::size_t VECTOR_ALIGNMENT = 64;

template <typename T> struct AlignedAllocator {
  using value_type = T;

  AlignedAllocator() = default;

  template <typename Other> AlignedAllocator(AlignedAllocator<Other> const &) {}

  T *allocate(std::size_t count) {
    return static_cast<T *>(
        ::operator new(count * sizeof(T), std::align_val_t{VECTOR_ALIGNMENT}));
  }

  void deallocate(T *memory, std::size_t) {
    ::operator delete(memory, std::align_val_t{VECTOR_ALIGNMENT});
  }

  bool operator==(AlignedAllocator const &) const = default;
};

template <typename T> using AlignedVector = std::vector<T, AlignedAllocator<T>>;
} // namespace ix::av
