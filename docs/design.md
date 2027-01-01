# Media function design

Rough draft, 2026-12-24.

## Scope

This repository contains media functions for a dynamic media facility (DMF) and the code they need. A media function is one container that reads media from MXL flows, processes it and writes MXL flows. Inputs and outputs at the edge of the facility use other transports on one side. Orchestration, user interfaces and gateways for browsers or NMOS are outside this repository.

MXL is the media exchange. Nix flakes manage dependencies and build the container images.

## Structure of a media function

A media function is one process with three parts:

| Part | Language | Content |
|---|---|---|
| Management layer | Rust | Connection to the control plane, parameter checks, schedule, opening flows, metrics |
| Core | Rust | Loops, waiting, deadlines, inputs, outputs, sources and sinks, MXL flows |
| Processors | C++ | Processing steps on the CPU or GPU, and a helper for CUDA calls |

The management layer and the core are the same for all media functions. A function has its own config and parameter messages, the declaration of its loops, `prepare` and its processors. Its `main` only calls the shared code:

```rust
impl MediaFunction for VideoInvert {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_video_invert_config) -> Result<(), InvalidField> { ... }
    fn check_params(config: &ix_video_invert_config, params: &ix_video_invert_params) -> Result<(), InvalidField> { ... }
    fn setup(config: &ix_video_invert_config, setup: &mut Setup<ix_video_invert_params>) -> Result<()> { ... }
}

fn main() -> ExitCode {
    ix_management::run::<VideoInvert>()
}
```

The trait, `Setup` and the loops are in `ix-core`, and `run` is in `ix-management`. `run` starts the log, connects to the control plane, creates the instance and ends the process on SIGTERM.
 A function that mostly uses the network, such as an HLS streamer, can be written completely in Rust. Decoders and encoders can be C or C++ libraries that a source or sink in Rust calls.

Media stays in shared memory or on the GPU. Rust passes pointers to the processor, so a tick needs only a few calls between the languages.

A crash in any part ends the process. Kubernetes restarts the container.

### Functions with dynamic inputs and outputs

The RTP function sends and receives many streams, which are added and removed while the others continue. The loops in `ix-core` cannot do this, because their inputs and outputs are fixed when an instance is created. Such a function implements `DynamicFunction` in `ix-management` instead of `MediaFunction`, and its `main` calls `run_dynamic`. It has no loops, processors, tables or assets.

As in other functions, the settings are in the parameters, for example the address of each stream. They refer to the inputs and outputs by name. The control plane selects these names, and assigns a flow to each of them in `connections` and `outputs`.

| Function | Action |
|---|---|
| `check`, `check_params` | Check the config and the parameters before anything changes. `check_params` also gets the names of all inputs and outputs, so that it can reject a state in which one has no settings |
| `create` | Creates the part of the instance that all inputs and outputs share, for example a thread that sends packets |
| `open_input`, `open_output` | Open one input or output with its name, its flow ID and the parameters. Dropping the result closes it |
| `update_input`, `update_output` | Get the new parameters for one that is open. The function applies them, or requests that it is opened again |

The function reads and writes the flows itself, for example with `ix-packet-flow`, and starts its own threads. An open input or output reports an error with `Monitor::fail`. The management layer then closes it and opens it again, and the others continue.

`functions/rtp` is the only function of this kind. It is described in `rtp.md`.

## Core

The topology is static, except for functions with dynamic inputs and outputs, which do not use the core. Processing steps, output formats and buffers are fixed when an instance is created, and all buffers are allocated then. The steps of a processor are called in a fixed order by ordinary C++ code. There is no generic graph engine. The core is described in `core.md`.

These things change at runtime:

- Parameters, the rows of tables, and assets. See "Data from the control plane".
- The flow connected to an input, if the input accepts the format of the new flow. Each input declares its accepted formats and a maximum size, and its buffers are allocated for that maximum. A mixer accepts one format, a multiviewer accepts many.

Processing steps that several processors can use are C++ libraries in `native/av`, or Rust code in `crates/ix-av` for processors in Rust that run on the CPU. A step gets input buffers, output buffers and parameters. It does not know about MXL, gRPC or what triggers it, so it can be tested offline.

### Buffers and GPU memory

A buffer has a memory location, host or GPU. The core moves media to the location that a processor needs. The location of a flow is a property of the connection, not of the topology.

