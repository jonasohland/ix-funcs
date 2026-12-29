#include <cstring>

#include "support.hpp"

namespace {
bool isValid = true;

class WithData : public Plain {
public:
  using Plain::Plain;

  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_DATA, IX_LOCATION_HOST}};

  void process(ix::Tick const &, Params const &, Values const &, ix::Inputs,
               ix::Outputs out, ix::Stream &) {
    auto const &data = out[0].data();
    std::memset(data.data, 7, data.capacity - 1);
    *data.size = data.capacity - 1;
  }

  void finish() {
    if (!isValid) {
      throw std::runtime_error{"not valid"};
    }
  }
};
} // namespace

void testData() {
  std::uint8_t bytes[4] = {};
  auto output = ix_output{};
  output.media = IX_MEDIA_DATA;
  output.data = {.data = bytes, .capacity = sizeof(bytes), .size = 0};

  auto instance = Instance<WithData>{};
  instance.info.outputs = &output;
  check(instance.process() == IX_OK, "process with data");
  check(output.data.size == 3, "size of the data");
  check(bytes[2] == 7 && bytes[3] == 0, "content of the data");

  check(instance.finish() == IX_OK, "finish");
  isValid = false;
  check(instance.finish() == IX_ERR_INTERNAL, "finish with an error");
  check(std::strcmp(instance.error.message, "not valid") == 0,
        "message of finish");
  check(Instance<Plain>::type.finish == nullptr, "processor without finish");
}
