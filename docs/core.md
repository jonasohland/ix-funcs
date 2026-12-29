# Core library

Rough draft, 2026-12-24. The general architecture is in `design.md`, the interface to the C++ code is in `c-api.md`. The design is agreed. The code in this document is a sketch.

`crates/ix-core` has the first part of it: `Setup`, `follow` loops with one input and one or more outputs, which all have video or all have audio, `timeline` and `adaptive` loops with several inputs with video, the schedule, tables, assets on the host, and connections. The inputs and outputs are MXL flows with v210 video, on the host or the GPU, or with audio, on the host. A `follow` or `timeline` loop with video can also have packet flows as outputs, and a `follow` loop can have one as its input. `functions/audio-matrix`, `functions/jpeg-xs-cpu-decoder`, `functions/jpeg-xs-cpu-encoder`, `functions/jpeg-xs-decoder`, `functions/jpeg-xs-encoder`, `functions/multiviewer`, `functions/video-invert`, `functions/video-lut`, `functions/video-mixer`, `functions/video-scale` and `functions/video-text` use it.

These parts do not exist yet: asset slots on the GPU, `timeline_blocks`, `follow` loops with several inputs, loops without a processor or without an output, `Select::Latest` in `follow` loops, `before` and `after`, inputs for clips, packet flows as inputs of `timeline` loops, audio in a loop with video, v210a, queue sinks, the status of a processor, local sources, and the trait for sinks. The trait `Source` only has the functions that a `follow` loop needs. The only events are a connected, closed or disconnected input, a changed asset slot, an input that an `adaptive` loop does not wait for or waits for again, and a failed loop.

## Model

The core is a Rust library. It has the loops, inputs, outputs, sources and sinks, and it reads and writes the MXL flows. The processing steps are in a processor, which is written in C++ or, if the processing is simple, in Rust.

A media function has one or more loops. A loop runs once for each output grain, or for each input grain if there is no output. It calls a processor, or passes one input on to one output without changing it.

- A source provides media, for example from an MXL flow, a file or a browser engine. It can have its own threads.
- An input is a slot of a function. It is connected to a source, selects grains from it, moves them to the memory that the processor needs and replaces missing ones.
- A processor calculates the outputs of one tick from the inputs and the parameters.
- An output is a slot of a function that passes finished media to a sink.
- A sink takes the media, for example an MXL flow, an encoder or a network sender. It can have its own threads.

A processor does not know sources, sinks, loops or MXL.

Interlaced video is not supported for now.

A receiver for a network protocol can write directly into an MXL flow. It has no input and no processor, and does not use the source interface.

## Media function

A function declares its inputs, outputs and loops through `Setup`. All memory is allocated when this has returned. The topology cannot change after that. Functions whose inputs and outputs change while they run do not use this library, see "Functions with dynamic inputs and outputs" in `design.md`.

```rust
pub fn video_mixer(config: &Config, setup: &mut Setup<Params>) -> Result<()> {
    let format = config.format;
    let a = setup.video_input("a", Location::Gpu, Accepts::Only(format))?;
    let b = setup.video_input("b", Location::Gpu, Accepts::Only(format))?;
    let program = setup.video_output("program", Location::Gpu, &format)?;

    setup.timeline(format.rate, config.max_repeats, Loop {
        inputs: vec![a, b],
        outputs: vec![program],
        tables: vec![],
        assets: vec![],
        prepare: move |tick: Tick, params: &Params, tables: &Tables, assets: &Assets, inputs: &mut Inputs| {
            let amount = amount_of_b(tick, params);
            if amount == 1.0 { inputs.skip(a); }
            if amount == 0.0 { inputs.skip(b); }
            Values { amount }
        },
        process: unsafe { Native::new(&*ix_video_mixer(), config, setup.gpu()?) }?,
    })
}
```

`Config`, `Params` and `Values` are generated structs that Rust and C++ share. `Native` calls a C++ processor through the C API. A processor in Rust implements the same trait, `Processor`, as `Native`. `Native::new` is `unsafe` because the compiler cannot check that the structs belong to the C++ processor. Only their sizes are compared.

`prepare` of a `follow` loop has no argument `inputs`, because the loop has only the input that it follows.

`Setup` gets the MXL domain, the name of the instance, the GPU and the flow IDs of the outputs. `Setup::start` starts the loops with the first schedule and returns a `Running`. The management layer uses it to control the instance:

| Function | Action |
|---|---|
| `inputs()` | Returns the names of the inputs |
| `connect(input, flow_id)` | Opens a flow, checks its format and passes it to the loop. It blocks |
| `request(input, flow_id)`, `pass(flow)` | The two parts of `connect`. The first one returns an object that opens the flow on another thread. The second one passes the open flow to the input of the request and does not block |
| `disconnect(input)` | Removes the flow from the input. The loop reports when it does not use the flow anymore |
| `old_flows()` | Returns the flows that the loops do not use anymore. Releasing them can block |
| `set_schedule(schedule)` | Replaces the parameters of all loops from the first time in the schedule on |
| `set_deadline_offset(offset)` | Changes the deadline of `timeline` loops and the latest deadline of `adaptive` loops |
| `has_tables()` | Returns whether the function has tables |
| `update_tables(update)` | Checks the rows of an update and passes them to the loops |
| `load(slot, spec)` | Checks the description of an asset and returns a loader, which gets the data in chunks on another thread |
| `pass_asset(slot, asset)` | Passes a loaded asset to the loop and does not block |
| `unload(slot)` | Removes the asset from the slot |
| `asset_slots()` | Returns the names of the asset slots, and whether their loops need an asset before they have ticks |
| `collect_assets()` | Frees the assets that the loops do not use anymore |
| `stop()` | Ends the loops after their current tick |

The loops report events by calling a function that is passed to `start`. It must not block.

For each tick, a loop does these steps:

1. It calls `prepare`. The function can skip inputs for this tick, control local sources, and calculates the values for the processor. An input that is skipped is not waited for or copied. A mixer skips the inputs that are not on air.
2. It waits for the remaining inputs.
3. It calls the processor with the tick, the parameters, the values, the inputs and the outputs.
4. It waits for the GPU and commits the outputs.