A GPU step adds its work to a CUDA stream and returns. The core waits for the GPU once, before it commits the grain. A committed grain is always complete, and this will also be true for GPU-native exchange.

MXL flows are in host memory today, so GPU functions copy each input grain to the GPU. An output kernel can write directly into the grain if the grain is registered with CUDA. MXL maps input grains read-only, and `cudaHostRegister` does not support read-only memory on the current hosts. The core therefore maps input grains a second time with write access and registers this mapping. A function needs write permission for the domain because of this.

The MXL TSC is working on GPU-native exchange, where media stays on the GPU between functions. It will replace the copies in the core when it is available. The host path stays for CPU functions. Read-only access to GPU grains is planned in MXL but not fully specified. Inputs are `const` for the processors, and nothing relies on MXL to enforce it.

### Reconnecting and writer restarts

If a writer exits or crashes, its memory stays valid until a new writer allocates new memory. Readers do not crash, but they get no new grains and must open the flow again after the writer has restarted. For host flows, MXL returns `MXL_ERR_FLOW_INVALID` when the flow has been replaced.

Reopening and reconnecting use the same code. The management layer opens the flow and checks its format. The loop switches to it between two grains. The old mapping is released after all GPU work that uses it has finished.

### Coded media

MXL flows have uncompressed media. Coded video and audio between the RTP function and the encoder and decoder functions use packet flows, which are a separate format in shared memory in the same domain. The writer overwrites old entries and does not wait for readers, as in MXL. If a writer restarts, it replaces the flow, and the readers open it again. Packet flows are described in `packet-flow.md`. `jpeg-xs-encoder` and `jpeg-xs-cpu-encoder` write them, `jpeg-xs-decoder` and `jpeg-xs-cpu-decoder` read them, and `rtp` does both.

### Timing

DMF and MXL are asynchronous. A media function processes a grain as soon as the upstream producer has committed it. It does not wait for a clock.

All flows share one time base. At a given grain rate, each grain index maps to a TAI timestamp, counted from the SMPTE 2059-1 epoch. An output grain keeps the timestamp of the input it was made from. A function that receives media from outside the facility computes the index from the origin timestamp, or from the current time if there is none. The system and TAI clocks of all hosts are synchronized through PTP to a GPS receiver, so functions can rely on correct TAI time on every host.

Media is aligned in two cases only:

- A function processes several inputs that must be aligned, such as a mixer. Each output index gives a timestamp, and the timestamp gives the index to read from each input at the rate of that input. This also covers inputs with different grain rates, and audio with video. The function waits until this data is available on all inputs that it needs.
- A function sends media to a synchronous system, such as ST 2110. It sends each grain at the time of its index plus an offset.

All other functions wait for their producer without a deadline. If the producer stops, they produce no output until it continues. They do not repeat grains or generate black. If a function is too slow and MXL has already overwritten the next grain, it continues with a newer grain and reports the lost ones.

When media is aligned, a missing grain is replaced after a deadline, so that one failed source does not stop the output. The function repeats the last grain, switches to black after a configurable number of repeats, and sends an event. Missing audio is replaced with silence and is not repeated. The deadline is the time of the grain index plus an offset. The offset must cover the latency of all functions upstream. Only the control plane knows the whole chain, so the offset is part of the desired state. The event and a report of how late the input grains are, which the control plane needs to choose the value, are not implemented yet.

## API between Rust and C++

The core calls a C++ processor through a small C ABI, which is the same for all media functions. It is described in `c-api.md`. The C functions are in separate `capi` directories, and the other C++ code cannot include them. All state of a processor belongs to its handle, so that one process can run several instances later. C++ exceptions and Rust panics do not cross the ABI.

Structs that both languages use, such as parameters, are defined in `.proto` files. A generator creates plain C structs from them, and the Rust conversion from the protobuf messages with the checks of limits. The processors do not use protobuf.

Parameters take effect at a TAI time. The core applies a set to the first grain at or after this time. A time is used instead of a grain index, because an index has a meaning only at one rate. For each tick, Rust code of the function calculates the position of transitions, such as a mix over 25 frames, and passes the result to the processor.

## Log

Rust and C++ code both write to `tracing`. `ix-logging` writes the events to stderr, and `RUST_LOG` sets the filter. The default is `info`.

The output has its own thread and a bounded queue, so that a loop does not wait for it. If the queue is full, events are lost. The management layer can take over this work later, which saves the thread.

