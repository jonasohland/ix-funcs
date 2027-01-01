# Proposed media functions

Proposal, 2026-12-26. All functions are implemented. `jpeg-xs-decoder` has not run on a GPU yet. They are basic functions that are useful in a facility and that together test the management features: parameters, tables, assets, connections and the statuses of an instance. The general architecture is in `design.md`, the core library is in `core.md`.

`functions/video-invert` is a function for tests. It has one input, one output and a schedule, but no tables or assets. Tables are tested with `video-text`, `audio-matrix` and `native/test/processor`, and with a processor on a GPU in `multiviewer`.

## Overview

The order is the recommended one.

| Function | Purpose | Main features under test | Work needed first |
|---|---|---|---|
| `video-lut` | Applies a 3D LUT on the GPU | Raw assets in C++, required and optional slots, scheduled change between two assets | Nothing, it is implemented |
| `video-text` | Draws text on the CPU | Fonts as a Rust object, message assets, tables together with assets | Nothing, it is implemented |
| `audio-matrix` | Mixes 64 × 64 audio channels on the CPU | Thousands of rows, large updates, gain ramps | Nothing, it is implemented |
| `video-scale` | Makes two smaller versions of a source on the CPU or the GPU | Input with several sizes, several outputs | Nothing, it is implemented |
| `video-mixer` | Cut, mix and wipe between four sources on the GPU | Several inputs in one loop, values calculated in `prepare` | Nothing, it is implemented |
| `multiviewer` | Shows up to 16 sources with labels and tally on the GPU | Large parameter sets, many inputs with different formats | Nothing, it is implemented |
| `jpeg-xs-encoder` | Encodes video to JPEG XS on the GPU | Output to a packet flow | Nothing, it is implemented |
| `jpeg-xs-decoder` | Decodes JPEG XS to video on the GPU | Input from a packet flow, damaged input | A test on a GPU |
| `jpeg-xs-cpu-encoder` | Encodes video to JPEG XS on the CPU | Output to a packet flow without a GPU | Nothing, it is implemented |
| `jpeg-xs-cpu-decoder` | Decodes JPEG XS to video on the CPU | Damaged input from a packet flow without a GPU | Nothing, it is implemented |
| `rtp` | Sends and receives RTP, see `rtp.md` | Inputs and outputs that are added and removed at runtime | Nothing, it is implemented |

`video-lut` is first because it is the smallest step from `video-invert` and the first use of assets in a C++ processor. `video-text` uses the most management features that exist today, and its tests need no GPU. `audio-matrix` is the first function with audio and the first C++ processor without a GPU. `video-scale` is the first function with several outputs and the first C++ processor for video without a GPU.

## Functions

Field numbers, limits and defaults are left out for all functions.

### video-lut

Applies a 3D LUT, for example to convert HLG to SDR or for a camera look.

- Input and output: `input` and `output`, both on the GPU. The formats have the same size and rate, but can have different color spaces.
- Config: `{VideoFormat input; VideoFormat output}`. `check` compares the size and the rate.
- Parameters: `{Slot slot = A | B; bool enabled}`.
- Tables: none.
- Assets: `lut_a` is required, `lut_b` is optional. Both are raw data with the description `Lut {uint32 size}`. The data has size³ entries with 4 floats each, and the size is 2 to 65. The complete definition is in `video_lut.proto`.

To change the LUT at an exact time, the control plane puts the new LUT in the slot that is not in use, waits until the function reports it as active, and then schedules the change of `slot`.

If `enabled` is false, or if `lut_b` is selected and empty, the processor copies the samples without a conversion. If the formats have different colors, the picture then has wrong colors. For an empty slot, the processor writes a warning to the log.

Asset slots on the GPU do not exist yet, so the processor copies a LUT to the GPU when its `version` changes. It does this for both slots, also for the one that is not selected.

The step `ix::av::applyLut` does all calculations in one kernel, without a buffer for RGB. It interpolates the chroma of the odd pixels, converts to RGB, interpolates between four entries of the LUT, and converts back. The chroma of the output is calculated from the even pixels without a filter. A LUT that changes nothing therefore keeps the samples of all colors between 0 and 1. Colors outside of this range are limited. The functions for one group of pixels and for one color are in `v210.hpp` and `color.hpp`, so that later steps can use them.

Tests:

- `native/test/av` runs the calculations on the CPU. It compares a LUT with curves with a calculation without a LUT, with a tolerance of one code value.
- `functions/video-lut/test/run.sh` runs two instances on each GPU node. One has two LUTs that each have one color, and the test compares the grain at which the color changes with the time in the schedule. The other one has a LUT that changes nothing, and its output must be identical to its input.

### video-text

Draws text into video: scores and other data fields, open subtitles, a clock, or the name of a source.

