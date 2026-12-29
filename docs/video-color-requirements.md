# Requirements for `video-color`

Draft, 2026-12-29. `video-color` is a media function that corrects the color of a live video signal. This document has the requirements for version 1. Nothing is implemented yet. The general architecture is in `design.md`, and the existing functions are in `functions.md`.

## Purpose

Version 1 is for these uses:

- Correction of an incoming feed with wrong levels, a color cast or wrong saturation.
- Basic matching of cameras, by an operator who watches the picture.
- A camera look or a conversion between SDR and HDR with a 3D LUT, after the correction.

It does not replace the paint controls of a camera. Controls such as knee and multi-axis correction are listed in "Not in version 1".

## Inputs, outputs and config

- One input `input` and one output `output`, both on the GPU.
- Config: `{VideoFormat input; VideoFormat output}`. The pixel format is v210. The size and the rate must be the same. The color space, the transfer characteristic and the range can be different. `check` compares the formats, as in `video-lut`.
- SDR, HLG and PQ are accepted.
- The loop is a `follow` loop. The function uses only the current grain, so it adds no delay of a complete grain.

## Processing

The order of the steps is fixed:

1. Convert the samples to Y'CbCr, where black is 0 and the nominal white is 1. The chroma of odd pixels is interpolated, as in `applyLut`.
2. Proc amp.
3. Convert to R'G'B' with the color space of the input.
4. Lift, gamma and gain.
5. 3D LUT, if one is selected.
6. Clip.
7. Convert to Y'CbCr with the color space of the output, round and pack.

All steps are calculated in 32-bit floating point in one kernel. The values are rounded only in step 7.

The steps 2 and 4 work on the non-linear signal. The same setting therefore has a different effect on SDR, HLG and PQ. A gain on a PQ signal is not a change of exposure.

Values below 0 and above 1 are kept in all steps except the clip and the LUT. For the LUT, this depends on `lut_input`. In step 7, samples are limited to the code values that the range of the output allows, for example 4 to 1019 for narrow range.

### Proc amp

| Parameter | Default | Range | Effect |
|---|---|---|---|
| `luma_gain` | 1 | 0 to 2 | Factor for Y' |
| `black` | 0 | -1 to 1 | Is added to Y' after the gain |
| `saturation` | 1 | 0 to 2 | Factor for Cb and Cr |
| `hue` | 0 | -180 to 180 | Rotation of Cb and Cr in degrees |

```
Y'  = Y' * luma_gain + black
Cb' = saturation * (Cb * cos(hue) - Cr * sin(hue))
Cr' = saturation * (Cb * sin(hue) + Cr * cos(hue))
```

`luma_gain` does not change Cb and Cr. To change the level of the complete picture, the operator uses the master gain in the next step.

### Lift, gamma and gain

Each control has a master value and a value for red, green and blue.

| Parameter | Default | Range of each value | Combination of master and channel |
|---|---|---|---|
| `lift` | 0 | -0.5 to 0.5 | Sum |
| `gamma` | 1 | 0.125 to 8 | Product |
| `gain` | 1 | 0 to 2 | Product |

For each channel, with the combined values:

```
lifted = x + lift * (1 - x)
curved = lifted > 0 ? lifted ^ (1 / gamma) : lifted
result = curved * gain
```

Lift changes black and keeps the nominal white. Gain changes white and keeps black if the lift is 0. A gamma above 1 makes the midtones brighter. Values that are not positive are not changed by gamma, because the power is not defined for them.

### 3D LUT

- The assets `lut_a` and `lut_b` are optional and have the format of the message `Lut` in `video_lut.proto`.
- The parameter `lut` selects `NONE`, `A` or `B`. The default is `NONE`.
- The LUT gets R'G'B' of the input and returns R'G'B' of the output. It is interpolated between four entries, with `lookUp` in `lut.hpp`.
- The parameter `lut_input` selects what happens to values outside of 0 to 1, see "Values outside of the LUT".
- If the color space or the transfer characteristic of the two formats is different, `check_params` rejects `NONE`. A different range alone needs no LUT.
- If the selected slot is empty, the other steps are still applied, and the processor writes a warning to the log. If the formats have different colors, the picture has wrong colors until the LUT is active. This is accepted, so both slots stay optional and the output does not wait for a LUT.
- To change a LUT at an exact time, the control plane loads the new one in the slot that is not in use and then schedules the change of `lut`. `lut_input` is in the same parameter set, so it can change at the same grain.