An enabled event is still formatted on the thread that writes it. Messages that a loop writes for each tick therefore use the level trace.

MXL writes its own log messages to stdout, and `MXL_LOG_LEVEL` sets their level. They do not go to `tracing`.

## Control plane

The control plane is the gRPC server. A media function connects to it and has no open port, so nothing else in the cluster can connect to a function.

```proto
message DesiredState {
  uint64 revision = 1;
  Instance instance = 2;  // if it is missing, the function is empty
}

message Instance {
  string name = 1;
  repeated OutputFlow outputs = 2;
  google.protobuf.Any config = 3;
  repeated Connection connections = 4;
  repeated ScheduledParams schedule = 5;
  repeated Asset assets = 6;
  uint64 deadline_offset = 7;
}
```

The complete definition is in `proto/ix/control/v1/control.proto`. It is the contract with the control plane, which is not part of this repository. `Instance::deadline_offset` is the offset for functions that align several inputs. A function with an `adaptive` loop, such as `multiviewer`, measures the lateness of its inputs and uses this value only as the maximum, see `core.md`. A change of it does not interrupt the output.

There is one service for all media functions. Config and parameters are in a `google.protobuf.Any`, because their types are different for each function. The function checks the type when it gets the message. The control plane has the `.proto` files of all functions and creates the messages with their real types.

### Start

A process gets only these environment variables:

| Variable | Content |
|---|---|
| `IX_CONTROL_PLANE` | Address of the control plane, for example `http://control-plane:50051`. The process ends with an error if it is invalid |
| `IX_IDENTITY` | Name of this process for the control plane. It stays the same after a restart |
| `IX_MXL_DOMAIN` | Directory of the MXL domain |
| `IX_GPU` | Index of the GPU. Not set if the function has none |

The certificates are added with TLS. There is no config file. All other configuration comes from the control plane, so it has a single path in Kubernetes, in tests and on a development machine.

The process starts empty. It connects and sends a registration with its identity, the name of the function, its version and an ID that is new for each start. The control plane then sends the desired state.

### Desired state

The control plane always sends the complete `DesiredState` and never a partial change of it. The rows of tables are not part of it, see "Tables". The function compares it with what is running and applies the difference:

| Difference | Action |
|---|---|
| Instance is new | Create it |
| Instance is missing | Stop it. The process is empty again |
| Name, outputs or config | Stop the instance and create a new one in the same process |
| Connections | Open the new flows and switch the inputs |
| Schedule, deadline offset | Pass them to the loops |
| Assets | Fetch the new data and switch the slots |

There are no separate calls to create, connect or change something. A function that connects again gets the same message as a new one, and a message that is sent twice has no effect.

The schedule has complete parameter sets with their TAI times, see `core.md`. Quick changes, such as a moving fader, are also sent as complete states. If several states are waiting, the function applies only the newest one.

A state has at most 1 MiB, because the function cannot receive a message above 4 MiB.

The function answers each revision that it processes with a result:

| Result | Meaning |
|---|---|
| Applied | The state is active |
| Rejected | The state is invalid, and nothing has changed. The error has the path of the wrong field, for example `schedule[1].params.tiles[2].area.width` |
| Failed | The state is valid, but the instance could not be created. The process is empty |

The control plane stores the last applied state. If a state is rejected or has failed, it goes back to the last applied one. Otherwise, the function would get the wrong state again after a restart and have no instance.

Limits of single fields are checked during the conversion to C structs. `MediaFunction::check` checks rules that depend on several fields of the config, before the current instance is stopped. `MediaFunction::check_params` does the same for each parameter set in the schedule, and also gets the config.

The names of the inputs, outputs and asset slots are only known when an instance exists. This also applies to the descriptions and sizes of the assets. If they are wrong in a state that creates a new instance, the result is therefore "failed".

Opening a flow is not part of the result, because the flow may not exist yet. The function reports the state of each input when it changes: opening, connected, or not accepted because of the format. It tries to open a flow every 100 ms until it succeeds. This does not delay other changes. An input keeps its current flow until the new one is open.

For a function with dynamic inputs and outputs, `connections` and `outputs` are the complete lists of what must be open. The schedule has exactly one entry with the time 0, which is used at once. Changes at a TAI time are not implemented, because these functions have no ticks. The differences are applied in this way:

| Difference | Action |
|---|---|
| Name or config of the instance | Close everything and create a new instance |
| Input or output is missing | Close it |
| Input or output is new | Open it |
| Flow ID of an input or output | Close it and open it again |
| Parameters | Pass them to all open inputs and outputs. The function decides which ones are opened again |

Everything that is removed or must be opened again is closed before the result is sent, and before anything is opened. A new output can therefore use the flow ID of one that was removed in the same state. The inputs and outputs are opened one after the other. If one cannot be opened, the function tries again every 100 ms. If it fails after it was opened, the delays are longer, up to 5 seconds, until it was open for 5 seconds. The state of each output is reported in the same way as that of an input: opening or active.

A new instance has no output until its data is complete: the first snapshot of its tables is applied, and all assets that the function declares as required are active. Wrong output, such as a mixer with default gains or a picture without its color conversion, is worse than no output. An optional asset, such as a logo, does not delay the start. If a later state has no asset for a required slot, the output stops until it has one again. A later error does not stop the output, because the old data stays active.

A config change interrupts the output. To avoid this, the control plane starts a second process with other output flows, waits until it is ready, and then connects the readers to the new flows.

### Data from the control plane

There are three paths for data that changes at runtime.

| Path | Content | Update | Takes effect |
|---|---|---|---|
| Parameters | Small, for example the layout of a multiviewer | Complete sets in the desired state | At a TAI time |
| Tables | Many small values, for example the channels of an audio mixer or the crosspoints of an intercom | Changed rows | In the next tick. A TAI time is reserved |
| Assets | Large blocks, for example LUTs, images, fonts, HTML graphics, cue sheets and long strings | Complete block | When it is loaded |

The paths have no common order. The control plane first loads new assets or rows, then changes what refers to them, and removes old assets last. Parameters and rows describe a state and not a command, because the function can skip states. The rules are in `control.proto`.

Images that change continuously are MXL flows. A string that determines formats, inputs or outputs is part of the config, because tables and assets are not available in `setup`.

### Tables

A table is an array of rows with a fixed maximum size. A row is a small message with a C struct. The function declares its tables, and the control plane sends their rows with the call `Watch`:

1. The function calls `Watch` when it has created an instance with tables, and again after each interruption. The call has the last applied revision.
2. The control plane sends a snapshot of all tables. Rows that are not in it have their defaults.
3. It then sends an update for each change, with the changed rows only.

A row is always complete and has absolute values, so a row that is sent twice has no effect. If the function reads slowly, the control plane can combine several updates and send only the newest value of each row. gRPC keeps the order of the updates and does not lose any within a stream. The snapshot restores the complete state after an interruption, so there is no other synchronization.

A long fade is not sent as many updates. The row has the target and the duration, and the processor calculates the ramp. After a snapshot, a processor must compare the target, so that it does not start the ramp again.

All rows of an update take effect in the same tick of a loop. To recall a stored mixer state, the control plane sends one update with many rows.

The function checks the complete update first. If a row is invalid, it applies no row of this update and reports the path of the wrong field. The control plane must then send all rows of the update again, with valid values. After an invalid snapshot, the function ignores all updates until the next snapshot. Otherwise, it would apply changes to outdated rows and report them as applied. The function reports the newest applied version at most 10 times per second. A version is applied when its rows were passed to the loops, also if a loop has no input and therefore no ticks.

The next tick is a different media time in each function, because their inputs have different delays. `TableUpdate` therefore has a field for a TAI time, which is needed for audio that follows a video cut. Only 0, the next tick, is implemented. The function rejects other values, so that it does not apply rows too early.

`Watch` uses the connection of `Attach`, because its messages are small.

### Assets

The desired state has the SHA-256, the size and a small typed description of the data for each slot. The function compares the hashes with what it has, and gets the missing data with the call `Fetch`. A state with new parameters therefore does not cause a transfer. The function fetches again after a restart of the process, or if a new instance is created.

The loading of an asset is not part of the result of a revision. The function reports the state of each asset when it changes: loading, active, failed or rejected. A slot keeps its previous asset until the new one is active.

- A failed transfer or a wrong hash is "failed". The function tries again, first after 100 ms and then with longer delays up to 5 seconds.
- Data that the function cannot use is "rejected". The function does not try again, because the result would be the same.