`prepare` and the processor do not wait or allocate memory. Both get the same parameters. `prepare` can keep state between ticks, but a transition is calculated from its times.

A loop lists its inputs and outputs. `Setup` reports an error if an input or output belongs to no loop or to several, or if the slots of the loop do not match the slots that the processor declares.

Each processor belongs to one loop, and only this loop calls it. A processor therefore needs no locks.

### Loops without a processor

A recorder, an HLS streamer or a simple clip player does not change the media. Its loop has no processor and connects one input to one output:

```rust
setup.follow(video, Pass { input: video, output: recording });
```

The input copies the grain directly into the buffer of the sink, from host to host or from host to GPU. There is only one copy. It is needed because a grain in a flow is only valid until the writer overwrites it, by default after about 200 ms, and a sink with its own thread can need it for longer. A reader cannot stop the writer from overwriting a grain. In a clip player, the copy moves the decoded frame into the grain of the output flow.

The other steps of the loop stay the same. There is no `prepare`, unless the function controls a local source. After the copy, the loop checks that the grain was not overwritten during it.

If a grain is lost, a `follow` loop commits an invalid grain. A `timeline` loop repeats the last good frame, so the input keeps the last good frame until the next one is available. Audio is replaced with silence.

`Setup` reports an error if the input accepts a format that the output does not have, or if the input uses `before` or `after`.

### Parameters and values

- Parameters are what the control plane has set, for example the layout of a multiviewer. They are part of the desired state.
- Rows of tables and assets are also set by the control plane, but without a time. See "Tables" and "Assets".
- Values are what `prepare` has calculated for this tick, for example the mix amount or the current area of a tile that moves. The control plane does not know them.

The management layer passes a schedule to the core: a list of complete parameter sets, ordered by TAI time. The first entry is the set that is active now. The entries after it are changes in the future. In each tick, a loop uses the last entry whose time is not after the time of the tick. A new schedule replaces the old one from its first time on.

A loop can process grains that are older than the current time, because of the latency upstream. When the management layer passes on a new schedule, the core therefore keeps the old sets that a loop still needs before the first time in the new one. It keeps at most 128 old sets, so that the list does not grow while a loop has no input. A new instance has no old sets and uses the first entry also before its time.

The control plane sends the complete schedule after each change. Example: a cut is scheduled in one second, and the operator then moves a fader. Both the active set and the scheduled set must get the new fader value, or the scheduled set would reset the fader when it takes effect. The control plane has the list of changes and calculates all sets from it. The function does not merge changes.

The management layer exchanges the pointer to the schedule atomically, and each loop takes the newest one at the start of a tick. No side waits for the other. A loop does not free an old schedule. It passes it back to the management layer, because freeing memory can take time.

### Tables

```rust
let channels = setup.table::<proto::Channel>("channels", config.channel_count, |channel| check_channel(channel))?;
```

`table` returns a `Table` with the type of the C struct. A loop lists its `id()` in `tables`, and `prepare` and a processor in Rust read the rows with `tables.rows(channels)`. The arguments are the name, the number of rows and a function that checks rules across several fields of a row or with the config. The type is a message with the option `(ix.native)`. Each of its fields needs a default, because a row has its defaults until the control plane sends it. `Setup` checks this by converting an empty message. The default row must also pass the check.

A loop lists the tables that it uses. Several loops can use the same table, and each loop has its own copy of the rows, which is allocated when the instance is created. `prepare` and the processor get the rows as an array of C structs. They also get the version of the last update, and the indexes of the rows that have changed since the previous tick. All rows of a table count as changed after a snapshot and in the first tick. The same applies if one tick has more than 4096 changes or more changes than the table has rows. A processor can use them to calculate only the changed filters. It also calculates the ramps between old and new gains.

A loop with tables has no ticks until the first snapshot. The management layer wakes it after each snapshot. The defaults are only used for rows that a snapshot does not have.

The management layer converts and checks the rows, and has its own copy of all tables. It passes them to each loop in one of two ways:

- An update with up to 256 rows for the loop goes into a queue with room for 64 updates. The loop copies the rows at the start of a tick and passes the update back, so that the management layer frees it.
- A complete copy of the tables replaces everything that was sent before. It is used for a snapshot, for a larger update, and if the queue is full, for example because the loop has no input. It is passed on like a schedule, with a list of the changed rows. The management layer frees the old copy within about a second after the loop has replaced it.

A loop without an input does not take its copy. For the next update, the management layer takes the copy back, changes its rows and passes it on again, so that it does not copy all tables each time. If a copy is replaced before the loop has taken it, the loop does not know all changes, and all rows count as changed.

The loop takes a new copy first and then reads the queue. The management layer numbers all updates of an instance. The loop drops updates that are not newer than its rows. If a number is missing before an update, a newer copy exists, and the loop takes it before it continues. No side waits for the other, and the loop does not allocate or free memory.

### Assets

There are four kinds of asset slots:

```rust
let lut = setup.asset::<proto::Lut>("lut", Location::Host, MAX_LUT_SIZE, Need::Required, |lut| Ok(lut_size(lut)))?;
let zones = setup.asset_message::<proto::Zones>("zones", MAX_ZONES_SIZE, Need::Optional, |zones| check_zones(zones))?;
let atlas = setup.asset_converted("font", MAX_FONT_SIZE, Need::Required, |data| draw_atlas(data))?;
let cues = setup.asset_object("cues", MAX_CUES_SIZE, Need::Optional, CueSheet::load)?;
```

| Kind | Content | Processor in C++ |
|---|---|---|
| `asset` | The bytes from the control plane, and the C struct of their description | Yes |
| `asset_converted` | Bytes and a C struct that a function of the media function creates from the bytes of the control plane | Yes |
| `asset_message` | The C struct of an encoded message | Yes |
| `asset_object` | A Rust value that a function of the media function creates from the bytes | No |

