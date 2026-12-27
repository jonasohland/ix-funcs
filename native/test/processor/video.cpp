#include "support.hpp"

extern int waitForCalls;

namespace {
struct Seen {
  ix::VideoColor input;
  ix::VideoColor output;
};

auto seen = Seen{};

class WithVideo : public Plain {
public:
  using Plain::Plain;

  void process(ix::Tick const &, Params const &, Values const &, ix::Inputs in,
               ix::Outputs out, ix::Stream &) {
    seen = {.input = in[0].video<ix::Gpu>().color,
            .output = out[0].video<ix::Gpu>().color};
  }
};

class WaitsItself : public Plain {
public:
  using Plain::Plain;

  static constexpr bool waitsForInputs = true;
};

bool same(ix::VideoColor const &a, ix::VideoColor const &b) {
  return a.colorspace == b.colorspace && a.transfer == b.transfer
         && a.range == b.range;
}
} // namespace

void testVideo() {
  auto const hlg = ix::VideoColor{.colorspace = IX_COLORSPACE_BT2100,
                                  .transfer = IX_TRANSFER_HLG,
                                  .range = IX_RANGE_FULL};
  auto const sdr = ix::VideoColor{.colorspace = IX_COLORSPACE_BT709,
                                  .transfer = IX_TRANSFER_SDR,
                                  .range = IX_RANGE_NARROW};
  auto frame = ix_video_frame{};
  frame.color = hlg;
  auto input = ix_input{};
  input.media = IX_MEDIA_VIDEO;
  input.video = {.frames = &frame, .before = 0, .after = 0, .phase = 0};
  auto output = ix_output{};
  output.media = IX_MEDIA_VIDEO;
  output.video = {.layout = {}, .planes = {}, .color = sdr};

  auto const waits = waitForCalls;
  auto instance = Instance<WithVideo>{};
  instance.info.inputs = &input;
  instance.info.outputs = &output;
  check(instance.process() == IX_OK, "process with video");
  check(same(seen.input, hlg), "color of the input");
  check(same(seen.output, sdr), "color of the output");

  frame.color = sdr;
  check(instance.process() == IX_OK, "process with another color");
  check(same(seen.input, sdr), "new color of the input");
  check(waitForCalls == waits + 2, "one wait for the input in each call");

  auto waitsItself = Instance<WaitsItself>{};
  check(waitsItself.process() == IX_OK, "process without a wait");
  check(waitForCalls == waits + 2, "no wait for a processor that waits itself");
}