The function loads up to four assets at the same time, and starts with those of required slots. Each slot has at most one transfer, so that an older asset cannot replace a newer one. A transfer fails if no data is received for 10 seconds, or if it takes longer than 10 seconds plus 1 second for each MiB. If the desired state gets another asset for the slot during a transfer, the function finishes the transfer and activates the asset, and then fetches the newest one. Otherwise, frequent changes could prevent any asset from becoming active. The control plane therefore completes a transfer that has started. It does not keep other replaced data. If the function requests it, the call fails, and the function continues with the newest state. If the slot is no longer in the desired state, or if the desired state has the asset again that the slot still has, the function cancels the transfer.

Each `Fetch` has its own connection to the control plane, so that a large transfer does not delay parameters and table rows.

The function defines the format of the data. Large arrays, such as LUTs and images, are raw data in the memory layout that the processor uses. The control plane converts image and LUT files to it. Structured data, such as a cue sheet, is an encoded message. Several files, such as fonts or an HTML graphic, are one asset with the message `Bundle`. Texts in a graphic that change are parameters or a separate asset, so that the bundle is not sent again.

A change at an exact time needs two slots and a parameter that selects one of them. The control plane schedules the parameter when both assets are active.

A status that is received before the result of the newest state can belong to an earlier state. The control plane therefore uses the statuses of the assets only after this result. The function sends all changes that a state causes before its result.

### Messages from the function

The function sends the registration, the results, and the states of the inputs, dynamic outputs, tables and assets on the stream of `Attach`. After a new connection, it sends the states of all inputs, dynamic outputs and assets again. If the control plane does not read the messages and 4096 of them are waiting, the function connects again, so that the control plane does not miss a change. If a loop fails, the function sends the error and the revision of the last applied state as its last message, waits up to one second until the control plane ends the connection, and ends the process. Other events, such as lost grains, and status are not implemented yet. Metrics are also sent to the outside, on this stream or to a metrics server, because nothing can connect to the function. The health check of Kubernetes runs a command in the container.

### Lost connection

After a restart, the control plane sends nothing until it has loaded its complete state, because an empty state stops the function.

If the control plane cannot be reached, a running instance continues with its last state, including the scheduled changes, the rows of its tables and its assets. The function tries to connect again. A process that has restarted in this time stays empty until the control plane is back, because a media function does not store its state.

### Access

The connection uses mutual TLS. Each function has its own client certificate, and the control plane checks that the registration matches it. The control plane treats all messages from functions as untrusted input. The function checks the certificate of the server, and only the control plane can control it. Permissions of individual users are handled in the control plane.

The first version can work without TLS in tests. TLS is added before a control plane outside of the tests is used.

### Tests

`mock-control-plane` is a control plane for tests. It sends the states that it gets and has no logic of its own. As a library, a test uses it to send states and to check the answers. As a program, it sends one state to each function, or a list of states at times relative to its start, and writes the answers to the log. The times in a schedule and in its parameters can also be relative to its start. The list can also have rows of tables. The program sends the newest rows as a snapshot, and later only the rows that change. Rows that are not in the list have their defaults. It sends assets from the files in a directory. The states are JSON, so it can also be used on a development machine.

`ix-testing` has a temporary MXL domain, functions that write and read small flows, and a media function without a GPU.

`ix-function-testing` runs a media function in the process of the test, with `mock-control-plane`. Its functions send states, table updates and assets, and check the answers. The tests of the media functions use it. The tests of `ix-management` only use its functions that build messages, because they test the protocol and need control over the connection. The crate is separate from `ix-testing`, because the tests of `ix-core` use `ix-testing` and must not depend on `ix-management`.

### Output flows

The control plane assigns the IDs of all output flows and the name of the instance. Both are part of the desired state. The function builds the rest of the flow definition from its configured format. The group hint contains the instance name, as MXL requires.

A restarted function writes to the same flow IDs, so its readers can open the flows again without new configuration. If a flow with the ID already exists, MXL opens it instead of creating a new one. The function then checks that the format of the existing flow matches its own, and fails with an error if it does not.

MXL allows several writers for a flow, so that a function, also one of another vendor, can be replaced without a gap. The control plane decides if two instances get the same flow ID. The function does not check if an MXL flow has another writer. A packet flow has only one writer, and a second one fails with an error.

An identity belongs to one process. Kubernetes deployments use the `Recreate` strategy, because a rolling update starts the new pod with the same identity before it stops the old one. The gap during such an update is accepted. A replacement without a gap needs a second process with its own identity. It has not been tested with the functions in this repository.