A loop lists the `id()` of its slots in `assets`, and each slot belongs to one loop. `prepare` and a processor in Rust read an asset with `assets.get(lut)`. A processor in C++ declares all slots of its loop except those with `asset_object`. The version of a slot changes with each asset, so a processor can copy a LUT to the GPU only when it is new.

A loop has no ticks while one of its required slots is empty. An optional slot can be empty, so `prepare` and the processor must handle this.

The last argument of `asset` returns the number of bytes that the data must have for a description, or an error if the function cannot use the description. The size in the desired state is compared with it before the transfer, so a processor can calculate positions in the data from the description. The data starts at an address that is a multiple of 64.

The last argument of `asset_message` checks rules across several fields, as for a table. The struct is allocated on the heap, so it can be large.

`asset_converted` is for data that a processor in C++ cannot read itself, for example a font. The function calculates the size of the result, creates an `AssetBuffer` with it, and returns `Raw::new(info, buffer)`. The message of the C struct is not sent by the control plane, so it can be in a separate `.proto` file. The slot has no description in the desired state. The maximum size of the slot does not limit the result, so the function must do this.

The function for a converted or an object slot runs in a blocking task of the management layer, so it can take a long time and allocate memory. It checks the data, and its error has the path of the wrong field.

The loader calculates the hash while it gets the data. If the size and the hash are correct, it converts the data. The management layer then passes the asset to the loop in the same way as a new connection. The loop switches to it when no tick is in progress, also if its input is not connected. It passes the old asset back to the management layer, which frees it. An asset is active when the loop has switched to it.

The memory on the host is allocated for each asset, with the size of the asset. While a new asset is loaded, the slot therefore needs memory for both.

Slots on the GPU are not implemented yet. They are only needed for large images, because a processor can copy a LUT to the GPU itself. Such a slot gets two buffers of the maximum size, which are allocated when the instance is created. The loader copies each chunk into the buffer that the loop does not use, with its own CUDA stream. No GPU memory is then allocated or freed while the loops run, because these calls can delay the work of other streams. An image slot for 2160p v210a needs about 60 MB.

## Time

```rust
pub struct Tick {
    pub index: u64,      // exact, identifies the output grain
    pub time: Timestamp, // TAI time of the index
}
```

The index has a meaning only at the rate of the loop. The time is used for everything that does not depend on this rate, such as parameters, transitions and clip positions. It is rounded to nanoseconds, so conversions between rates start from the index.

A transition is calculated from its start time and the time of the tick, not by counting ticks. A lost grain then does not change the transition.

## Position

```rust
pub struct Position {
    pub index: u64, // grain of the source
    pub phase: f32, // 0 to 1, position between this grain and the next
}
```

Each source converts a tick into a position. For a flow, the position is the grain that contains the output time. For a clip, it is the frame that has to be played at that time.

The phase is 0 if the source and the output have the same rate and play at normal speed. Frame rate conversion and slow motion use it to interpolate.

The position in a flow is calculated from the index of the tick, the rate of the loop and the rate of the flow. The calculation uses integers and rounds down. If the rates are equal, the index is used as it is. `mxlTimestampToIndex` is not used for this, because it rounds to the nearest index. For an input with 25 grains per second and an output with 50, it would select grains that are not due yet.

## Source

```rust
pub trait Source: Send {
    fn advance(&mut self, tick: Tick);
    fn position(&self) -> Option<Position>;
    fn newest(&self) -> Option<u64>;
    fn notification(&self) -> Option<Notification>;
    fn check(&mut self, index: u64) -> Availability;
    fn grain(&mut self, index: u64) -> Option<Grain>;
}
```

None of these functions block.

- `advance` is called once per tick, before the other functions. A clip source moves its playback position here and requests the next frames from its decoder thread.
- `position` is empty if the source has no position, for example a browser engine that only has a newest frame.
- `notification` returns the address and the current value of the counter of an MXL flow. It is empty for a local source, which increments the counter of the loop thread instead. See "Waiting".
- `check` returns `Ready`, `Pending` if the grain is not there yet, `Lost` if it can no longer be read, or `Closed` if the source has to be opened again.
- `grain` returns a view of the media with its format and memory location. It keeps the memory allocated and mapped until the loop drops it, which the loop does after the GPU work of the tick has finished.

### Flow source

This source reads an MXL flow. The media stays in the ring buffer of the flow.

| MXL result | Meaning |
|---|---|
| `MXL_STATUS_OK`, index matches | `Ready` |
| `MXL_STATUS_OK`, index does not match | `Lost`, the ring buffer still has an older grain in this position |
| `MXL_STATUS_OK` with `MXL_GRAIN_FLAG_INVALID` | `Lost`, the producer has marked the grain as invalid or has skipped it |
| `MXL_ERR_TIMEOUT`, `MXL_ERR_OUT_OF_RANGE_TOO_EARLY` | `Pending`, or `Lost` if the flow has a newer grain |
| `MXL_ERR_OUT_OF_RANGE_TOO_LATE` | `Lost` |
| `MXL_ERR_FLOW_INVALID` | `Closed` |

If a running writer skips indexes, MXL marks the skipped grains as invalid. This does not work across a writer crash. A new writer opens the existing flow and does not know the last index of the old one, so the grains between them are not marked. A read of such an index returns `MXL_STATUS_OK` and an older grain without the invalid flag. The MXL reader does not compare the index, so the flow source does. This was tested with MXL 1.1.0 by killing a writer.

MXL also does not mark the grains before the first one of a new flow. A read of them returns `MXL_ERR_TIMEOUT`, as for a grain that is not complete. The flow source therefore returns `Lost` for each incomplete grain before the head.

A flow keeps 200 ms of media by default, which is 10 grains at 50 grains per second. A writer can overwrite a grain while a slow function is still reading it. After the work of the tick has finished, the loop therefore checks that all grains read directly from a flow are still available. If not, it marks the output grain as invalid and reports it.

The flow source only uses the MXL functions that do not block.

