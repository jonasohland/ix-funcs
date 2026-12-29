# C API between the core and C++ processors

Rough draft, 2026-12-24. The core is described in `core.md`. The split between Rust and C++ and the generator are agreed. The calls in this document are proposed. They are implemented in `native/capi`, except for status, data and assets on the GPU. `functions/video-invert`, `functions/video-lut`, `functions/audio-matrix`, `functions/multiviewer`, `functions/video-mixer` and `functions/video-scale` use them. `video-mixer` has values and several inputs. `multiviewer` has 16 inputs, a table and assets. `video-lut` has assets, and `audio-matrix` has audio and tables and runs on the CPU. The generator is `crates/ix-codegen`.

A processor is the C++ part of a loop. It gets the inputs, outputs and parameters of one tick and does the processing. Loops, flows, connections, the schedule and events are in Rust and are not part of this API. A media function without C++ code does not use it.

The API has three parts, which are all in `ix/capi.h`:

- The processor type, which each processor implements.
- The GPU helper, a small C++ library that makes the CUDA calls for the core. The core decides when they are made and owns the handles.
- The log handler, see "Log".

## Generated structs

Structs that Rust and C++ share are defined as protobuf messages. A generator reads the `.proto` files at build time and writes:

- A C header with plain structs. The processor includes it and does not need protobuf.
- The Rust conversion from the protobuf messages to the structs, including the checks of limits. The conversion of a status struct back to a message does not exist yet.

`bindgen` creates the Rust types from the C headers, so both sides have the same memory layout. Both are always built together into one binary, so the structs need no versions. Compatibility rules apply only to the messages that the control plane uses: field numbers are not reused, and new fields have a default.

| Struct | Content | Used by the control plane |
|---|---|---|
| Config | Fixed when the instance is created | Yes |
| Params | Set by the control plane | Yes |
| Rows of tables | Set by the control plane, one struct for each row | Yes |
| Descriptions of assets | Set by the control plane | Yes |
| Values | Calculated by `prepare` for each tick | No |
| Status | Written by the processor, for example audio levels | Yes |

Values and the enums with the positions of the inputs and outputs are in a separate `.proto` file, which the control plane does not use.

A message is converted if it has the option `(ix.native)`, or if a converted message in the same file contains it. The options are in `proto/ix/options.proto`. `ix.video_invert.v1.Config` becomes `ix_video_invert_config`: the version is not part of the C name.

| Protobuf | C |
|---|---|
| `repeated` | Fixed array, and a count with the suffix `_count`. `(ix.max_count)` is the maximum |
| `optional` | The value of `(ix.default)` if the field is not set. Without a default, a message without the field is rejected |
| Message field | If it is missing, all its fields get their defaults. If one of them has no default, the message is rejected |
| `oneof` | Tag and anonymous union. The tag has the name of the `oneof`. One field must be set |
| Enum | `uint32_t`, and a C enum with the values. The value 0 must be `..._UNSPECIFIED` and is rejected |
| `string` | `char` array that ends with 0. `(ix.max_length)` is the maximum length in bytes, and `(ix.default)` is possible |
| `bytes` | `uint8_t` array and a count, with `(ix.max_length)`. A default is not possible |

`(ix.min)` and `(ix.max)` are limits for numbers, and both are allowed values. A limit of a `float` is rounded to the nearest `float`. NaN and infinity are always rejected. `(ix.default)` is written as a string for all types, for example `"1.5"`, `"true"` or `"PIXEL_V210"`, and is checked in the build.

The conversion writes directly into the memory of the struct. `to_native` returns the struct by value, and `to_boxed_native` allocates it on the heap, for structs that are too large for the stack.

The build fails for these definitions:

- Scalar field without `optional`, because a missing value cannot be distinguished from 0.
- `map` and recursive messages.
- `repeated` with `string` or `bytes`, and `bytes` in a `oneof`. A message with the field can be used instead.
- `repeated`, `string` or `bytes` without a maximum.
- Names that are keywords in C, C++ or Rust.

If a processor needs a different struct than the message from the control plane, the function defines a second message for it and a conversion written by hand.