#### Values outside of the LUT

`lut_input` has four modes. In the formulas, `x` is the R'G'B' input, `limited` is `x` with each channel limited to 0 to 1, and `L` is the interpolated LUT.

| Mode | Result |
|---|---|
| `LIMIT` (default) | `L(limited)` |
| `ADD_REMAINDER` | `L(limited) + (x - limited)` |
| `EXTRAPOLATE` | `L(limited)`, continued with the slope at the edge of the LUT |
| `RANGE` | `L((x - input_min) / (input_max - input_min))`, with each channel of the position limited to 0 to 1 |

- `LIMIT`: super-whites and sub-blacks are lost.
- `ADD_REMAINDER`: the remainder is added to each channel without the look. A black-and-white LUT can therefore get a color tint, and a LUT that limits white no longer does so. The mode is not suitable if the LUT converts to another color space or transfer characteristic.
- `EXTRAPOLATE`: for each channel of `x` outside of 0 to 1, the slope is the difference between `L(limited)` and the LUT one grid step further inside on this axis, divided by the size of the step. The slope is multiplied by the distance of `x` from the edge, and the results of all axes are added to `L(limited)`. This needs up to three more lookups. A steep edge amplifies noise.
- `RANGE`: the first and last entries of each axis are the outputs for `input_min` and `input_max`. The LUT must be made for this range. Values outside of it are limited.

| Parameter | Default | Range |
|---|---|---|
| `input_min` | 0 | -1 to 0 |
| `input_max` | 1 | 1 to 4 |

`input_min` and `input_max` are only used by `RANGE`. With their defaults, `RANGE` is the same as `LIMIT`.

The entries of the LUT always have the scale in which 0 is black and 1 is the nominal white, and they can be outside of 0 to 1. A LUT file for the complete 10-bit code range has the values 0 to 1 for the codes 0 to 1023. For narrow range, `input_min` is then -64 / 876, about -0.0731, and `input_max` is 959 / 876, about 1.0947. The control plane converts each value `v` of the file to `(1023 * v - 64) / 876` if the output also has narrow range.

### Clip

| Parameter | Default | Values |
|---|---|---|
| `clip` | `OFF` | `OFF`, `EBU_R103`, `CUSTOM` |
| `clip_min` | 0 | -0.07 to 0.5, only for `CUSTOM` |
| `clip_max` | 1 | 0.5 to 1.1, only for `CUSTOM` |
| `soft_clip` | false | Rolls off the values before the maximum |
| `soft_clip_start` | 0.9 | 0.5 to 1.1, below the maximum |

The clip limits R', G' and B' separately. Y' is a weighted mean of them, so it is then within the same limits.

`EBU_R103` uses the preferred range of EBU R 103 version 3.0. This is 20 to 984 in 10-bit narrow range, or about -0.0502 to 1.0502.

With `soft_clip`, values above the start are calculated as follows. The curve has the slope 1 at the start and does not exceed the maximum.

```
room   = max - start
result = max - room * exp(-(x - start) / room)
```

`check_params` rejects a `soft_clip_start` that is not below the maximum in use. It ignores the values that the selected mode does not use.

The clip is the last step before the conversion to samples, because EBU R 103 advises against legalizing before other processing. It is off by default, because the same document warns that legalizers can cause visible artifacts.

The output is 4:2:2. An odd pixel is displayed with interpolated chroma, so its R'G'B' values can be slightly outside of the limits at sharp edges.

## Bypass and neutral settings

- If `enabled` is false, the steps 2 and 4 are skipped. The LUT and the clip stay active, so a conversion to another format is still correct.
- If the formats are the same, no LUT is selected, the clip is off, and the correction is neutral or bypassed, the output samples are identical to the input samples.
- The default parameters are neutral.

## Range warnings

The function sends a warning to the control plane if the output is outside of the preferred range of EBU R 103.

- The measurement uses R', G', B' and Y' after the clip, before the conversion to samples. It is also active if the correction is bypassed or the clip is off.
- A pixel is out of range if one of these values is below -0.0502 or above 1.0502, the limits of `EBU_R103`.
- The warning starts when more than 1% of the pixels of a grain are out of range. This is the limit in EBU R 103. It ends when no grain was above the limit for one second.
- The function reports the start and the end of the warning, each with the TAI time of the grain. While the warning is active, it reports the highest percentage of pixels out of range once per second.
- The measurement does not change or delay the output.