Another process can change the memory of a flow at any time. The core therefore handles it with raw pointers and does not keep Rust references to it.

### MXL bindings

The core has its own thin wrapper around `mxl-sys`. It uses the `mxl` crate only to load the library and for its error type, for these reasons:

- In the `mxl` crate, a grain cannot be marked as invalid.
- An open grain borrows the writer, so a loop cannot keep it while it waits for the GPU.
- The handle of an instance is not public. Using `mxl-sys` only for writing would need a second instance.

An MXL instance has one reader for each flow ID and returns the same one again as long as it is open. This has two consequences:

- A source must be released before its flow can be opened again. Otherwise the new source has the old, closed flow.
- Two inputs with the same flow share a reader. MXL readers are not thread-safe, so this must be solved before a function can have several loops that read the same flow.

A new flow has the head index 0 until the first grain is written. The source then reports that there is no newest grain, and the loop waits.

### Local sources

Clip decoders, replay stores and browser engines have their own threads. They write into a fixed pool of buffers that is allocated when the instance is created, and pass complete grains to the loop through a bounded queue. A buffer returns to the pool when the loop has released it. If the pool is empty, the source thread waits. The loop never waits for the pool.

The source and its queue are written in Rust. A decoder can be a C or C++ library that the source thread calls.

A clip source has these transport parameters: clip, start time, start position and speed. The position follows from the time of the tick. If the speed changes while the clip plays, `advance` continues from the current position with the new speed. The source reports an event when the frames at the start position are decoded and the clip can start without delay.

## Input

`video_input` declares an input with `Select::At`, and `video_input_with` one with another selection. `InputOptions` does not exist yet.

```rust
setup.video_input("tile0", Location::Gpu, InputOptions {
    accepts: Accepts::UpTo { pixels: vec![V210, V210A], width: 3840, height: 2160 },
    select: Select::Latest,
    before: 0,
    after: 0,
});
```

| Property | Values | Default |
|---|---|---|
| Kind | Video, audio, data or clip | |
| Location | `Host` or `Gpu`, for video and clips. Audio and data are always in host memory | |
| `accepts` | `Only`: one format, including the grain rate. `Within`: the same, but the size can be smaller. `UpTo`: pixel formats and a maximum size, with any grain rate | None, must be set |
| `select` | `At`: the grain at the output time. `Latest`: the newest complete grain, only in `timeline` and `adaptive` loops | `At` |
| `before`, `after` | Number of additional grains around the position | 0 |

`VideoFormat` has the pixel format, the size, the grain rate, and three properties for the color. Their names and values in a flow definition come from the NMOS parameter registers:

| Field | Attribute in the flow | Values | Default |
|---|---|---|---|
| `colorspace` | `colorspace` | BT601, BT709, BT2020, BT2100 | BT709 |
| `transfer` | `transfer_characteristic` | SDR, HLG, PQ | SDR |
| `range` | `component_range` | NARROW, FULL, FULLPROTECT | NARROW |

FULLPROTECT is not allowed with BT2100. A flow without one of the attributes has the default, also when an output continues an existing flow. An input with `Only` or `Within` does not accept a flow with another color. An input with `UpTo` accepts all of them.

Memory is allocated for the maximum of `accepts`. The accepted formats can come from the configuration of the instance.

The kind fixes the source. A video input reads an MXL flow. A clip input reads a clip source and has an additional function for transport parameters, which `prepare` calls.

`after` adds latency, because the function has to wait for later grains. The deadline offset must include it. `Latest` cannot be combined with `before` or `after`, and never waits.

With `Latest`, the input uses the newest grain that is complete and valid, whatever its index and the rate of the flow are. This grain stays without a limit, also after its flow is closed or replaced, until the control plane disconnects the input.

### What the processor gets

| Value | Content |
|---|---|
| Frames | The grain at the position and the window around it. Always valid memory |
| Color | The color space, transfer characteristic and range of each frame |
| State | `Live`, `Repeated`, `Replaced`, `Skipped` or `Unconnected` |
| Age | Time between the tick and the grain |
| Phase | Phase of the position. Is 0 with `Latest` |

A processor that does not need the state can ignore it. `Repeated` is the last good grain. In the last three states, the frame is black.

The color belongs to the frame, because a new connection of an `UpTo` input can change it. A repeated grain from an earlier connection keeps the color of its flow. A black frame has the color of the format in `Only` or `Within`, and BT709, SDR and NARROW with `UpTo`.

With `Latest`, a grain is `Live` as long as its flow is open and has no newer grain that is invalid or lost. This also applies if earlier ticks have used the grain, so the grains of a slower flow are always `Live`. A stopped source is also `Live` while its flow is open, and only its age increases. A processor therefore detects a stopped source by the age and not by the state. A newer grain that is not complete yet does not change the state. The grain is `Repeated` if a newer one is invalid or lost, if the flow was closed, or if a new flow has no good grain yet. Only `Repeated` and `Replaced` count as replaced grains in the statistics.

In C++, the type of a frame contains the memory location, so a step for the CPU does not compile with a GPU frame. The compiler cannot check this between Rust and C++. The processor declares the location of each slot, and `Setup` compares it.

### Memory

If the grain is already in the right location, the input passes on the view. Otherwise it copies the grain into a buffer of its own pool, or into the buffer of the sink if the loop has no processor. It keeps the copy while the grain is still needed, so that grains in a window, repeated grains and inputs with a lower rate are copied only once.

A repeated grain needs its own copy or an unchanged ring buffer. A stopped writer does not overwrite its grains, so the last one can still be read from the flow. If the writer continues but one grain is lost, the previous grain is still in the ring buffer for some time. The input copies it before it is overwritten.

### Upload to the GPU

CUDA copies memory that is not registered with the CPU, and the calling thread is busy during this time. MXL maps flows read-only, and the current hosts cannot register read-only memory. The input therefore maps the grain files a second time with write access and registers this mapping. It never writes to it. CPU steps use the read-only mapping of MXL.

This has these consequences:

- A function needs write permission for the domain, also if it only reads flows. This is accepted until MXL has GPU-native exchange.
- The names of the grain files and the payload offset of 8192 bytes are internal details of MXL. The code for them is in the same file as the code for the notification counter.
- Registering a 1080p flow with 10 grains takes 3.5 ms on the RTX 4000 Ada and 8.6 ms on the RTX A5000. An earlier measurement had 60 to 100 ms. The management layer does this when it opens a flow, before the loop uses it.
- The CUDA calls of a running loop in the same process wait for a registration, and also when it is removed. There is a pause of 1 ms after each grain, so that a tick does not wait for several of them. Opening a flow takes 14 and 23 ms with these pauses.

Longest processing time of a 1080p tick while another flow is opened and released all the time:

| | RTX 4000 Ada | RTX A5000 |
|---|---|---|
| No other flow | 1.2 ms | 1.9 ms |
| Without pauses | 7.5 ms | 9.9 ms |
| Pauses of 1 ms | 1.6 ms | 2.8 ms |
| Pauses of 2 ms | 1.1 ms | 2.5 ms |

Measured in unprivileged pods, median for one 1080p grain:

| | RTX 4000 Ada | RTX A5000 |
|---|---|---|
| CPU time to start the work, mapping of MXL | 591 µs | 944 µs |
| CPU time to start the work, registered mapping | 33 µs | 53 µs |
| Time until the work is done, mapping of MXL | 730 µs | 1123 µs |
| Time until the work is done, registered mapping | 337 µs | 736 µs |

### Audio

The unit is the range of samples between two ticks. At 48 kHz and 60000/1001 ticks per second, the number of samples alternates between 800 and 801, so the processor gets the count with each call. `before` and `after` are numbers of samples.

Audio is always copied into contiguous memory, one block per channel. The amount of data is small, and a range in an MXL ring buffer can consist of two parts. Missing audio is replaced with silence and is not repeated. The input fades in for 5 ms after a gap and after a new connection. It cannot fade out before a gap, because the samples before it have already been processed.

All flows have 48 kHz and 32-bit float samples. An input accepts only flows with its number of channels.

The memory of each channel starts at a multiple of 64 bytes, and the number of samples is a multiple of 48. A processor can therefore use SIMD instructions without code for the remaining samples.

The input copies a block and then checks that the writer did not overwrite it during the copy. The processor therefore has correct samples, even if the writer overwrites them during the tick.

### Ancillary data

Missing data is replaced with an empty grain and is not repeated.

## Output and sink

### Output

An output gives the processor the memory for the current tick. It belongs to one loop.

| Kind | Memory |
|---|---|
| Video | One frame, on the host or the GPU |
| Audio | Contiguous memory for the samples of the tick, one block per channel |
| Data | One ancillary data grain. The processor sets the length |

The memory is always valid. If the sink cannot take a grain, the output provides memory whose content is discarded, so the processor does not need to handle this.

Each loop with GPU slots has two CUDA streams. The copies of the inputs are in one, and the processor and the copies of the outputs add their work to the other. The GPU can then process the first inputs while it copies the others. An event follows each copy, and the stream of the processor waits for it before the first work that uses the frame. `Native` adds the waits for all inputs before `process`, unless the processor adds them itself (see `waitsForInputs` in [c-api.md](c-api.md)). At the end of the tick, the stream of the processor also waits for the copies that no work has used.

The GPU does the copies from the host one after the other, for all streams. A processor that copies data from the host in each tick therefore waits until the copies of all inputs have finished. For small data, a kernel that reads registered host memory avoids this. `GpuTextPainter` does this for its glyphs.

The format is fixed when the instance is created, and the frame of the output has its color. The output creates the flow definition from it. MXL does not read the color attributes in it, but other functions do.

### Sink

```rust
pub trait Sink: Send {
    fn open(&mut self, tick: Tick) -> Option<Buffer>;
    fn commit(&mut self, tick: Tick, buffer: Buffer, validity: Validity);
    fn drain(self: Box<Self>, deadline: Timestamp);
}
```

- `open` returns the memory for one grain. It is empty if the sink has no free memory. The grain is then lost and reported.
- `commit` passes the grain on. It is called after the GPU work has finished, and is also called for invalid grains.
- `drain` is called on stop, after the loops have ended. A recorder writes its queue and finishes the file. This is the only function that blocks.

A loop never waits for a sink.

### End of a tick

After the processor has returned, or the copy of a loop without a processor has been started, the loop does these steps:

1. It adds the copies from GPU outputs to host memory to the stream, and then a host function that increments the counter of the loop thread.
2. It returns from `run` and waits for the counter. Other loops can run on the thread during this time.
3. It checks that no input grain was overwritten while it was used.
4. It commits all outputs with the same validity.

A loop has only one tick in progress. The next tick starts after the commit. The time for the processor, the GPU work and the copies must therefore be shorter than the period of the loop. Several ticks at the same time would only help if different parts of the GPU could work on them in parallel, and a flow writer can only have one open grain.

### Flow sink

This sink writes an MXL flow. A CPU function writes directly into the grain. For a GPU function, the memory of all grains is registered with CUDA when the instance is created, and the output is one of these:

- The function writes into GPU memory, and the output copies the frame into the grain. This is the default. A step can read and overwrite the frame, for example for several layers.
- The last step writes directly into the grain. In a test, this was faster by 0.12 ms on the RTX 4000 Ada. It is only possible if the step writes each word once and does not read it. The function selects it with an option of the output. The processor must be written for this.

An invalid grain has `MXL_GRAIN_FLAG_INVALID` and all slices set, so that readers do not wait for it.

If a flow already exists when the instance starts, its previous writer has crashed. The sink then reads the head index and does the following:

- It writes one invalid grain directly after the head, or at the start of the ring buffer range if the gap is longer. When it writes the next grain, MXL marks the grains between them as invalid. Without this, readers get old grains from before the crash.
- It does not write an index that is not after the head. MXL accepts such a grain from a new writer and moves the head backwards.

Both were tested with MXL 1.1.0.