- Input and output: `input` and `output`, both on the host and with the same format.
- Config: `{VideoFormat format; uint32 field_count; repeated uint32 font_sizes}`. There are 1 to 256 fields and 1 to 8 sizes. A size is the size of the em square in pixels.
- Parameters: `{bool visible; CueStyle cues {start; size_index; color; bottom}; int32 clock_offset_s}`.
- Tables: `fields` with `Field {string text; x; y; Align align; uint32 size_index; Color color; Source source = TEXT | CLOCK}`. One update can change several fields together, for example a score and its label.
- Assets: `font` is required. It is a `Bundle` that `asset_object` loads. `cues` is optional. It is loaded with `asset_message` and has up to 1000 entries `Cue {start_ms; end_ms; text}`. The complete definitions are in `video_text.proto`.

A `size_index` that the config does not have is rejected, in the parameters and in the rows. Cues that overlap or are not in the order of their times are rejected too.

The clock shows the TAI time of the grain plus `clock_offset_s`, which contains the leap seconds and the time zone. The control plane changes it with the schedule, for example at the start of summer time. The default is UTC as of 2026.

The processor is in Rust, because a C++ processor does not get the objects of `asset_object` and needs an input or output on the GPU. `prepare` selects the cue from the time of the tick.

When a font is loaded, all its characters are drawn in all sizes with the crate `ab_glyph`, so that the loop does not draw outlines or allocate memory. The glyphs have at most 256 MiB, and a font that needs more is rejected. A font for Chinese or Japanese must therefore be reduced to the characters that are needed, or used with small sizes. A character is drawn with the first font in the bundle that has it. The first font also has the glyph for unknown characters.

The code for v210, colors, fonts and lines of text is in `crates/ix-av`, so that other functions can use it.

The processor copies the input to the output and then blends each line of text. The coverage of Cb and Cr is the average of three pixels with the weights 1, 2 and 1. The color is R'G'B' with the transfer characteristic of the video.

These things are not implemented:

- Kerning, ligatures and scripts that need shaping, such as Arabic. Each character has one glyph, and combining characters are not joined with the character before them.
- A box or an outline behind the text. White text is hard to read on a bright picture.
- Line breaks. The control plane puts a line feed into the text.

The median time for a 1080p grain with 16 fields and two lines of subtitles was 0.5 ms on the aarch64 development machine, from the commit of the input to the commit of the output. DejaVu Sans with three sizes was loaded in about 0.1 s.

Test: `cargo test -p video-text` runs the function with `ix-function-testing` and `ix-testing`. The glyphs of the test font are filled rectangles on whole pixels, so the test calculates the expected output and compares all samples. There is no test in pods.

### audio-matrix

Mixes each output channel from any of the input channels, for intercom, channel shuffling and monitoring. It is a first step to an audio mixer.

- Input and output: `input` and `output`, on the host. The number of channels in the input flow must be the one in the config. With one input, the function does not need `timeline`.
- Config: `{uint32 inputs; uint32 outputs; uint32 block_size = 480}`. There are 1 to 64 inputs and outputs. The block size is a multiple of 48 up to 2400.
- Parameters: `{bool mute; uint32 mute_ramp_ms = 5}`.
- Tables: `crosspoints` with inputs × outputs rows `{float gain = 0; uint32 ramp_ms = 5}` and the index output × inputs + input, and `outputs` with `{float gain = 1; bool mute; uint32 ramp_ms = 5}`.
- Assets: none.

A gain is a factor from -16 to 16. The output is not limited, because the samples are floats. The complete definitions are in `audio_matrix.proto`.

A ramp is linear and starts with the block that gets the new row. It starts only if the target is different, so a snapshot with the same values has no effect. A new target during a ramp starts from the current gain. The gain is calculated from the index of the sample, so a lost block does not delay the end of the ramp. In the first block, all gains have their targets.

The processor is in C++, so that its inner loops can be written in assembly later. They are in `native/av/mix.cpp` and only get multiples of 48 samples at addresses that are multiples of 64 bytes. The compiler vectorizes them for the baseline of the architecture. On x86_64 this is SSE2, without AVX. An output that is muted or has no crosspoint is not mixed.

Median time of the processor for 64 × 64 channels, on the aarch64 development machine:

| Crosspoints | Block of 48 samples | Block of 480 samples |
|---|---|---|
| One for each output | 0.9 µs | 7 µs |
| All 4096 | 9 µs | 68 µs |
| All 4096 in a ramp | 34 µs | 192 µs |

Audio levels need the status of a processor, which does not exist yet.

Tests:

- `native/test/audio` compares the inner loops with simple calculations and tests the ramps.
- `cargo test -p audio-matrix` runs the function with `ix-function-testing` and `ix-testing`. With integer samples and gains such as 0.25 and 0.5, the sums are exact, so the test compares all samples. There is no test in pods.

### video-scale