EBU R 103 also recommends a spatial filter before the measurement. Version 1 does not have it, so noise and short overshoots are counted.

The API for status from a function does not exist yet. It is added before or together with this function.

## Changes of parameters

- All parameters can change without an interruption of the output. A change applies to complete grains.
- A change at a TAI time is a parameter set in the schedule.
- Moving controls are sent as complete states without a ramp.
- A ramp is part of the parameters: `Ramp {Correction from; uint64 start; uint32 duration_ms}`. `duration_ms` is 0 to 60000, and 0 means that there is no ramp. `Correction` has the values of the proc amp and of lift, gamma and gain.
- `prepare` calculates the values from the TAI time of the grain, so a lost grain does not delay the ramp. Each value changes linearly. Before `start`, the values of `from` are used.
- A ramp that has ended has no effect and can stay in later parameter sets with the same correction.
- `enabled`, the LUT and the clip do not have a ramp.

The control plane stores presets and copies settings between instances. The function has no presets of its own.

## Parameters

This is a sketch of the messages without the limits. The fields of `Correction` that are not set have their neutral values.

```proto
message Params {
  optional bool enabled = 1;
  Correction correction = 2;
  Ramp ramp = 3;
  optional LutSlot lut = 4;
  LutInput lut_input = 5;
  Clip clip = 6;
}

message LutInput {
  optional LutInputMode mode = 1;
  optional float input_min = 2;
  optional float input_max = 3;
}

message Correction {
  optional float luma_gain = 1;
  optional float black = 2;
  optional float saturation = 3;
  optional float hue = 4;
  Lift lift = 5;
  Gamma gamma = 6;
  Gain gain = 7;
}
```

`Lift`, `Gamma` and `Gain` each have the fields `master`, `red`, `green` and `blue`. They are separate messages because their defaults and limits are different.

`LutInput` has an enum and not a `oneof`, because one field of a `oneof` must be set. `LIMIT` could then not be the default.

## Tests

On the CPU, in `native/test/av`:

- Neutral settings keep all samples, including those below black and above the nominal white.
- Each control is compared with a separate calculation, with a tolerance of one code value.
- Lift keeps white, and gain keeps black.
- The limits of the parameters do not cause NaN or infinite values.
- A LUT that changes nothing keeps values outside of 0 to 1 with `ADD_REMAINDER` and `EXTRAPOLATE`, and with `RANGE` if they are within its limits. With `LIMIT`, they become 0 or 1.
- For values from 0 to 1, `LIMIT`, `ADD_REMAINDER` and `EXTRAPOLATE` have the same result.
- `ADD_REMAINDER` and `EXTRAPOLATE` are continuous at 0 and 1, also if several channels are outside.
- The number of pixels out of range is correct for pictures with a known number of them, including 1% exactly.
- With a clip, no channel exceeds the limits before the conversion to samples. The soft clip is continuous at its start.

In Rust:

- The calculation of the ramp before, during and after its duration.
- The rules of `check` and `check_params`.
- The start and the end of the range warning.

On a GPU, in `native/test/gpu` and `functions/video-color/test/run.sh`:

- The results are the same as on the CPU, with a tolerance of one code value.
- An instance with neutral settings has an output that is identical to its input.
- A scheduled change of the correction and of the LUT starts at the exact grain.

## Not in version 1

Planned for a later version:

- White knee and black stretch.
- Exposure and white balance in linear light, with color temperature and tint.
- A 3x3 matrix.
- Correction of the hue and saturation of 12 or 16 color axes.

Not planned for this function: frame synchronization, detail, noise reduction, test patterns, and a conversion between SDR and HDR without a LUT.

## Sources

- Cobalt Digital, data sheet of the 9980-CSC-3G: ranges of gain, gamma, saturation and clip.
- Imagine Communications, Selenio Network Processor User Guide, release 3.0, "Video Tab: Color Adjustment" and "Video Tab: 3D LUT Control and Status": controls and the position of the LUT after the correction.
- EBU R 103, version 3.0, May 2020: signal range and legalizers.
