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

## Core

The topology is static. Processing steps, output formats and buffers are fixed when an instance is created, and all buffers are allocated then. The steps of a processor are called in a fixed order by ordinary C++ code. There is no generic graph engine. The core is described in `core.md`.

These things change at runtime:

- Parameters.
- The flow connected to an input, if the input accepts the format of the new flow. Each input declares its accepted formats and a maximum size, and its buffers are allocated for that maximum. A mixer accepts one format, a multiviewer accepts many.

Processing steps are C++ libraries in `native/av` that several processors can use. A step gets input buffers, output buffers and parameters. It does not know about MXL, gRPC or what triggers it, so it can be tested offline.

### Buffers and GPU memory

A buffer has a memory location, host or GPU. The core moves media to the location that a processor needs. The location of a flow is a property of the connection, not of the topology.

A GPU step adds its work to a CUDA stream and returns. The core waits for the GPU once, before it commits the grain. A committed grain is always complete, and this will also be true for GPU-native exchange.

MXL flows are in host memory today, so GPU functions copy each input grain to the GPU. An output kernel can write directly into the grain if the grain is registered with CUDA. MXL maps input grains read-only, and `cudaHostRegister` does not support read-only memory on the current hosts. The core therefore maps input grains a second time with write access and registers this mapping. A function needs write permission for the domain because of this.

The MXL TSC is working on GPU-native exchange, where media stays on the GPU between functions. It will replace the copies in the core when it is available. The host path stays for CPU functions. Read-only access to GPU grains is planned in MXL but not fully specified. Inputs are `const` for the processors, and nothing relies on MXL to enforce it.

### Reconnecting and writer restarts

If a writer exits or crashes, its memory stays valid until a new writer allocates new memory. Readers do not crash, but they get no new grains and must open the flow again after the writer has restarted. For host flows, MXL returns `MXL_ERR_FLOW_INVALID` when the flow has been replaced.

Reopening and reconnecting use the same code. The management layer opens the flow and checks its format. The loop switches to it between two grains. The old mapping is released after all GPU work that uses it has finished.

### Timing

DMF and MXL are asynchronous. A media function processes a grain as soon as the upstream producer has committed it. It does not wait for a clock.

All flows share one time base. At a given grain rate, each grain index maps to a TAI timestamp, counted from the SMPTE 2059-1 epoch. An output grain keeps the timestamp of the input it was made from. A function that receives media from outside the facility computes the index from the origin timestamp, or from the current time if there is none. The system and TAI clocks of all hosts are synchronized through PTP to a GPS receiver, so functions can rely on correct TAI time on every host.

Media is aligned in two cases only:

- A function processes several inputs that must be aligned, such as a mixer. Each output index gives a timestamp, and the timestamp gives the index to read from each input at the rate of that input. This also covers inputs with different grain rates, and audio with video. The function waits until this data is available on all inputs that it needs.
- A function sends media to a synchronous system, such as ST 2110. It sends each grain at the time of its index plus an offset.

All other functions wait for their producer without a deadline. If the producer stops, they produce no output until it continues. They do not repeat grains or generate black. If a function is too slow and MXL has already overwritten the next grain, it continues with a newer grain and reports the lost ones.