Makes two smaller versions of a source for previews, proxies and multiviewers.

- Input and outputs: `input`, `large` and `small`, all on the host or all on the GPU. The number of outputs is fixed, because the slots of a C++ processor are constants.
- Config: `{VideoFormat input; Size large; Size small; Device device}`. `input` is the largest input. A flow can be smaller, but its rate and color must be the same, because the outputs also have them. The sizes are at least 16 × 16 and not larger than `input`, and the widths are even. `device` is `DEVICE_CPU` or `DEVICE_GPU`, and the default is the CPU.
- Parameters: `{Rect crop {x; y; width; height}}`, as fractions of the input. Both outputs show this part, stretched to their sizes. The default is the complete picture.
- Tables and assets: none.

The complete definitions are in `video_scale.proto`. The input uses `Accepts::Within`. A flow with another rate or color, or a larger one, gets the status `STATE_NOT_ACCEPTED`.

There is one processor for each device, `VideoScale` and `VideoScaleGpu`, because the locations of the slots are constants. Both have the same results. An instance with `DEVICE_GPU` cannot be created if the process has no GPU. `multiviewer` uses the scaler for the GPU.

The filter is Lanczos with three lobes, which is wider if the output is smaller than the input. The weights have 14 bits. Samples outside of the crop are not used. The chroma of 4:2:2 has the positions of the even pixels, in the input and in the output. A picture that is not scaled keeps its samples, except those that are outside of the limits of the range.

The scaler for the CPU is in `native/av/picture_scaler.cpp`. Both outputs use the same buffer with the last lines of the input. The vertical filter is the first one, so that the slower horizontal filter only has the lines of the output.

The inner loops are in `ScalerKernels`, and those for v210 in `V210Kernels`. There are versions for AVX-512 with VNNI, for AVX2, for NEON and a portable one, and all have the same results. The processor selects the fastest one that the CPU supports when it is created, and writes its name to the log.

Median time for both outputs with 1/2 and 1/4 of the width and height, without the function around the scaler, on one thread:

| Input | Kernels | `ixdev0`, Xeon Gold 5318Y | `ixdev-gpu0`, Xeon w5-2465X |
|---|---|---|---|
| 1080p | AVX-512 | 3.1 ms | 2.4 ms |
| 1080p | AVX2 | 3.9 ms | 3.0 ms |
| 2160p | AVX-512 | 12.6 ms | 10.2 ms |
| 2160p | AVX2 | 15.4 ms | 13.1 ms |

The first tick with a new crop or input size also calculates the weights. On `ixdev0` this takes 1.4 ms for 1080p and 2.8 ms for 2160p. A crop that moves in each grain needs this time for each grain.

On the aarch64 development machine, NEON needs 2.2 ms for 1080p and 8.5 ms for 2160p. The portable kernels need 3.4 ms and 13.7 ms.

The scaler for the GPU is in `native/av/gpu_scaler.cu`. It has one kernel for the vertical filter and two for the horizontal filter, with the same integer calculation as on the CPU. One of these two writes v210, which `video-scale` uses, and the other one writes a rectangle of a planar picture, which `multiviewer` uses. The size of the output can change with each call. All scalers in a stream can share the buffer for the result of the vertical filter. The host calculates the weights with `FilterBank`, and the stream copies them to the GPU before the first grain that uses them.

Median time on the GPU for the same outputs. The copies are those of the input and both outputs between the GPU and registered host memory:

| Input | Work | `ixdev-gpu0`, RTX 4000 Ada | `ixdev-gpu1`, RTX A5000 |
|---|---|---|---|
| 1080p | Scaler | 0.22 ms | 0.20 ms |
| 1080p | Scaler and copies | 0.52 ms | 0.89 ms |
| 2160p | Scaler | 0.75 ms | 0.57 ms |
| 2160p | Scaler and copies | 1.92 ms | 3.05 ms |

The loop thread needs about 0.02 ms to add this work to the stream. With a new crop or input size it needs 1.1 ms for 1080p and 2.1 ms for 2160p on `ixdev-gpu0`, and 1.3 ms and 2.5 ms on `ixdev-gpu1`.

Tests:

- `native/test/video` compares the scaler with a calculation in double precision, with a tolerance of one code value, and the results of the kernels with those of the portable ones. The development machine is aarch64, so this test must also run on an x86_64 machine for the kernels for AVX2 and AVX-512.
- `native/test/av` runs the calculations of the GPU scaler on the CPU, and `native/test/gpu` runs the scaler on a GPU. Both compare all bits with the scaler for the CPU. `native/test/gpu` is skipped on a machine without a GPU.
- `cargo test -p video-scale` runs the function with `ix-function-testing` and `ix-testing`. It tests both outputs, a crop in the schedule, and flows with other sizes and rates, on the CPU.
- `functions/video-scale/test/run.sh` runs an instance on the CPU and one on the GPU in a pod on each GPU node. Both have the same input and a crop in the schedule, and `test-pattern compare` checks that their outputs are identical.