### Example

Parameters of a multiviewer whose tiles can have level meters on top of the picture. `functions/multiviewer` has no level meters and overlays, and its messages are in `multiviewer.proto`.

```proto
message Layout {
  option (ix.native) = true;

  repeated Tile tiles = 1 [(ix.max_count) = 16];  // drawing order
}

message Tile {
  optional uint32 input = 1 [(ix.max) = 15];
  Rect area = 2;                                  // fraction of the output
  Rect crop = 3;                                  // fraction of the input
  optional float opacity = 4 [(ix.default) = "1", (ix.min) = 0, (ix.max) = 1];
  Border border = 5;
  repeated Overlay overlays = 6 [(ix.max_count) = 4];
}

message Overlay {
  Rect area = 1;                                  // fraction of the tile
  oneof kind {
    LevelMeter meter = 2;
    Label label = 3;
  }
}

message LevelMeter {
  optional uint32 audio_input = 1 [(ix.max) = 15];
  repeated uint32 channels = 2 [(ix.max_count) = 16];
  optional Scale scale = 3;
  optional Ballistics ballistics = 4;
  repeated ColorZone zones = 5 [(ix.max_count) = 4];
}
```

A similar message is in the tests of the generator. The area of a meter is relative to its tile, so the meter moves and scales with it. The C struct of the complete layout has about 10 KB.

### Checks

The generated code checks limits, counts and required fields. An error has the path of the field, for example `tiles[1].overlays[0].meter.channels[1]: 64 is above the maximum 63`. Rules that depend on several fields or on a connection are written by hand in Rust. Rules for the fields are in `MediaFunction::check` and `MediaFunction::check_params`, for example that a tile uses an input that the config has. Rules for the rows of a table and for message assets are in the functions that `Setup::table` and `Setup::asset_message` get. `check_params` does not get the connected flows. A complete set is checked before it is added to the schedule, so a processor only gets valid parameters.

A flow can be connected or replaced after this check. A channel can then be missing, and the input provides silence for it.

## Separation from the C++ code

The C functions are a thin layer on top of C++ code that does not know them:

| Directory | Content | Can include |
|---|---|---|
| `native/include/ix/types.h` | Plain data that Rust and C++ share: memory layouts, frames, ticks | Nothing else |
| `native/include`, `native/log`, `native/gpu`, `native/av` | C++ classes and functions, which report errors with exceptions | `types.h` |
| `native/capi` | C functions, status codes, handles, and the template that adapts a processor class | Everything |
| `functions/<name>/processor` | The processor class | C++ headers, generated structs |
| `functions/<name>/processor/capi` | The exported symbol of the processor | Everything |

The code in the `capi` directories only converts: handles to objects, C structs to C++ types, and exceptions to status codes. It has no processing and makes no CUDA calls.

CMake enforces this. The headers in `native/capi` belong to the library `ix_capi`, and only libraries whose name ends with `_capi` link to it. Other C++ code that includes them does not compile.

The C++ code can use the plain data in `types.h` and the generated structs directly. A second definition of the same data in C++ would have to be kept equal by hand.

Shared messages such as `ix.v1.VideoFormat` are in `proto/ix/v1/media.proto`, with the header `ix/v1/media.native.h`. A video format is what the control plane configures. `ix_video_layout` in `types.h` is how a frame is stored in memory, including its strides, and Rust calculates it from the format or the flow. `ix_video_color` has the color space, transfer characteristic and range of a frame. It is separate from the layout, because two frames with different colors can have the same layout.

## Headers

`ix/types.h`:

```c
/* Plain data that Rust and C++ share. This header has no functions and no handles. */

#include <stddef.h>
#include <stdint.h>

typedef enum ix_location
{
    IX_LOCATION_HOST,
    IX_LOCATION_GPU,
} ix_location;

typedef enum ix_media
{
    IX_MEDIA_VIDEO,
    IX_MEDIA_AUDIO,
    IX_MEDIA_DATA,
} ix_media;

/* How a frame is stored in memory. */
typedef struct ix_video_layout
{
    uint32_t pixel; /* ix_pixel */
    uint32_t width;
    uint32_t height;
    uint32_t strides[2]; /* bytes, the second plane is the alpha channel */
} ix_video_layout;

/* The values of the enums in ix/v1/media.native.h. */
typedef struct ix_video_color
{
    uint32_t colorspace; /* ix_colorspace */
    uint32_t transfer;   /* ix_transfer */
    uint32_t range;      /* ix_range */
} ix_video_color;

typedef struct ix_video_frame
{
    ix_video_layout layout;
    void const* planes[2];
    ix_video_color color;
    ix_event* ready; /* after the copy to the GPU, or null */
} ix_video_frame;

typedef enum ix_input_state
{
    IX_INPUT_LIVE,
    IX_INPUT_REPEATED,
    IX_INPUT_REPLACED,
    IX_INPUT_SKIPPED,
    IX_INPUT_UNCONNECTED,
} ix_input_state;

typedef struct ix_tick
{
    uint64_t index;
    uint64_t time; /* TAI, nanoseconds */
} ix_tick;

/* The rows of a table are an array of the C struct of its message. */
typedef struct ix_table
{
    void const* rows;
    uint32_t row_count;
    uint32_t const* changed; /* indexes, can have duplicates. Null if all rows can have changed */
    uint32_t changed_count;
} ix_table;

typedef struct ix_asset
{
    void const* info; /* the C struct of the description, or null */
    void const* data; /* null if the slot is empty */
    size_t size;
    uint64_t version; /* changes with each asset in the slot */
} ix_asset;

typedef struct ix_completion
{
    uint32_t finished; /* incremented for each signal */
    uint32_t* wake;    /* then incremented, with a futex wake */
} ix_completion;

typedef enum ix_log_level
{
    IX_LOG_LEVEL_ERROR,
    IX_LOG_LEVEL_WARN,
    IX_LOG_LEVEL_INFO,
    IX_LOG_LEVEL_DEBUG,
    IX_LOG_LEVEL_TRACE,
} ix_log_level;

typedef enum ix_log_interest
{
    IX_LOG_INTEREST_UNKNOWN,   /* the site is not registered yet */
    IX_LOG_INTEREST_NEVER,
    IX_LOG_INTEREST_SOMETIMES,
} ix_log_interest;

/* One log statement in the source code. It exists until the process ends. */
typedef struct ix_log_site
{
    char const* target;
    char const* file;
    uint32_t line;
    uint32_t level;
    uint32_t interest;    /* atomic, written by the handler */
    void const* callsite; /* belongs to the handler */
} ix_log_site;
```

`ix/capi.h`:

```c
/* The functions between Rust and C++. Only code in capi directories includes this header. */

#include <stddef.h>
#include <stdint.h>

#include <ix/types.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum ix_status
{
    IX_OK = 0,
    IX_ERR_INVALID_ARGUMENT,
    IX_ERR_OUT_OF_MEMORY,
    IX_ERR_GPU,
    IX_ERR_INTERNAL,
    IX_ERR_INVALID_INPUT, /* only from finish */
} ix_status;

typedef struct ix_error
{
    char message[256];
} ix_error;

/* Media */

typedef struct ix_video_input
{
    ix_video_frame const* frames; /* the frame at the position */
    uint32_t before;              /* frames[-before] to frames[after] are valid */
    uint32_t after;
    float phase;
} ix_video_input;

typedef struct ix_audio_input
{
    float const* const* channels; /* first sample of the tick */
    uint32_t channel_count;
    uint32_t sample_count;
    uint32_t before;
    uint32_t after;
} ix_audio_input;

typedef struct ix_data_input
{
    uint8_t* data; /* a copy, which the processor can change */
    size_t capacity; /* the maximum size */
    size_t size;
} ix_data_input;

typedef struct ix_input
{
    uint32_t media;
    uint32_t state;
    int64_t age_ns;
    union
    {
        ix_video_input video;
        ix_audio_input audio;
        ix_data_input data;
    };
} ix_input;

typedef struct ix_video_output
{
    ix_video_layout layout;
    void* planes[2];
    ix_video_color color; /* of the output format */
} ix_video_output;

typedef struct ix_audio_output
{
    float* const* channels;
    uint32_t channel_count;
    uint32_t sample_count;
} ix_audio_output;

typedef struct ix_data_output
{
    uint8_t* data;
    size_t capacity;
    size_t size; /* set by process */
} ix_data_output;

typedef struct ix_output
{
    uint32_t media;
    union
    {
        ix_video_output video;
        ix_audio_output audio;
        ix_data_output data;
    };
} ix_output;

/* Processor */

typedef struct ix_processor ix_processor;
typedef struct ix_stream ix_stream;

typedef struct ix_slot
{
    char const* name;
    uint32_t media;
    uint32_t location;
} ix_slot;

typedef struct ix_table_slot
{
    char const* name;
    size_t row_size;
} ix_table_slot;

typedef struct ix_asset_slot
{
    char const* name;
    uint32_t location;
    size_t info_size;   /* 0 if the assets have no description */
    size_t object_size; /* 0 if the assets are raw data */
} ix_asset_slot;

typedef struct ix_process_info
{
    ix_tick tick;
    void const* params;
    void const* values;
    ix_input const* inputs;
    ix_output* outputs;
    ix_table const* tables;
    uint64_t tables_version; /* of the last update */
    ix_asset const* assets;
    ix_stream* stream; /* null if the processor has no GPU slot */
} ix_process_info;

typedef struct ix_processor_type
{
    char const* name;
    ix_slot const* inputs;
    size_t input_count;
    ix_slot const* outputs;
    size_t output_count;
    ix_table_slot const* tables;
    size_t table_count;
    ix_asset_slot const* assets;
    size_t asset_count;
    size_t config_size;
    size_t params_size;
    size_t values_size;
    size_t status_size;

    ix_status (*create)(void const* config, int32_t gpu, ix_processor** processor, ix_error* error);
    ix_status (*process)(ix_processor* processor, ix_process_info const* info, ix_error* error);
    ix_status (*finish)(ix_processor* processor, ix_error* error); /* can be null */
    void (*read_status)(ix_processor* processor, void* status);
    void (*destroy)(ix_processor* processor);
} ix_processor_type;

/* GPU helper */

ix_status ix_gpu_alloc(int32_t gpu, ix_location location, size_t size, void** memory, ix_error* error);
void ix_gpu_free(int32_t gpu, ix_location location, void* memory);
ix_status ix_gpu_register(int32_t gpu, void* memory, size_t size, ix_error* error);
void ix_gpu_unregister(int32_t gpu, void* memory);

ix_status ix_event_create(int32_t gpu, ix_event** event, ix_error* error);
void ix_event_destroy(ix_event* event);

ix_status ix_stream_create(int32_t gpu, ix_stream** stream, ix_error* error);
ix_status ix_stream_copy(ix_stream* stream, void* target, void const* source, size_t size, ix_error* error);
ix_status ix_stream_signal(ix_stream* stream, ix_completion* completion, ix_error* error);
ix_status ix_stream_record(ix_stream* stream, ix_event* event, ix_error* error);
ix_status ix_stream_wait(ix_stream* stream, ix_event* event, ix_error* error); /* does not block */
ix_status ix_stream_check(ix_stream* stream, ix_error* error);
void ix_stream_destroy(ix_stream* stream); /* waits for the work */

/* Log */

typedef struct ix_log_handler
{
    void (*register_site)(ix_log_site* site);
    void (*write)(ix_log_site const* site, char const* message, size_t length);
} ix_log_handler;

/* The first call sets the handler, and later calls have no effect. The handler can be called from any thread. */
void ix_log_set_handler(ix_log_handler const* handler);

#ifdef __cplusplus
}
#endif
```

Each processor exports one symbol, for example `ix_processor_type const* ix_video_mixer(void)`. The Rust code that calls a processor is the same for all functions.

## Processor

