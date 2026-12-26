#include <ix/av/copy.hpp>

namespace ix::av {
void copy(Stream &stream, Frame<Gpu> const &input,
          MutableFrame<Gpu> const &output) {
  stream.copy(output.planes[0], input.planes[0],
              std::size_t{input.layout.strides[0]} * input.layout.height);
}
} // namespace ix::av