When media is aligned, a missing grain is replaced after a deadline, so that one failed source does not stop the output. The function repeats the last grain, switches to black after a configurable number of repeats, and sends an event. Missing audio is replaced with silence and is not repeated. The deadline is the time of the grain index plus an offset. The offset must cover the latency of all functions upstream. Only the control plane knows the whole chain, so the offset is part of the desired state. The function reports how late its input grains are, so that the control plane can choose the value.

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
}
```

The complete definition is in `proto/ix/control/v1/control.proto`. It is the contract with the control plane, which is not part of this repository. The deadline offset is added when `timeline` loops exist.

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

The control plane always sends the complete desired state and never a partial change. The function compares it with what is running and applies the difference:

| Difference | Action |
|---|---|
| Instance is new | Create it |
| Instance is missing | Stop it. The process is empty again |
| Name, outputs or config | Stop the instance and create a new one in the same process |
| Connections | Open the new flows and switch the inputs |
| Schedule | Pass the new schedule to the loops |

There are no separate calls to create, connect or change something. A function that connects again gets the same message as a new one, and a message that is sent twice has no effect.

The schedule has complete parameter sets with their TAI times, see `core.md`. Quick changes, such as a moving fader, are also sent as complete states. If several states are waiting, the function applies only the newest one.

The function answers each revision that it processes with a result:

| Result | Meaning |
|---|---|
| Applied | The state is active |
| Rejected | The state is invalid, and nothing has changed. The error has the path of the wrong field, for example `schedule[1].params.tiles[2].area.width` |
| Failed | The state is valid, but the instance could not be created. The process is empty |

Limits of single fields are checked during the conversion to C structs. `MediaFunction::check` checks rules that depend on several fields of the config, before the current instance is stopped. `MediaFunction::check_params` does the same for each parameter set in the schedule, and also gets the config.

The names of the inputs and outputs are only known when an instance exists. If they are wrong in a state that creates a new instance, the result is therefore "failed".

Opening a flow is not part of the result, because the flow may not exist yet. The function reports the state of each input when it changes: opening, connected, or not accepted because of the format. It tries to open a flow every 100 ms until it succeeds. An input keeps its current flow until the new one is open.

### Messages from the function

The function sends the registration, the results and the states of the inputs on the same stream. After a new connection, it sends the states of all inputs again. If a loop fails, the function sends the error and the revision of the last applied state as its last message, waits up to one second until the control plane ends the connection, and ends the process. Other events, such as lost grains, and status are not implemented yet. Metrics are also sent to the outside, on this stream or to a metrics server, because nothing can connect to the function. The health check of Kubernetes runs a command in the container.

### Lost connection

If the control plane cannot be reached, a running instance continues with its last state, including the scheduled changes. The function tries to connect again. A process that has restarted in this time stays empty until the control plane is back, because a media function does not store its state.

### Access

The connection uses mutual TLS. Each function has its own client certificate, and the control plane checks that the registration matches it. The control plane treats all messages from functions as untrusted input. The function checks the certificate of the server, and only the control plane can control it. Permissions of individual users are handled in the control plane.

The first version can work without TLS in tests. TLS is added before a control plane outside of the tests is used.

### Tests

`mock-control-plane` is a control plane for tests. It sends the states that it gets and has no logic of its own. As a library, a test uses it to send states and to check the answers. As a program, it sends one state to each function and writes the answers to the log. The states are JSON, so it can also be used on a development machine.

`ix-testing` has a temporary MXL domain, functions that write and read small flows, and a media function without a GPU.

### Output flows

The control plane assigns the IDs of all output flows and the name of the instance. Both are part of the desired state. The function builds the rest of the flow definition from its configured format. The group hint contains the instance name, as MXL requires.

A restarted function writes to the same flow IDs, so its readers can open the flows again without new configuration. If a flow with the ID already exists, MXL opens it instead of creating a new one. The function then checks that the format of the existing flow matches its own, and fails with an error if it does not.

Only one instance writes to a flow ID. Kubernetes deployments use the `Recreate` strategy, because a rolling update starts the new pod before it stops the old one. The gap during an update is accepted.

## Repository layout

All Rust code is in one Cargo workspace, and all C++ code in one CMake project. Each media function has its own directory.

```
Cargo.toml  CMakeLists.txt  CMakePresets.json  flake.nix
proto/ix/             control service, shared messages, options for the generator
crates/
  ix-core/            loops, inputs, outputs, sources, sinks, MXL
  ix-management/      connection to the control plane, desired state, metrics
  ix-processor/       Rust side of the C API
  ix-logging/         log output of a media function
  ix-control/         gRPC code of the control service
  ix-codegen/         generator, as a library and a command
  ix-codegen-tests/   generated code for the tests of the generator
  ix-proto/           shared messages and the conversion to C structs
  ix-testing/         helpers for tests
  mock-control-plane/ control plane for tests, as a library and a command
  test-pattern/       writes and checks a flow in tests
native/
  include/ix/         C++ headers, and types.h with the data shared with Rust
  capi/               C functions between Rust and C++
  log/                log macros for C++
  gpu/                CUDA helper
  av/                 audio and video code shared by the processors
functions/
  video-mixer/
    proto/            config and parameters, and a separate file for internal values
    src/              loops, prepare, checks
    processor/        C++ and CUDA code, only if the function needs it
      capi/           exported C symbol of the processor
cmake/  nix/  docs/
```

`native/av` has the processing steps and other code that several functions use. Its subdirectories are added when the code exists.

## Build and deployment

The parts are built in this order:

1. Cargo builds the generator. It parses `.proto` files itself, so `protoc` is not needed.
2. CMake runs the generator for the C headers and builds static libraries.
3. The `build.rs` of each function uses the same generator, which also runs `prost` and `bindgen`, and links the C++ libraries.
4. Nix creates one image per function.

Cargo does not start CMake. In the Nix shell, the C++ code is built first, and again after each change to C++ code or `.proto` files:

| C++ code | Rust code | Directory of the C++ build |
|---|---|---|
| `cmake --workflow --preset debug` | `cargo build` | `build/debug` |
| `cmake --workflow --preset release` | `cargo build --release` | `build/release` |

The `build.rs` of `ix-processor` selects the directory from the Cargo profile and passes it on to the functions. If the libraries are missing, `cargo build` fails, but `cargo check` and `cargo clippy` only print a warning. Crates that do not use the `gpu` feature can be built and tested alone with `-p`. If a library is older than the C++ code, Cargo does not notice it.

`IX_NATIVE_DIR` replaces the directory. The Nix build uses it, because it builds the C++ code as a separate package. The shell has the `ix-codegen` command from the Nix package, so the shell must be started again after a change to the generator.

- `ix-core` has a `gpu` feature. The image of a function that does not use it has no CUDA libraries.
- Each `.cu` file contains or includes all device code that it needs. CUDA then needs no separate link step for device code.
- The Rust crates of MXL are a Cargo dependency with the same commit as the flake input. They use `mxl-sdk` through `MXL_PREBUILT_DIR`. This was tested with a small program. MXL is loaded at run time, so the path of the library is set in the binary when it is built.
- Tests of the core use a temporary MXL domain and no GPU. GPU tests run on the cluster.

`functions/video-invert` tests the complete path: the CMake and Cargo builds, a Rust binary with the static C++ and CUDA libraries, the Nix image and two chained instances on each GPU node. `functions/video-invert/test/run.sh` runs the test. The tests of the core run without a GPU, also in the Nix build.

The containers are unprivileged and share each GPU through MPS.

- The image has no NVIDIA driver. The node mounts it at `/run/opengl-driver`.
- `nix/mxl-sdk.nix` has only the MXL libraries and headers. The full MXL package has a closure of 912 MiB because it includes GStreamer.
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
- If metrics use the control stream or are sent to a metrics server.
- The subdirectories of `native/av`.
