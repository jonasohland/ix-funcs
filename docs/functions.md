# Proposed media functions

Proposal, 2026-12-26. `video-lut` is implemented, the others are not. The order of the others is not decided. They are basic functions that are useful in a facility and that together test the management features: parameters, tables, assets, connections and the statuses of an instance. The general architecture is in `design.md`, the core library is in `core.md`.

`functions/video-invert` is a function for tests. It has one input, one output and a schedule, but no tables or assets. Tables are only tested with Rust processors and in `native/test/processor`, not with a C++ processor on a GPU.

## Overview

The order is the recommended one.

| Function | Purpose | Main features under test | Work needed first |
|---|---|---|---|
| `video-lut` | Applies a 3D LUT on the GPU | Raw assets in C++, required and optional slots, scheduled change between two assets | Nothing, it is implemented |
| `video-text` | Draws text on the CPU | Fonts as a Rust object, message assets, tables together with assets | Defaults for strings in table rows |
| `audio-matrix` | Mixes 64 × 64 audio channels on the CPU | Thousands of rows, large updates, gain ramps | Audio inputs and outputs, loops with blocks |
| `video-scale` | Makes two smaller versions of a source on the GPU | Input with several formats, several outputs | A limit for the grain rate in `Accepts::UpTo` |
| `video-mixer` | Cut, mix and wipe between four sources on the GPU | Several inputs in one loop, values calculated in `prepare` | `timeline`, loops with several inputs |
| `multiviewer` | Shows up to 16 sources with labels and tally on the GPU | Large parameter sets, many inputs with different formats | The same as `video-mixer`, and `Select::Latest` |

`video-lut` is first because it is the smallest step from `video-invert` and the first use of assets in a C++ processor. `video-text` tests the most management features that exist today, and its tests need no GPU. `audio-matrix` needs audio in the core, but not `timeline`. `video-scale` can wait until the multiviewer needs its scaler.

## Functions

The messages are sketches, except those of `video-lut`. Field numbers, limits and defaults are left out.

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

- Input and output: `input` and `output`, both on the host.
- Config: `{VideoFormat format; uint32 field_count; repeated uint32 font_sizes}`.
- Parameters: `{bool visible; uint64 cue_start; uint32 cue_size_index; Color color}`. `check_params` compares `cue_size_index` with `font_sizes`.
- Tables: `fields` with `Field {string text; x; y; uint32 size_index; Color color; Source source = TEXT | CLOCK}`. One update can change several fields together, for example a score and its label.
- Assets: `font` is required. It is a `Bundle` that `asset_object` loads into a glyph cache. `cues` is optional. It is loaded with `asset_message` and has up to about 1000 entries `Cue {start_ms; end_ms; text}`.

The processor is in Rust, because a C++ processor does not get the objects of `asset_object` and needs an input or output on the GPU. `prepare` selects the cue from the time of the tick. A crate that renders fonts is a new dependency.

Until table rows can have strings with a default, `text` could be a `repeated` message with at most one entry. The default for strings is the better solution, because the multiviewer also needs it.

Test: the glyphs of a test font are filled rectangles on whole pixels, so the test can calculate the expected output. The test runs in `cargo test` with `mock-control-plane` and `ix-testing`.

### audio-matrix

Mixes each output channel from any of the input channels, for intercom, channel shuffling and monitoring. It is a first step to an audio mixer.

- Input and output: one input and one output with 64 channels each, on the host. With one input, the function does not need `timeline`.
- Config: `{uint32 inputs; uint32 outputs; uint32 block_size}`.
- Parameters: `{bool mute}`.
- Tables: `crosspoints` with 4096 rows `{float gain = 0; uint32 ramp_ms = 5}`, and `outputs` with `{float gain; bool mute}`.
- Assets: none.

The function uses the list of changed rows to start ramps. A ramp must not start again if a snapshot has the same values as before. The processor is in Rust. Audio levels need the status of a processor, which does not exist yet.

Test: with integer sample values and gains of 0, 0.5 and 1, the float sums are exact. The test needs no GPU, but `test-pattern` and `ix-testing` need audio.

### video-scale

Makes two smaller versions of a source for previews, proxies and multiviewers.

- Input and outputs: `input` accepts formats up to 2160p. The outputs are `large` and `small`. All are on the GPU. The number of outputs is fixed, because the slots of a C++ processor are constants.
- Config: `{uint32 max_width; uint32 max_height; Rational rate; Size large; Size small}`. `check` tests the sizes.
- Parameters: `{Rect crop}`.
- Tables and assets: none.

