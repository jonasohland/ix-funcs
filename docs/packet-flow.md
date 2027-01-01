# Packet flows

A packet flow has coded video or audio in shared memory. The function that sends and receives RTP uses packet flows to exchange media with the encoder and decoder functions, which run in other processes on the same host. `functions/jpeg-xs-encoder` and `functions/jpeg-xs-cpu-encoder` write them, `functions/jpeg-xs-decoder` and `functions/jpeg-xs-cpu-decoder` read them, and `functions/rtp` does both. The code is in `crates/ix-packet-flow`, which does not depend on MXL or `ix-core`.

An entry of a flow is a coded frame or a NAL unit, not an RTP packet. The RTP function splits entries into packets and joins them again, so encoders and decoders do not depend on RTP. A flow has one stream, one writer and any number of readers. Video and audio have separate flows.

The writer never waits for a reader. It overwrites the oldest entries, as in MXL. A reader that is too slow loses entries, and a reader that crashes has no effect on the others.

## Files

A flow is the directory `<uuid>.ix-packet-flow` in the MXL domain. MXL ignores it, because its functions only use directories that end with `.mxl-flow`. The directory has two files:

- `flow_def.json` is the definition of the stream. The library passes it to the readers and does not interpret it. For video, it has the fields of an MXL flow definition with v210, with these differences: `media_type` is the coded format, for example `video/jxsv`, and `bit_rate` is the maximum bit rate in kbit/s, as in NMOS. `CodedVideo::to_definition` in `ix-core` creates it, and `CodedVideoInfo` reads it. The fields for audio are not defined yet.
- `data` is the shared memory. All processes map the complete file.

`data` starts with a header, followed by the descriptors of all slots and the payloads of all slots. The writer chooses the number of slots and the size of a payload when it creates the flow. Both are fixed after that, and all memory is allocated. If the tmpfs does not have enough space, the creation fails.

| Part | Content |
|---|---|
| Header | Magic number, version, number and size of the slots, index after the last committed slot, reserved index, counter, closed flag |
| Descriptor | Slot index, size, presentation and decoding time, TAI time of the commit, flags |
| Payload | Data of the entry |

Slot indexes start at 0 for a new flow and increase with each slot. The position in the ring is the index modulo the number of slots. If the layout changes, `VERSION` in `layout.rs` must be increased.

An entry that is larger than a slot uses several consecutive slots, up to half of all slots. The slots should be large enough for most entries, because each entry uses at least one complete slot.

## Creating and removing a flow

The writer has an exclusive `flock` on `data` while it exists. The kernel releases the lock when the process ends, so a flow without a lock belongs to a writer that has crashed.

`Writer::create` prepares a temporary directory in the domain, locks `data`, and renames the directory. Readers never see an incomplete flow. If the name is already used, there are two cases:

- The flow is locked. `create` returns `InUse`. This can also happen for a short time while another process removes the flow, so the caller should try again.
- The flow is not locked. `create` closes and removes it, and then publishes its own.

MXL differs in both cases. It allows several writers, and a new writer continues an existing flow. A packet flow is replaced instead, so the new writer does not have to repair incomplete entries, and it can use another format or size.

When the writer is dropped, it closes the flow, wakes the readers and removes the directory. The mappings of the readers stay valid. They can read the remaining entries and then get `Closed`.

`remove_unused` removes all flows in a domain without a lock, and temporary directories of crashed processes that are older than one minute. Nothing calls it yet.

A writer needs write permission for the domain, and for the files of a flow that it replaces. A reader only needs read permission.

## Writing

`Writer::append` adds data to the open entry and `commit` makes it visible. The size does not have to be known at the start, so a receiver can append the payload of each RTP packet directly to the shared memory. All slots of an entry become visible at the same time. `discard` removes the data of an entry that is not committed, but it has still overwritten the oldest slots.

`EntryInfo` has the times and these flags:

- `keyframe`: a decoder can start at this entry. With NAL units, only the first one of the frame has the flag, for example a parameter set. For audio, each frame that can be decoded independently must have it.
- `discontinuity`: data is missing before this entry, for example because an RTP packet was lost.
- `end_of_frame`: the last entry of a frame. If the entries are complete frames, each one has it.

### JPEG XS

An entry is one complete codestream, from the marker SOC to the marker EOC. It has no video support box and no color specification box, which RFC 9134 requires in the RTP payload. The RTP function creates them from the definition and the picture header of the codestream. Both times are the TAI time of the grain, and `keyframe` and `end_of_frame` are always set. If a grain is lost, the flow has no entry for it, and the next one has `discontinuity`.

## Reading

`Reader::read` copies the next entry into a buffer of the reader and does not block. Its result is one of these:

- `Entry`: the buffer has the entry.
- `Pending`: there is no new entry.
- `Lost`: the writer has overwritten the next entry. The reader continues at the newest keyframe in the flow, or after the last entry if there is none. A new reader starts at the same position.
- `Closed`: there will be no more entries. The reader has to open the flow again.

`Reader::read_to` copies the entry into memory of a fixed size instead, for example memory that is registered with CUDA. It skips an entry that is larger. `peek` returns the next entry without its data, and `skip` continues after it.

After `Reader::read_in_place`, `entry_data` returns the entry in the shared memory as `SharedBytes`, without a copy. Only an entry that continues at the start of the ring is copied. The writer can overwrite the entry after the call, and the reader does not detect it.

The error `Damaged` means that the descriptors are not consistent although they were not overwritten. The reader does not continue after it, so the flow has to be opened again.

If a writer crashes, its readers get `Pending` until another process replaces or removes the flow.

The writer can overwrite an entry while a reader copies it. Before the writer changes a slot, it stores the index after this slot as the reserved index. The reader loads the reserved index after the copy. If the first slot of the entry has been reserved again, the copy can be wrong, and the reader returns `Lost`. The reserved index never decreases, also not after a discarded entry.

## Waiting

The header has a 32-bit counter that is used as a futex. The writer increments it and wakes all readers after each commit and when the flow is closed. `Reader::wait` returns when `read` has a result other than `Pending`, or after a timeout. After the timeout, it also checks if `data` was deleted without closing the flow.

A thread that waits for several events uses `Reader::notification`, which returns the address and the value of the counter for `futex_waitv`. It must be called before `read`. Otherwise the thread can miss an entry that is committed between the two calls.

## Tests

`cargo test -p ix-packet-flow` needs no MXL and no GPU. It uses temporary directories in `/dev/shm`. The tests in `lifecycle.rs` kill a process that has a writer, and start several writers for the same flow at the same time. In `entries.rs`, a writer without pauses overwrites the entries of a fast and a slow reader, and the readers compare all bytes.