### Packet flow output

`Setup::packet_output` creates a packet flow for coded video, see [packet-flow.md](packet-flow.md). It is for encoders that finish each frame in the tick of its grain, such as JPEG XS. An encoder that returns packets several grains later needs a queue sink.

The processor has a slot with data on the host. It writes one complete frame to the memory of the output and sets its size in `process`. If the size is 0, the loop fails and nothing is written. For a processor on the GPU, this memory is registered with CUDA, so that the GPU can write to it. The output copies the frame into the flow after the GPU work has finished. The flow has 16 slots with the maximum size of a frame.

A packet flow has no invalid entries. If the grain is lost or was overwritten during the tick, nothing is written, and the next entry has the flag `discontinuity`. This also applies if no entry was written before.

### Packet flow input

`Setup::packet_input` declares an input for packet flows with coded video. The loop is declared with `follow` and runs once for each frame. The input accepts a flow with the same format and media type, and with a bit rate up to the one of the declared maximum size.

The processor has a slot with data on the host. The input copies each frame from the flow into this memory before the tick. For a processor on the GPU, the memory is registered with CUDA. The writer cannot change the copy, so there is no check at the end of the tick.

The index of a tick is the one of the grain with the nearest time. If the times are in the middle between two grains, small differences could change the nearest one. The next index is therefore also used if its time is up to 3/4 of a period away.

Frames are read in their order. If the next frame has a higher index than the expected one, the frames between them are lost, and the output has invalid grains for them. The same applies to a frame that is larger than the maximum. A frame with a lower index is skipped, because an MXL flow cannot go back. If the times of a sender jump back, there is no output until they reach the last index again. A frame whose time is more than 1 s in the future is also skipped, because the output could not go back after it. `Stats::dropped` counts the skipped frames.

The processor can find out that it cannot use a frame, for example because the codestream is damaged. `finish` then returns `Validity::Invalid`, or throws `ix::InvalidInput` in C++. The outputs of this tick are invalid, `Stats::rejected` counts it, and the loop continues.

### Audio flow sink

An audio flow has no flag for invalid samples. For a lost block, the output has silence, so readers cannot distinguish a gap from silence.

If a running writer skips samples, MXL replaces them with silence. A new writer does not know the head of the old one, so after a crash the samples between them are not replaced. The sink therefore writes silence after the old head before it writes its first block, up to one half of the ring buffer. It does not write a block that begins before the head. With another writer that does not do this, a reader gets up to 200 ms of old audio after a crash, and the source cannot detect it.

MXL wakes the readers of an audio flow only once per 10 ms by default. The sink sets `maxCommitBatchSizeHint` and `maxSyncBatchSizeHint` to its block size, so that readers wake for each block. For a flow of another writer with a larger value, a loop with small blocks runs later.

MXL does not set the time of the last commit for audio, so the statistics of a loop with audio have no latency.

### Queue sink

Recorders, encoders and senders have their own thread. Each has a fixed pool of buffers that is allocated when the instance is created. `open` takes a buffer from the pool, `commit` puts it into a queue, and the sink thread returns it to the pool. If the pool is empty, new grains are lost and the loop continues. The memory of the pool is where the consumer needs it, for example on the GPU for a hardware encoder.

A sink with several outputs, such as a recording with video and audio, has one queue for each output. Each output belongs to one loop, so a queue has one writer and one reader and needs no lock. The sink thread takes the entry with the earliest time from all queues. If one queue is empty, it waits for it for a limited time, by default 500 ms, so that a stopped audio flow does not stop the recording. The queues must be longer than this.

An invalid grain is recorded as a gap. The recording keeps the TAI time of each grain.

Queue sinks are written in Rust. An encoder can be a C or C++ library that the sink thread calls. The memory of the grain stays valid until the encoder has released it.

### Network sinks

A sink for a network protocol without exact send times, such as HLS, is a tokio task. It has the same pool and queue as other queue sinks, so a slow client or network does not delay the loop.

An HLS streamer works as follows:

1. A `follow` loop without a processor copies the grains of the flow into the buffers of a queue sink. If the picture has to be scaled or converted, the loop has a processor.
2. The thread of the sink calls the encoder. Encoding on the CPU is not allowed on the tokio runtime, because it would delay the connection to the control plane.
3. The packets go through a bounded queue to a tokio task, which creates the segments and playlists and answers HTTP requests.

### Synchronous sender

An ST 2110 sender is a queue sink. Its thread sends each grain at the time of the index plus its own offset. This offset must be larger than the offset of the loop, by at least the time for the processor and the copies. If a grain is not there in time, the loop has fallen behind. The sender then repeats the last grain, so that the stream continues, and reports it.

## Loops

A function declares each loop with one of these calls:

- `setup.follow(input, ...)`: the loop runs for each grain of one input and waits for it without a deadline. The output keeps its index. A lost grain is not replaced. The loop writes an output grain that is marked as invalid, or a block of silence, so that functions downstream do not wait for it. If the producer stops, the loop produces nothing.
- `setup.timeline(rate, max_repeats, ...)`: the loop runs for each index of the output rate. It calls the processor when all inputs that are not skipped are ready, but not before the time of the index. At the deadline, which is the time of the index plus the offset, it replaces what is missing. An input without a flow or with `Latest` is not waited for.
- `setup.adaptive(rate, max_repeats, ...)`: the same as `timeline`, but the loop selects its offset itself, up to the configured one. It does not wait for inputs that are later than this or have stopped. The processor and `prepare` are the same as for `timeline`.

The lower limit in `timeline` and `adaptive` matters for functions whose inputs are always ready, such as a clip player or a multiviewer. Without it they would run faster than real time.

A `follow` loop can have more inputs, for example a graphic that is keyed over the followed video. They must use `Latest`, so that they never delay the loop. `Setup` reports an error for other inputs. A function that has to align several inputs uses `timeline` or `adaptive`.