## Repository layout

All Rust code is in one Cargo workspace, and all C++ code in one CMake project. Each media function has its own directory.

```
Cargo.toml  CMakeLists.txt  CMakePresets.json  flake.nix
proto/ix/             control service, shared messages, options for the generator
crates/
  ix-core/            loops, inputs, outputs, sources, sinks, MXL
  ix-av/              video code shared by the processors in Rust
  ix-management/      connection to the control plane, desired state, metrics
  ix-packet-flow/     coded media in shared memory
  ix-processor/       Rust side of the C API
  ix-logging/         log output of a media function
  ix-control/         gRPC code of the control service
  ix-codegen/         generator, as a library and a command
  ix-codegen-tests/   generated code for the tests of the generator
  ix-proto/           shared messages and the conversion to C structs
  ix-function-testing/ runs a media function with the mock in tests
  ix-testing/         helpers for tests
  mock-control-plane/ control plane for tests, as a library and a command
  test-pattern/       writes and checks flows and creates assets in tests
native/
  include/ix/         C++ headers, and types.h with the data shared with Rust
  capi/               C functions between Rust and C++
  log/                log macros for C++
  gpu/                CUDA helper
  av/                 audio and video code shared by the processors in C++. The audio code and the video code for the CPU do not need CUDA
  svt_jpeg_xs/        code shared by the two functions with SVT-JPEG-XS
functions/
  video-mixer/
    proto/            config and parameters, and a separate file for internal values
    src/              loops, prepare, checks
    processor/        C++ and CUDA code, only if the function needs it
      capi/           exported C symbol of the processor
test/                 shell functions for the tests in pods
cmake/  nix/  docs/
```

`native/av` has the processing steps and other code that several functions use. Its subdirectories are added when the code exists.

## Planar pictures inside a processor

Flows have v210 video. A processor with several steps can convert its inputs to planar 4:2:2 with 10 bits, process them and convert the result back. The planar format is not a value of `ix.v1.Pixel`, because MXL has no media type for it. It does not exist outside of a processor.

- `PlanarLayout` in `planar.hpp` describes the memory, which is the same on the host and the GPU. The planes are Y, Cb, Cr and the optional alpha channel. A sample is an `int16_t` from 0 to 1023. Each line starts at a multiple of 128 bytes and has padding for the vector instructions.
- A 1080p picture has 8.7 MB, or 13.0 MB with alpha. In v210 it has 5.5 MB.
- For alpha, 0 is transparent and 1023 is opaque in each video range.
- The color is premultiplied with alpha. Y is scaled toward black, which is 64 in narrow range and 0 in full range, and Cb and Cr toward 512. A step that multiplies or blends therefore needs the range of the video. A color correction of a picture with alpha needs the straight color, so it runs before the multiplication.

The conversions for the host are in `planar_v210.hpp`. They can convert a part of the lines, so that a processor on the CPU works on a few lines at a time that stay in the cache. The conversions for the GPU are in `gpu_planar.hpp` and convert complete pictures. Both also support v210a, but they do not change the color or the range of the alpha channel. The first sample of a word of the alpha channel is assumed to be in the lowest bits, because the documentation of MXL does not define the order.

A processor with one step, such as `video-invert`, reads v210 directly. `multiviewer` scales v210 inputs into parts of a planar picture, draws on it and converts it to v210 at the end. The scaler for the CPU uses `PlanarLayout` for its buffer of lines.

Median times of the conversions. The CPU is a Xeon Gold 5318Y with the AVX2 kernels on one thread:

| Picture | CPU, unpack and pack 8 lines at a time | RTX 4000 Ada, unpack + pack | RTX A5000, unpack + pack |
|---|---|---|---|
| 1080p | 1.1 ms | 0.04 + 0.01 ms | 0.03 + 0.03 ms |
| 1080p with alpha | 1.6 ms | 0.06 + 0.02 ms | 0.04 + 0.04 ms |
| 2160p | 4.6 ms | 0.18 + 0.17 ms | 0.10 + 0.09 ms |
| 2160p with alpha | 7.2 ms | 0.27 + 0.27 ms | 0.15 + 0.13 ms |

## Build and deployment

The parts are built in this order:

1. Cargo builds the generator. It parses `.proto` files itself, so `protoc` is not needed.
2. CMake runs the generator for the C headers and builds static libraries. The generator formats the headers with `clang-format` and the `.clang-format` of the repository.
3. The `build.rs` of each function uses the same generator, which also runs `prost` and `bindgen`, and links the C++ libraries.
4. Nix creates one image per function.

Cargo does not start CMake. In the Nix shell, the C++ code is built first, and again after each change to C++ code or `.proto` files:

| C++ code | Rust code | Directory of the C++ build |
|---|---|---|
| `cmake --workflow --preset debug` | `cargo build` | `build/debug` |
| `cmake --workflow --preset release` | `cargo build --release` | `build/release` |

The workflow presets of CMake also run the C++ tests. `native/test/gpu` needs a GPU and is skipped without one, the others need none. The `build.rs` of `ix-processor` selects the directory from the Cargo profile and passes it on to the functions. If the libraries are missing, `cargo build` fails, but `cargo check` and `cargo clippy` only print a warning. Crates that do not use the `native` or `gpu` feature can be built and tested alone with `-p`. If a library is older than the C++ code, Cargo does not notice it.

`IX_NATIVE_DIR` replaces the directory. The Nix build uses it, because it builds the C++ code as a separate package. The shell has the `ix-codegen` command from the Nix package, so the shell must be started again after a change to the generator.

- `ix-core` has the feature `native` for processors in C++, and `gpu` for inputs, outputs and C++ processors on the GPU. The image of a function without `gpu` has no CUDA libraries. The C++ build always needs the CUDA compiler.
- Each `.cu` file contains or includes all device code that it needs. CUDA then needs no separate link step for device code.
- The Rust crates of MXL are a Cargo dependency with the same commit as the flake input. They use `mxl-sdk` through `MXL_PREBUILT_DIR`. This was tested with a small program. MXL is loaded at run time, so the path of the library is set in the binary when it is built.
- Tests of the core use a temporary MXL domain and no GPU. GPU tests run on the cluster. The calculations of `applyLut`, `GpuPictureScaler`, the transitions, the planar conversions and the steps in `gpu_canvas.hpp` and `gpu_text.hpp` are in functions that also compile for the CPU, so `native/test/av` tests them without a GPU.

`functions/video-invert` tests the complete path: the CMake and Cargo builds, a Rust binary with the static C++ and CUDA libraries, the Nix image and two chained instances on each GPU node. `functions/video-invert/test/run.sh` runs the test. The code that it shares with the tests of other functions is in `test/pods.sh`. The tests of the core run without a GPU, also in the Nix build.

The containers are unprivileged and share each GPU through MPS.

- The image has no NVIDIA driver. The node mounts it at `/run/opengl-driver`.
- `nix/mxl-sdk.nix` has only the MXL libraries and headers. The full MXL package has a closure of 912 MiB because it includes GStreamer.
- `nix/svt-jpeg-xs.nix` builds SVT-JPEG-XS from its tag as a static library. CMake finds it through the build inputs. The `build.rs` of `jpeg-xs-cpu-encoder` and `jpeg-xs-cpu-decoder` reads its directory from `IX_SVT_JPEG_XS_LIB_DIR`, which the shell and the Nix build set.
- Images are built for x86_64 on a cluster node, because the development machine is aarch64.
- There is no registry yet. Images are imported into containerd over SSH.

A fatal GPU fault in one container ends all CUDA programs on that GPU, because they share it through MPS.

Median times for one 1080p v210 grain, including a small test kernel. A frame lasts 20 ms at 50 frames per second.

| | RTX 4000 Ada | RTX A5000 |
|---|---|---|
| Write, copy to the grain | 0.35 ms | 0.88 to 1.01 ms |
| Write, directly into the grain | 0.23 ms | 0.46 ms |
| Read, copy to the GPU | 0.47 to 0.59 ms | 1.0 ms |

## Open points

- Where images are stored.
- The rules for table updates with a TAI time, for example if a row with a scheduled change is changed by hand.
- A manifest for each function in a separate file, with its inputs, outputs, tables, asset slots, types and limits. Until then, the control plane can only take them from the code. With it, the function can check names before it stops the current instance.
- Reports of scheduled parameter sets that were used, stalled inputs, and audio levels.
- If large bundles, such as HTML graphics with video, need a cache on disk.
- If metrics use the control stream or are sent to a metrics server.
- The subdirectories of `native/av`.