- `create` allocates all memory that the processor needs, including its GPU memory. It can take a long time and is called before the loops start.
- `process` does the work of one tick. A CPU step is finished when it returns. A GPU step adds its work to the stream and returns.
- The core copies GPU inputs in another stream, and `ready` in `ix_video_frame` is the event after the copy. The C++ adapter lets the stream wait for all inputs before it calls `process`. A processor with `static constexpr bool waitsForInputs = true` instead calls `ix::waitFor(stream, input)` before the first work that uses an input, so that this work can start while other inputs are still copied. `multiviewer` does this.
- A processor without a slot on the GPU gets no stream, and its method `process` in C++ has no argument for it. It is created with `Native::on_host`. The GPU helper is in the separate library `ix_capi_gpu`, so such a function does not link to CUDA.
- `finish` is called after the work of the tick has finished and before the outputs are committed. It does not block. A processor uses it to check results that the GPU has written, and an error ends the process, so a wrong output is not committed. If the method throws `ix::InvalidInput`, the status is `IX_ERR_INVALID_INPUT`. The outputs are then committed as invalid, and the loop continues. It is null if the class has no method `finish`.
- An output with data is in host memory. `process` sets its size, also if the GPU writes the data later. If the size is 0, the loop fails and nothing is written. An input with data is also in host memory.
- `read_status` is called after the work of the tick has finished. It is null if the processor has no status.
- `destroy` is called after all GPU work has finished.

`create` runs on another thread than `process`. Calls for one processor never overlap. The code that adapts a C++ class to this API sets the CUDA device of the thread before each call.

At startup, the core compares `config_size`, `params_size`, `values_size` and `status_size` with its own structs, and the slots with the declaration of the loop. The inputs, outputs, tables and assets in `ix_process_info` have the order of the slots. The sizes of the rows, descriptions and objects are compared in the same way.

The rows of tables are always in host memory. If a GPU step needs them, the processor copies the changed rows to its own memory. If a processor needs an asset in another form, such as a texture, it allocates the memory for it in `create`, for example with `ix::GpuMemory`, and adds the copy to the stream when `version` has changed.

A processor in C++ is a class. It uses only C++ types and the generated structs:

```cpp
class VideoInvert
{
public:
    using Config = ix_video_invert_config;
    using Params = ix_video_invert_params;
    using Values = ix::None;
    using Status = ix::None;

    static constexpr ix::Slot inputs[] = {{"input", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};
    static constexpr ix::Slot outputs[] = {{"output", IX_MEDIA_VIDEO, IX_LOCATION_GPU}};

    explicit VideoInvert(Config const& config);

    void process(ix::Tick const& tick, Params const& params, Values const& values, ix::Inputs in, ix::Outputs out, ix::Stream& stream);
};

void VideoInvert::process(ix::Tick const&, Params const& params, Values const&, ix::Inputs in, ix::Outputs out, ix::Stream& stream)
{
    ix::av::invert(stream, in[0].video<ix::Gpu>(), out[0].video<ix::Gpu>(), params.enabled);
}
```

A processor with tables also declares them. `process` then has the argument `ix::Tables` after the values:

```cpp
static constexpr ix::TableSlot tables[] = {ix::tableSlot<ix_mixer_channel>("channels")};

auto const channels = tables.get<ix_mixer_channel>(0);
channels.forEachChanged([&](std::uint32_t index, ix_mixer_channel const& channel) { ... });
```

`channels.rows` has all rows. `forEachChanged` calls the function for all rows if all of them can have changed.

A processor with assets declares their slots, and `process` has the argument `ix::Assets` after the tables:

```cpp
static constexpr ix::AssetSlot assets[] = {
    ix::assetSlot<ix_grade_lut>("lut", IX_LOCATION_HOST), ix::objectSlot<ix_grade_zones>("zones")};

auto const lut = assets.get<ix_grade_lut>(0);         // lut.info and lut.data
auto const* zones = assets.object<ix_grade_zones>(1); // null if the slot is empty
if (assets.version(0) != copiedVersion) { ... }
```

`assetSlot` is for data with a description, which Rust declares with `asset` or `asset_converted`, and `objectSlot` for the C struct of a message. Slots that Rust declares with `asset_object` are not passed to C++.

The concept `ix::Processor` checks the members of the class at compile time. `video<ix::Gpu>` checks in debug builds that the slot is declared with this location. The class can be tested without Rust and without the C functions.