### video-mixer

Cuts, mixes and wipes between sources, with a program and a preview output.

- Inputs and outputs: `input_a` to `input_d` with one format, and the outputs `program` and `preview`. All are on the GPU.
- Config: `{VideoFormat format; uint32 max_repeats = 25}`. The width is even.
- Parameters: `{Input program; Input preview; Transition transition {Input from; uint64 start; uint32 duration_ms; TransitionKind kind = MIX | WIPE_RIGHT | WIPE_DOWN}}`.
- Tables and assets: none.

The complete definitions are in `video_mixer.proto`. A cut is a parameter set with another `program` in the schedule. During a transition, `program` is the new input, so there is no field for it in `Transition`. A transition that has ended has no effect and can stay in later sets with the same `program`.

The loop is a `timeline`. `prepare` calculates the position of the transition from the TAI time of the tick, converts the inputs on the outputs to positions, and skips the inputs that are on no output. The message for this result is in `video_mixer_values.proto`, which the control plane does not use.

A mix is calculated with the code values of Y, Cb and Cr. The part of the new picture has 14 bits, and each sample is rounded to the nearest integer. A wipe has a hard edge, which is always between two pairs of pixels. The kernels are in `native/av/transition.cu`. Without a transition, the picture is copied without a change.

A source without a new grain delays both outputs until the deadline if one of them needs it, see `deadline_offset` in `control.proto`. Its last grain is then repeated for up to `max_repeats` grains, and after that the picture is black. If its flow was closed, there is no delay. The processor writes a warning to the log when an input that it needs becomes black.

These things are not implemented: a fade to black, keys, wipes with a soft edge, and a report of missing grains to the control plane.

Tests:

- `cargo test -p video-mixer` tests the calculation of the transitions, the selection of the inputs and wrong values. It does not process video, because the function needs a GPU. The `timeline` loop is tested in `ix-core` with a processor on the CPU.
- `native/test/av` runs the calculations of the transitions on the CPU and `native/test/gpu` runs them on a GPU. Both compare all samples with a separate calculation.
- `functions/video-mixer/test/run.sh` runs two instances in a pod on each GPU node. One has a mix of two flat pictures, and the script calculates the color of each grain from its index. Its preview must become black after a writer has ended. The other one has a cut in the schedule, and the output must be identical to the new input from the exact grain on.

### multiviewer

Shows up to 16 sources with labels, tally and alarms in one picture.

- Inputs and output: `input_1` to `input_16` and `output`, all on the GPU.
- Config: `{VideoFormat format; Size max_input; repeated uint32 font_sizes}`. `format` is the one of the output, and its width is even. A flow can be smaller than `max_input`, and can have any rate and color. There are 1 to 8 font sizes, in pixels of the em square.
- Parameters: `{DarkColor background; repeated Tile tiles; uint32 signal_timeout_ms = 1000}`. There are up to 16 tiles with `Tile {uint32 input; Rect area; Rect crop; Border border {thickness; color}; LabelStyle label {visible; size_index; text_color; box_color}}`. Several tiles can have the same input.
- Tables: `sources` with `Source {string label; Tally tally = OFF | RED | GREEN | AMBER; bool alarm}` and 16 rows. The row 0 is for `input_1`. The rows belong to the inputs and not to the tiles, because a table has no times. A label therefore stays correct when the schedule changes the layout.
- Assets: `font` is required. It is a `Bundle` of fonts, as for `video-text`. `background` is optional. It is a v210 picture with the size and color of the output, as raw data with the description `Background {uint32 width; uint32 height}`.

The complete definitions are in `multiviewer.proto`.

The loop is `adaptive`, so all tiles have the grains of the same time, and the output has the delay of the latest source. The maximum is `deadline_offset` in `control.proto`. A source that is later than this or has stopped does not delay the output. Its tile has the newest grain. `prepare` skips the inputs that no tile uses. Each grain is copied to the GPU once.

The tiles are opaque and are drawn in their order, so a later one covers an earlier one. `area` and `crop` are fractions of the output and the input. The left and right edges of an area are rounded to the nearest even pixel, and the upper and lower edges to the nearest line. Tiles with a common edge therefore have no gap and no overlap. The picture is stretched to the area with the scaler of `video-scale`.

The matrix and the range of a source are converted to those of the output, but not its transfer characteristic or gamut. An HLG or PQ source needs `video-lut` before the multiviewer if the output is SDR.