This function tests the connection to a flow with another size, and the status `STATE_NOT_ACCEPTED` for an input that accepts several formats. The scaler is a new step in `native/av`, which the multiviewer also uses.

Test: scaling by 2:1 and 4:1 with an integer box filter is compared with a calculation on the CPU in `test-pattern`.

### video-mixer

Cuts, mixes and wipes between sources, with a program and a preview output.

- Inputs and outputs: four inputs with one format, and the outputs `program` and `preview`. All are on the GPU.
- Config: `{VideoFormat format}`.
- Parameters: `{program; preview; Transition {from; to; start; duration; type}}`.
- Tables and assets: none in the first version.

This function tests aligned inputs, an input that fails while the others work, and values that `prepare` calculates for each tick. Besides `timeline` and loops with several inputs, it needs the replacement of missing grains, `Inputs::skip`, and a field for the deadline in `control.proto`.

Test: after a cut, the output is identical to the selected input. For a mix of two flat pictures with a defined integer rounding, the test calculates the value of each grain from its index.

### multiviewer

Shows up to 16 sources with labels and tally. `core.md` has more details in the section Multiviewer.

- Inputs and output: up to 16 inputs with different formats and one output, on the GPU.
- Config: the format of the output and the largest size of an input.
- Parameters: the `Layout` from `c-api.md`.
- Tables: `tiles` with `{string label; tally; alarm}`.
- Assets: an optional background picture and a glyph atlas. Both are raw data, because a C++ processor cannot use a font from `asset_object`.

Level meters also need audio. For a background picture in 2160p, asset slots on the GPU are useful.

Test: flat sources with tiles on whole pixels.

## Coverage

"Yes" means that the function uses the feature, "partly" that it uses only a part of it.

| Feature | `video-lut` | `video-text` | `audio-matrix` | `video-scale` | `video-mixer` | `multiviewer` |
|---|---|---|---|---|---|---|
| `check` of the config | yes | yes | yes | yes | yes | yes |
| `check_params` with the config | | yes | | partly | yes | yes |
| Parameters with a time | yes | yes | partly | yes | yes | yes |
| New connection of an input | yes | yes | yes | yes | yes | yes |
| Input with several formats | | | | yes | | yes |
| Several inputs in a loop | | | | | yes | yes |
| Several outputs | | | | yes | yes | |
| Tables, changed rows, snapshots | | yes | yes | | | yes |
| Updates with more than 256 rows | | | yes | | | |
| Raw asset with a description | yes | | | | | yes |
| Message asset | | yes | | | | |
| Rust object, `Bundle` | | yes | | | | |
| Required and optional assets | yes | yes | | | | partly |
| Values calculated for a C++ processor | | | | | yes | yes |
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

- Table rows cannot have text. Each field of a row needs a default, but `ix-codegen` rejects `(ix.default)` for strings and bytes. `video-text` and `multiviewer` need this.
- `Accepts::UpTo` accepts each grain rate. A `follow` loop uses the grain index of the input for the output, so a flow with 25 Hz gets wrong times on an output with 50 Hz. `video-scale` needs a limit for the rate.
- The `mock-control-plane` program sends only default rows for tables. `test-pattern` has only 1080p50.
- A function cannot report that a parameter selects an optional asset slot that is empty. `check_params` does not get the assets, and an error from the processor ends the process. `video-lut` copies the input without a LUT, but the control plane does not get a message about it.

Needed only for functions with several loops:

- One C++ processor class cannot be used for two loops, because its slot names are constants and each input and output belongs to one loop.
- An asset slot belongs to one loop, so two loops cannot share a font.
- `check` accepts two inputs with the same flow. As described in `core.md`, MXL readers are not thread-safe, so this must be solved first.

Independent of the functions:

- If two asset slots have the same SHA-256, the function fetches the data twice.
- `Setup::table` and `Setup::asset_message` have no check across fields. For example, a cue that ends before it starts is accepted.
- While a table or a required asset is missing, a loop does not check its source, so a closed flow is not reported.
- If the config changes and the new state also has an unknown input, output or slot, the function finds this only after it has stopped the old instance. The planned manifests solve this.
- `asset_message` returns the converted struct by value. A very large struct could overflow the stack. This has not been tested, and it limits the number of cues in `video-text`.