The file in `capi` creates the C functions from the class:

```cpp
ix_processor_type const* ix_video_invert()
{
    static constexpr auto type = ix::capi::ProcessorType<VideoInvert>::make("video-invert");
    return &type;
}
```

## GPU helper

The functions call `ix::Stream` and the memory functions in `ix/gpu.hpp`.

- `ix_gpu_alloc` allocates GPU memory or registered host memory. `ix_gpu_register` registers existing host memory, such as the second mapping of a flow.
- `ix_stream_copy` copies between host and GPU in both directions.
- `ix_stream_signal` adds a host function to the stream. It increments `finished`, then the counter that `wake` points to, and wakes the thread that waits for this counter. The core compares `finished` with the number of signals that it has added.
- `ix_stream_record` sets an event after the work that is in the stream so far. `ix_stream_wait` lets later work in a stream start after the event, which can be in another stream.
- `ix_stream_check` returns an error if work in the stream has failed. It does not wait. Work that is not finished is not an error.

## Memory and lifetime

- `params`, `values` and all structs in `ix_process_info` are valid until `process` returns. A GPU step that needs them later passes them by value to the kernel or copies them.
- This also applies to the rows of tables, and to the descriptions of assets.
- The data of an asset is valid until the completion of the tick. The loop switches to another asset only between two ticks.
- The media memory of the inputs and outputs is valid until the completion of the tick. The core keeps the grains and buffers in one object per tick, which it releases only after the completion. The compiler cannot check this, so it is implemented in one place.
- `ix_completion` and the counter in `wake` stay valid until the stream is destroyed.
- Input memory is `const`. The mapping used by the GPU is writable, so nothing else prevents a processor from writing to it.

## Errors

- No call lets a C++ exception through. A call that fails writes a message to `error`.
- The C++ code calls Rust only through the log handler. These functions are `extern "C"`, so a panic in them ends the process and does not reach C++.
- If `create` fails, the instance is not started, and the function reports the error to the control plane. If `process`, `finish` or a stream fails, the process ends. The status `IX_ERR_INVALID_INPUT` of `finish` is the only exception.

## Log

C++ code writes log messages with macros from `ix/log.hpp`, which have the syntax of `std::format`:

```cpp
IX_LOG_INFO("created for {}x{} v210", config.format.width, config.format.height);
```

There is one macro for each level of `tracing`: `IX_LOG_ERROR`, `IX_LOG_WARN`, `IX_LOG_INFO`, `IX_LOG_DEBUG` and `IX_LOG_TRACE`. They also work in `.cu` files, but not in device code.

Each statement is a call site in `tracing`, as if it was written in Rust. It has its own level, target, file and line, and it belongs to the current span of the calling thread. This works as follows:

1. The macro creates a static `ix_log_site`. On its first use, the C++ code registers it with the handler.
2. Rust creates the call site for it. `tracing` then sets `interest` in the site, and sets it again if the filter changes.
3. A disabled statement only reads `interest`. It does not call Rust, evaluate its arguments or format anything.
4. An enabled statement formats the message in a buffer on the stack, without allocating memory, and calls the handler. The part after 1024 bytes is cut off.

`IX_LOG_TARGET` is the target. CMake sets it for each library, for example `ix_native::gpu` for the GPU helper and `video_invert::processor` for a processor. The filter `video_invert=debug` therefore applies to the Rust and the C++ code of this function.

`ix-processor` sets the handler before the first call into C++. Without a handler, for example in a C++ program for tests, the messages up to level info go to stderr.

Messages have no structured fields yet.

## Decoders and encoders

Sources and sinks can use C or C++ libraries for decoding and encoding. They do not use the processor API if an encoder returns packets several grains later. `jpeg-xs-encoder` is a processor, because it adds its work to a CUDA stream and finishes each frame in the same tick. `jpeg-xs-cpu-encoder` and `jpeg-xs-cpu-decoder` are processors too, because they wait in `process` until the library has finished the frame. Each library gets its own Rust wrapper, which only the thread of the source or sink calls.