- Border: it is inside of the area and covers the edges of the picture. Its thickness is even. The tally replaces its color. A tile whose border has the thickness 0 shows no tally.
- Label: a box with the height of a line of text, at the lower edge inside of the border. The text is centered, or begins at the left edge and is cut off if it is too long. Only the first line of the label is drawn, and there is no box if the label is empty.
- Alarm: the box of the label is red. A tile without a label does not show it.
- Lost source: the newest grain is older than `signal_timeout_ms`, or there is none. The tile has the text "NO SIGNAL" in a box in the center, on top of the last picture or of black. This does not depend on `label.visible`. The processor also writes a warning to the log when an input that a tile uses is lost.

`asset_converted` creates a glyph atlas from the font with `glyph_atlas` in `crates/ix-av`, and the processor reads it with `ix::av::GlyphAtlas`. An atlas has at most 16 MiB: DejaVu Sans needs 10.3 MiB in the sizes 24, 32 and 48, and is too large with the size 64 in addition. The processor copies the atlas and the background to the GPU when their versions change.

The processor draws on a planar picture and converts it to v210 at the end. The steps are in `gpu_scaler.hpp`, `gpu_canvas.hpp` and `gpu_text.hpp` in `native/av`.

These things are not implemented:

- Level meters, because a loop cannot have audio and video yet.
- Tiles that move or are transparent, and v210a inputs.
- A report of lost sources to the control plane.
- Asset slots on the GPU. They would be useful for a background in 2160p.

Processing time of the complete function, from the start of the tick to the commit of the output, with an output in 1080p50 and a tile with a border and a label for each source. The writers were on the same node and wrote complete pictures:

| Sources | `ixdev-gpu0`, RTX 4000 Ada, median and maximum | `ixdev-gpu1`, RTX A5000, median and maximum |
|---|---|---|
| 16 in 1080p50, all on time | 4.5 ms, 6.5 ms | 8.6 ms, 12.4 ms |
| 16 in 1080p50, 12 with a lateness from 0 to 55 ms, 2 with 150 ms, 2 stopped | 3.8 ms, 4.6 ms | 7.7 ms, 8.6 ms |
| 8 in 2160p50 | not measured | 17.3 ms, 20.3 ms |
| 9 in 2160p50 | not measured | 18.5 ms, 21.3 ms |
| 10 in 2160p50 | not measured | 19.3 ms, 20.5 ms |
| 16 in 2160p50 | 16.6 ms, 17.5 ms | 30.8 ms, 59.7 ms, ticks are skipped |

No ticks were skipped in the other rows. A tick can be longer than 20 ms if the next ones are shorter, because a tick is only skipped when it is 100 ms late. In the second row, the ticks started 56 ms after their time, which is the lateness of the latest source below the maximum.

The number of sources in 2160p50 is limited by the PCIe bandwidth. The grains of 16 sources have 354 MB per tick. Their copies alone take 14.2 ms on `ixdev-gpu0`, which has PCIe 4.0 x16, and 29 ms on `ixdev-gpu1`, which has PCIe 3.0 x16.

Other processes that use the host memory make the copies slower. With 16 writers that wrote single words instead of blocks, the copies took 17.7 ms on `ixdev-gpu0`, and ticks were skipped.

The processor scales the first inputs while the others are copied to the GPU. Without this, 16 sources in 2160p50 need 19.1 ms on `ixdev-gpu0`.

A new layout also calculates the filters of all tiles whose size changes. With 16 sources in 1080p50, whose sizes all changed once per second, the longest tick needed 10.8 ms on `ixdev-gpu0` and 18.6 ms on `ixdev-gpu1`, and no output grain was lost.

Tests:

- `functions/multiviewer/processor/test` tests the positions of the tiles, borders and texts, the colors of tally and alarm, and the rule for lost sources, on the CPU.
- `cargo test -p multiviewer` tests the checks of the config and the parameters, the selection of the inputs and the assets. It does not process video, because the function needs a GPU.
- `native/test/av` runs the calculations of the drawing steps on the CPU, and `native/test/gpu` runs them on a GPU.
- `functions/multiviewer/test/run.sh` runs an instance in a pod on each GPU node. Flat sources in 1080p50, 720p50 and 1080p25 are on a background picture, and the colors of the tiles, borders and boxes must be exact. A row of the table changes the tally and the alarm. The test compares the grain at which the layout changes with the time in the schedule, and the grain at which a stopped source is lost with the time of its last grain. It checks one character, which is a full block, but no other text.
- `functions/multiviewer/test/alignment/run.sh` runs an instance with one source that is on time, one that is 60 ms late, one that is 150 ms late and one that has stopped with an open flow. The first two change their color at the same time, and both tiles must change in the same grain. The other two must be reported as late and must not delay the output.

### jpeg-xs-encoder

Encodes video to JPEG XS and writes the codestreams to a packet flow. The encoder is the library in the flake `ix-jpeg-xs`.