A missing grain is replaced with the newest one before it, if this one is not more than `max_repeats` ticks old, and otherwise with black. This limit does not apply to an input with `Latest`. The age is calculated from the times of the grain and the tick, so an input that was skipped does not repeat an old grain. The last good frame is kept when the flow is closed or replaced, but not when the control plane disconnects the input. The loop also has ticks if no input is connected.

An input that is skipped is not read, but the loop still checks if its flow is closed, so that it is opened again before it is needed.

The first index of a `timeline` or `adaptive` loop is the one after the current time. If a `timeline` loop falls behind, it continues with the first index whose deadline has not passed, and reports the skipped grains. When the output writes the next grain, MXL marks the skipped ones as invalid.

### Offset of an adaptive loop

A `timeline` loop waits for a stopped input until the deadline in each tick, so one stopped source delays the output by the complete offset. An `adaptive` loop measures the lateness of each input, which is the time between the TAI time of an index and the commit of its grain.

It calculates the lateness from the head index of the flow and the current time, and not from `lastWriteTime`, which MXL writes separately from the head and does not set for audio. When the loop finds a new head, its lateness is not above the current time minus the time of its index. This value is exact for the input that the loop has waited for, apart from the time to wake up. For the others it can be too high, but not above the offset at which the loop has looked. The first value of an input can be too high by one period. If a grain was missing when the loop looked before, its lateness is at least the one at that time.

An input can be read in a range of offsets. The range begins at the highest lateness of the last 5 to 10 seconds plus 2 ms. It ends when the writer can overwrite the grain, minus the average processing time. In each tick, the loop selects the offset that is in the ranges of the largest number of inputs that are not skipped, and the lowest one if there are several. It waits only for these inputs. The offset is a deadline: if all of them are ready earlier, the tick starts earlier. A change of the offset does not repeat or skip an index.

If the grain after the head is missing for longer than the configured maximum, the loop does not wait for the input anymore and reports `Late`. This applies to a stopped source and to one that is always too late. The input is still read, so it has its newest grain before the time of the tick, with the state `Repeated`. `max_repeats` must be large enough for this. When the input has a new grain within the maximum, the loop waits for it again and reports `OnTime`. If it is not certain that the grains are within the maximum, the loop waits for the next one to find out. If the input is late again within 10 seconds after such an attempt, the next one is after 1 second, and this time is doubled up to 60 seconds.

An input whose source depends on the output of the same loop is always later than the offset. The loop increases the offset up to the maximum, then does not wait for the input anymore. It tries the input again after increasing times of up to 60 seconds. Each attempt delays a few ticks.

An `adaptive` loop skips a tick only when it is later than the configured maximum or when the grains of all inputs can be overwritten. It does not skip a tick that has missed its own deadline.

The offset and the lateness are not reported to the control plane yet. The statistics have the time from the index to the start of the ticks.

### Running a loop

A loop never blocks its thread. It is a state machine that runs as far as it can and returns what it needs to continue:

```rust
pub struct WaitFor {
    pub flow: Option<Notification>,  // counter of an MXL flow
    pub timeout: Option<Duration>,   // continue after this time in any case
}

fn run(&mut self) -> WaitFor;
```

It also returns after each start of a tick, so that a loop that is always behind can be stopped.

The thread always waits for its own counter as well. Finished GPU work, local sources and new connections change this counter, so they need no field.

If several inputs are missing, the loop returns them one after the other with the same deadline. The result is the same as waiting for all of them at once, and it also works for a mix of flows and local sources.

### Threads

The number of threads in the whole system must be as small as possible. Earlier experiments have shown that this is one of the best ways to run many functions on one host.

In the first version, each loop has its own thread. A small runner calls `run` and then waits for the result.

Later, a scheduler will run several loops on one thread. It runs the loop with the earliest deadline among those that are ready. Media functions do not change. A long CPU step delays the other loops on the same thread, so loops with such steps keep their own thread.

Other threads:

- The management layer uses the single-threaded runtime of tokio. Loops never run on it, because a media deadline must not depend on network requests.
- CPU steps that are too slow for one thread share one small pool per process, which belongs to the C++ code.
- The number of threads in clip decoders and encoders is limited explicitly.
- The CUDA driver starts its own threads in each process. In a test there were 5, and one more for host functions.

### Waiting

A thread waits with `futex_waitv`, which returns when any of up to 128 futexes changes. The same call is used for one loop per thread and for the scheduler. These futexes are in the list:

- The notification counter of each MXL flow that a loop waits for.
- One counter of the thread for everything else: complete frames of local sources, new connections, stop, and finished GPU work. A CUDA host function increments it when the GPU work of a loop has finished.

```rust
pub struct Notification {
    pub address: *const u32,
    pub value: u32,
}
```

The value of a flow counter must be read before `check` is called, and the value of the thread counter before `run` is called. Otherwise a change between the two calls is missed until the next one. If a value has already changed, `futex_waitv` returns at once.

The futex of a flow is shared between processes, the futex of the thread is private.

The thread counter has no information about which GPU work has finished. Each loop therefore has its own completion counter, which the host function increments first. The loop does not use `cudaStreamQuery` for this, because the stream is still busy while the host function runs.

`futex_waitv` does not support the TAI clock, so deadlines are converted to `CLOCK_MONOTONIC`. A wait is at most 100 ms long, because a flow that has been replaced does not change its old counter. The loop then calls `check`, which returns `Closed`. If GPU work is not finished after this time, the loop checks the stream for errors.

MXL has no public function for the address of the counter. A reader can only wait for one flow, and a synchronization group waits until all its flows are ready. The flow source therefore maps the `data` file of the flow read-only. The counter follows `mxlFlowInfo` and the inode, at offset 2056. This is an internal detail of MXL that can change, so the code for it is in one file, checks the version and size in `mxlFlowInfo`, and has a test. It is removed when MXL can notify when any flow of a group is ready.

An audio flow changes its counter once per batch of samples, as configured by its writer, and not for each commit.

