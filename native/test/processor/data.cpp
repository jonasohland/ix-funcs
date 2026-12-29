#include <array>
#include <cstring>

#include "support.hpp"

namespace {
enum class Result { VALID, INVALID_INPUT, ERROR };

auto result = Result::VALID;

class WithData : public Plain {
public:
  using Plain::Plain;

  static constexpr ix::Slot inputs[]
      = {{"input", IX_MEDIA_DATA, IX_LOCATION_HOST}};
  static constexpr ix::Slot outputs[]
      = {{"output", IX_MEDIA_DATA, IX_LOCATION_HOST}};

  void process(ix::Tick const &, Params const &, Values const &, ix::Inputs in,
               ix::Outputs out) {
    auto const &source = in[0].data();
    auto const &target = out[0].data();
    check(source.capacity == 8, "capacity of the input");
    std::memcpy(target.data, source.data, source.size);
    *target.size = source.size;
  }

  void finish() {
    if (result == Result::INVALID_INPUT) {
      throw ix::InvalidInput{"damaged"};
    }
    if (result == Result::ERROR) {
      throw std::runtime_error{"not valid"};
    }
  }
};
} // namespace

void testData() {
  std::uint8_t bytes[4] = {};
  auto content = std::array<std::uint8_t, 3>{7, 8, 9};
  auto input = ix_input{};
  input.media = IX_MEDIA_DATA;
  input.data = {.data = content.data(), .capacity = 8, .size = content.size()};
  auto output = ix_output{};
  output.media = IX_MEDIA_DATA;
  output.data = {.data = bytes, .capacity = sizeof(bytes), .size = 0};

  auto instance = Instance<WithData>{};
  instance.info.inputs = &input;
  instance.info.outputs = &output;
  check(instance.process() == IX_OK, "process with data");
  check(output.data.size == 3, "size of the data");
  check(bytes[0] == 7 && bytes[2] == 9 && bytes[3] == 0, "content of the data");

  check(instance.finish() == IX_OK, "finish");
  result = Result::INVALID_INPUT;
  check(instance.finish() == IX_ERR_INVALID_INPUT, "finish without an input");
  check(std::strcmp(instance.error.message, "damaged") == 0,
        "message of the invalid input");
  result = Result::ERROR;
  check(instance.finish() == IX_ERR_INTERNAL, "finish with an error");
  check(std::strcmp(instance.error.message, "not valid") == 0,
        "message of finish");
  check(Instance<Plain>::type.finish == nullptr, "processor without finish");
}