- Input and output: `input` is on the GPU, and `output` is a packet flow, see [packet-flow.md](packet-flow.md).
- Config: `{VideoFormat format; float bits_per_pixel = 3}`. All codestreams have the same size, which is the number of pixels multiplied by `bits_per_pixel`. VSF TR-08 allows up to 4 bits per pixel.
- Parameters: none, so `Params` is an empty message.
- Tables and assets: none.

The complete definition is in `jpeg_xs_encoder.proto`. `check` asks the library for the largest codestream of the format, so a format that JPEG XS does not support is rejected before the current instance is stopped. A codestream that is too small for its headers is only found when the instance is created. This needs a picture with very few pixels, because `bits_per_pixel` is at least 1.

The level and the sublevel in the picture header follow VSF TR-08. Above its limits, which are 4 bits per pixel, 60 frames per second and 8192x4320, they follow ISO/IEC 21122-2:2019. The log has the selected document when the instance is created.

The GPU writes the codestream to registered host memory, and `finish` checks the result of the encoder before the frame is committed.

The pixel format v210a is rejected, because `ix-core` does not support it. VSF TR-08 requires a separate codestream for the alpha channel, but the library encodes it as a fourth component.

Processing time from the start of the tick to the commit of the output, in 300 frames:

| Format | `ixdev-gpu0`, RTX 4000 Ada, median and maximum | `ixdev-gpu1`, RTX A5000, median and maximum |
|---|---|---|
| 1080p50, 3 bits per pixel | 0.6 ms, 1.2 ms | 1.1 ms, 1.9 ms |
| 2160p50, 2 bits per pixel | 1.7 ms, 2.8 ms | 3.0 ms, 4.2 ms |

Tests:

- `cargo test -p jpeg-xs-encoder` tests the checks of the config. It does not process video, because the function needs a GPU.
- `ix-core` tests the packet output with a processor on the CPU.
- `functions/jpeg-xs-encoder/test/run.sh` runs an instance in a pod on each GPU node. `test-pattern check-packets` checks the times and the markers of the codestreams, but does not decode them. The tests of `ix-jpeg-xs` compare the codestreams with those of a CPU encoder.

### jpeg-xs-decoder

Decodes a packet flow with JPEG XS to v210. The decoder is the library in the flake `ix-jpeg-xs`.

- Input and output: `input` is a packet flow, see [packet-flow.md](packet-flow.md), and `output` is on the GPU.
- Config: `{VideoFormat format; float max_bits_per_pixel = 4}`. The input flow must have the same format, and a bit rate up to this maximum.
- Parameters: none, so `Params` is an empty message.
- Tables and assets: none.

The complete definition is in `jpeg_xs_decoder.proto`.

The library needs the picture header of the stream to create a decoder. The processor therefore creates it in the first tick, and again if the header changes. This blocks the loop, and frames are lost if it takes longer than the 16 frames in the flow.

Processing time, measured on 2026-12-29 with 3 bits per pixel. The codestreams came from `jpeg-xs-encoder` on the other host over RTP, in about 390 frames. The maximum includes the first frames:

| Format | `ixdev-gpu1`, RTX A5000, median and maximum |
|---|---|
| 1080p50 | 1.1 ms, 4.7 ms |
| 2160p50 | 3.2 ms, 8.0 ms |

No frame was lost. In a test with the encoder on the same host, the decoder was created within 0.1 s after the instance, also for 2160p50.

The processor compares the header of each codestream before it is decoded. The library requires the same bytes also in comments, for example a timecode. If only the content of comments is different, the processor replaces it in its copy of the codestream, and keeps the decoder. A codestream with a header that is not valid is not decoded, and also does not replace the decoder.

These frames cannot be decoded: damaged ones, those with another size than the format, with an alpha channel, or with a feature that the library does not support. The output has an invalid grain for each of them, and the function continues. The log has the reason of the first one, and the number of frames when the function decodes again.

Tests:

- `cargo test -p jpeg-xs-decoder` tests the checks of the config. It does not decode, because the function needs a GPU.
- `functions/jpeg-xs-decoder/processor/test` tests the comparison of the headers without a GPU.
- `ix-core` tests the packet input with a processor on the CPU: lost, damaged and too large frames, and a flow that is closed and opened again. `native/test/processor` tests the C API for it.
- `functions/jpeg-xs-decoder/test/run.sh` runs the encoder and the decoder in a pod on each GPU node. `test-pattern compare` compares each decoded grain with the one at the input of the encoder. It has not been run yet.

### jpeg-xs-cpu-encoder

Encodes video to JPEG XS on the CPU and writes the codestreams to a packet flow. The encoder is the library SVT-JPEG-XS 0.10.0, which `nix/svt-jpeg-xs.nix` builds. `jpeg-xs-cpu-decoder`, `jpeg-xs-decoder` and `rtp` can read the flow.