This was tested with MXL 1.1.0 on Linux 6.18 in unprivileged pods with the default seccomp profile. The median time between commit and wake-up was 32 and 64 µs on the two GPU nodes. The median time between the CUDA host function and the wake-up was 13 and 18 µs. In a separate test, one thread waited for three flows of another process and one counter of its own, and saw all 600 commits.

### Several instances in one process

A container runs one instance for now. A scheduler can only share threads within one process, so a high density will probably need several instances in one process. A crash then ends all of them. To keep this possible, the core has no global state, and all state of a C++ processor belongs to its handle.

### Audio blocks

Audio has no grains, so a loop that only processes audio works in blocks of a fixed number of samples. The block size is an argument of the loop:

```rust
setup.follow_blocks(audio, config.block_size, Loop { ... });
setup.timeline_blocks(config.block_size, Loop { ... });
```

Block `k` contains the samples from `k * size` to `k * size + size - 1`, counted from the TAI epoch. `Tick::index` is the number of the block, and the rate of the loop is the sample rate divided by the block size. All functions with the same block size therefore have the same block boundaries, also after a restart.

The default is 480 samples, which is 10 ms at 48 kHz. The control plane can set another multiple of 48, up to 2400, in the config. Low-delay audio, such as monitoring, uses 48 or 96.

The first function in a chain has to collect a complete block. The following functions with the same block size can start as soon as a block is committed, so the block size adds delay only once. Functions in one chain should use the same size. A smaller block after a larger one does not reduce the delay, and a larger one adds waiting time.

A loop with the rate of a video output does not use blocks. It gets the samples that belong to each video grain. An algorithm that needs a different size, such as an FFT, buffers samples itself.

## Connections

An input is always in one of these states:

| State | Meaning |
|---|---|
| Unconnected | No flow is assigned |
| Opening | The flow does not exist yet or is being opened. The input tries again until it succeeds |
| Connected | The source delivers grains |
| Stalled | The flow is open, but no new grain has been written for some time |

Opening a flow includes checking its format, mapping its grains and registering them with CUDA. This takes too long for a loop, and also for the management layer, because it would delay parameters and table updates. A separate job therefore opens one flow at a time on a thread that only exists while there are jobs. When the flow is open, the management layer passes it to the loop, or releases it if the desired state has changed in the meantime. If the flow does not exist or its format is not accepted, the management layer reports the state of the input, and the input keeps its current flow. The next attempt is 100 ms later, and other flows that wait are opened first.

The jobs also release old flows, because removing a registration can block too. A closed flow must be released before it can be opened again, so there is never more than one job.

The loop switches to the new flow at its next tick. If the new flow has no grain yet, there is a gap, and the input handles it like any other missing grain. Gaps are also accepted when a function starts, stops or crashes. The core does nothing to hide them.

If a flow returns `Closed`, the loop releases the source first, and then the management layer opens the flow again. A flow is also closed when its writer ends normally, because MXL then removes it. The function keeps running and keeps its output flow.

If an input gets a different flow, the new one is opened before the old one is released. When the GPU work with the old flow has finished, the loop passes it back to the management layer, which removes the registration and closes it.

## Events, status and errors

An event is something that must not be missed, such as a lost grain, a closed flow or a finished transition. A loop writes events into a queue to the management layer. The queue has no limit, because a lost event would leave a wrong state. It stays short, because the management layer causes most events itself. Events that can occur in each tick do not exist yet and must be combined. Repeated events of the same type and slot are combined: the loop sends the first one at once, and then at most one per second with the count.

Status is a value where only the newest one matters, such as an audio level or the position of a transition. After the commit, the loop copies the status of the processor to a place where the management layer reads it when it sends status or metrics. There is no queue.

If a processor returns an error or a thread panics, the process ends with an error, and Kubernetes restarts the container. A CUDA context cannot be used after most errors, so the core does not try to continue.

On stop, each loop ends after its current tick. The core then drains the sinks. If the timeout expires, it reports that the recording may be incomplete.

## Test cases

### Clip player

- `timeline` loop with one clip input. It has no processor, except for slow motion with interpolation.
- `prepare` passes the transport parameters to the input. The source calculates the frame and requests the next ones. The frame is already decoded, so the loop starts at the time of the index.
- The decoder is too slow: `check` still returns `Pending` at the deadline, and the last frame is repeated.
- Slow motion with interpolation: `after = 1`, and the processor mixes the two frames by the phase.
- Two clips that follow each other without a gap: two inputs. The second one is prepared while the first one plays, and `prepare` skips the one that is not on air.

### Multiviewer

- `adaptive` loop with 16 video inputs, different formats and rates.
- The tiles have the grains of the same time. A source that is too late or has stopped does not delay the others.
- A source stops: its last grain is shown, and its age increases. The processor shows "NO SIGNAL" when the age is above a limit in the parameters.
- An input with 25 grains per second is copied to the GPU 25 times per second, not 50.
- A tile changes from 1080p to 2160p: the new format is accepted and fits into the allocated memory.
- Audio level meters, which `functions/multiviewer` does not have because a loop cannot have audio and video yet: separate audio inputs with `At`. The processor calculates the levels, keeps the state of the ballistics and draws the meter. The layout of a meter is a parameter, see the example in `c-api.md`.
- A tile moves, which `functions/multiviewer` does not support: `prepare` calculates its current area, and the processor draws it there.

### Recorder

- Two `follow` loops, one for video grains and one for audio blocks. The recording has one output for each of them.
- Neither loop has a processor. The inputs copy the media into the buffers of the sink. The sink thread encodes it and writes the file.
- Recording starts and stops with a parameter that contains a TAI time, not with the instance. The instance is already connected, so the recording starts on an exact grain.
- The disk is too slow: the pool is empty, and the lost grains are reported. The loops continue.
- The audio flow stops: the recording continues with video after 500 ms.

### HLS streamer

- Two `follow` loops without a processor, one for video grains and one for audio blocks, with one queue sink that has two outputs.
- The encoder is too slow: the pool is empty, and the lost grains are reported. The loops continue.
- A client is slow or disconnects: only its HTTP request is affected.
- The flow stops: no new segments are created until it returns.