- Input and output: `input` is on the host, and `output` is a packet flow, see [packet-flow.md](packet-flow.md).
- Config: `{VideoFormat format; float bits_per_pixel = 3; uint32 threads = 4}`. All codestreams have the same size, as in `jpeg-xs-encoder`. `threads` is the number of threads that encode slices, from 1 to 64.
- Parameters: none, so `Params` is an empty message.
- Tables and assets: none.

The complete definition is in `jpeg_xs_cpu_encoder.proto`. The width is at least 64 and the height at least 4. `check` rejects a format that is above the highest level, and a codestream that is too small for its headers. The library reports the second error only when it encodes a frame, so `minCodestreamSize` has a limit that is above all measured minimums.

The library has its own threads and queues. The processor sends a frame and waits in the same tick until the library returns it, so there is never more than one frame in the library, and a result always belongs to its tick. The latency is the processing time of one frame, and there is no added frame of delay. Threads shorten this time, because they encode the slices of 16 lines of one frame in parallel. The library also creates two control threads, which use little CPU time. After the creation, the processor and the library allocate no memory for each frame.

The library cannot read v210. The processor converts the picture to planar samples with the kernels of `ix_video`. The library reads these and writes the codestream to the memory of `ix-core`, which copies it into the flow.

The picture header has these values, which follow VSF TR-08:

- The profile is High 444.12. The library would select Main 422.10, which does not allow two vertical wavelet decompositions.
- `selectLevel` selects the lowest level for the size and the rate, and the sublevel for `bits_per_pixel`. VSF TR-08 allows up to 4 bits per pixel. Formats and bit rates above its limits get a higher level.
- The quantizer is uniform, with 5 horizontal and 2 vertical decompositions.
- Raw mode for single packets is off, because the profile does not allow it.

With raw mode off, the library writes some bitplane counts with more bytes than the raw form has, which ISO/IEC 21122-1:2019 C.5.3 does not allow. The library has no setting that prevents this. The decoder of the library and the decoder of `ix-jpeg-xs` do not check the rule, but a strict decoder can reject these codestreams.

The time of `process` for one frame with 3 bits per pixel, with a picture of waves, edges and noise, on a Xeon Gold 5318Y with 16 CPUs in a virtual machine. The frames started every 20 ms. The load average before the measurement was 1.4. The copy into the flow is not included.

| Format | Threads | Mean | Maximum of 300 frames | CPU time for each frame |
|---|---|---|---|---|
| 1920x1080 | 2 | 9.0 ms | 14.8 ms | 17 ms |
| 1920x1080 | 4 | 6.2 ms | 7.6 ms | 21 ms |
| 1920x1080 | 8 | 3.6 ms | 4.0 ms | 20 ms |
| 1920x1080 | 14 | 2.9 ms | 3.6 ms | 23 ms |
| 3840x2160 | 4 | 17.2 ms | 20.8 ms | 57 ms |
| 3840x2160 | 8 | 11.8 ms | 12.4 ms | 64 ms |
| 3840x2160 | 12 | 9.4 ms | 10.2 ms | 66 ms |

1080p50 and 1080p60 fit into a frame period with the default of 4 threads. 2160p50 and 2160p60 need 8 threads on this CPU.

Tests:

- `cargo test -p jpeg-xs-cpu-encoder` tests the checks of the config, and runs the function. It sends the codestreams through the packetizer and the receiver of `ix-rtp`.
- `functions/jpeg-xs-cpu-encoder/processor/test` tests the levels, the picture header, and the smallest codestreams with noise. The codestream must be the same with each number of threads.

### jpeg-xs-cpu-decoder

Decodes a packet flow with JPEG XS to v210 on the CPU, with the same library. The flow can be from `jpeg-xs-cpu-encoder`, `jpeg-xs-encoder` or `rtp`.

- Input and output: `input` is a packet flow, see [packet-flow.md](packet-flow.md), and `output` is on the host.
- Config: `{VideoFormat format; float max_bits_per_pixel = 4; uint32 threads = 4}`. The input flow must have the same format, and a bit rate up to this maximum. `threads` is the number of threads that decode slices, from 1 to 64.
- Parameters: none, so `Params` is an empty message.
- Tables and assets: none.

The complete definition is in `jpeg_xs_cpu_decoder.proto`.

As in the encoder, a frame is sent to the library and returned in the same tick, so the latency is the processing time of one frame. `ix-core` copies the codestream from the flow, the library writes planar samples, and the processor converts them to v210 in the output grain.

The library needs a codestream to create a decoder. The processor creates it in the first tick, and again if the header changes. This took about 1 ms for 1080p, and it allocates memory and starts threads. A new decoder replaces the old one only if it has decoded a frame.

These frames cannot be decoded: damaged ones, those with another size than the format, with an alpha channel, or with another format than 4:2:2 with 10 bits. The output has an invalid grain for each of them, and the function continues. The log has the reason of the first one, and the number of frames when the function decodes again. Damage in the coefficients cannot always be detected, and the grain is then valid with a wrong picture.

The time of `process`, measured as for the encoder and with its codestreams:

| Format | Threads | Mean | Maximum of 300 frames | CPU time for each frame |
|---|---|---|---|---|
| 1920x1080 | 2 | 8.8 ms | 10.8 ms | 18 ms |
| 1920x1080 | 4 | 4.6 ms | 5.5 ms | 16 ms |
| 1920x1080 | 8 | 3.1 ms | 3.7 ms | 17 ms |
| 1920x1080 | 14 | 2.2 ms | 2.6 ms | 18 ms |
| 3840x2160 | 4 | 14.3 ms | 15.7 ms | 48 ms |
| 3840x2160 | 8 | 10.2 ms | 11.3 ms | 56 ms |
| 3840x2160 | 12 | 8.3 ms | 10.2 ms | 57 ms |

1080p50, 1080p60 and 2160p50 fit into a frame period with 4 threads. 2160p60 needs 8 threads on this CPU, because the maximum with 4 threads is almost a frame period.

Tests:

- `cargo test -p jpeg-xs-cpu-decoder` tests the checks of the config, and runs the encoder and the decoder as functions. The decoded pictures are compared with the originals. It also writes damaged codestreams, one with another size, and ones with a changed header to the flow.
- `functions/jpeg-xs-cpu-decoder/processor/test` decodes codestreams with an alpha channel, with 8 bits, and with settings that our encoder does not use. It decodes 3000 codestreams with random damage. The memory after the codestream and the output cannot be accessed. The arguments of the program are the number of damaged codestreams for each size and the first seed.

## Coverage

"Yes" means that the function uses the feature, "partly" that it uses only a part of it.

| Feature | `video-lut` | `video-text` | `audio-matrix` | `video-scale` | `video-mixer` | `multiviewer` |
|---|---|---|---|---|---|---|
| `check` of the config | yes | yes | yes | yes | yes | yes |
| `check_params` with the config | | yes | | partly | | yes |
| Parameters with a time | yes | yes | partly | yes | yes | yes |
| New connection of an input | yes | yes | yes | yes | yes | yes |
| Input with several formats | | | | yes | | yes |
| Several inputs in a loop | | | | | yes | yes |
| Several outputs | | | | yes | yes | |
| Tables, changed rows, snapshots | | yes | yes | | | yes |
| Updates with more than 256 rows | | | yes | | | |
| Raw asset with a description | yes | | | | | yes |
| Message asset | | yes | | | | |
| Rust object, `Bundle` | | yes | | | | partly |
| Required and optional assets | yes | yes | | | | yes |
| Values calculated for a C++ processor | | | | | yes | |
| No output before tables and assets are complete | partly | yes | partly | | | yes |
| Rejected states, restart of the function or the control plane | yes | yes | yes | yes | yes | yes |

These features are not covered by any of the functions:

- Several loops in one function, and a table that several loops share. A delay for audio and video would use them.
- Large strings in the config. A receiver for ST 2110 with an SDP would have one.
- TLS and access control.
- Features that do not exist yet: table updates with a time, asset slots on the GPU, and the status of a processor.

A function that inserts a logo is not in the list, because the other functions cover its features. HTML graphics need a source with a browser engine, which is too much work for a basic test function.

## Gaps in the current code

These gaps were found by reading the code, not with tests.

Needed for one of the functions:

- `Accepts::UpTo` accepts each grain rate. A `follow` loop uses the grain index of the input for the output, so a flow with 25 Hz gets wrong times on an output with 50 Hz. A `follow` loop must therefore use `Accepts::Only` or `Accepts::Within`, but `Setup` does not check this. A `timeline` loop converts the index. `Setup` also does not check that the rate of a `timeline` loop is the rate of its outputs.
- A function cannot report that a parameter selects an optional asset slot that is empty. `check_params` does not get the assets, and an error from the processor ends the process. `video-lut` copies the input without a LUT, but the control plane does not get a message about it.

Needed only for functions with several loops:

- One C++ processor class cannot be used for two loops, because its slot names are constants and each input and output belongs to one loop.
- An asset slot belongs to one loop, so two loops cannot share a font.
- `check` accepts two inputs with the same flow. As described in `core.md`, MXL readers are not thread-safe, so this must be solved first.

Independent of the functions:

- If two asset slots have the same SHA-256, the function fetches the data twice.
- While a table or a required asset is missing, a loop does not check its source, so a closed flow is not reported.
- If the config changes and the new state also has an unknown input, output or slot, the function finds this only after it has stopped the old instance. The planned manifests solve this.
- The conversion of table rows returns the C struct by value, so a row of some hundred kilobytes could overflow the stack.
