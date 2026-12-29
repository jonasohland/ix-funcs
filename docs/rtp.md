# RTP

`functions/rtp` sends packet flows as RTP and writes received RTP to packet flows. It implements `DynamicFunction`, so streams are added and removed while the others continue. An input reads a packet flow and sends it. An output receives a stream and writes a packet flow.

The only codec is JPEG XS, as in RFC 9134 and VSF TR-08, with progressive frames in the codestream packetization mode. These things are not implemented: FEC, RTCP, interlaced video, the slice packetization mode, audio, IPv6, and SDP, which the control plane converts to the parameters.

## Parameters

The settings of all streams are in `Params` in `rtp.proto`. Each input has an entry in `senders` and each output has one in `receivers`, with the same name. The control plane can send them again at any time:

- These changes are applied to an open stream: the paths, the payload type, the offset, the time limit for reordering and the source of the presentation time. Paths that are the same stay open.
- Other changes close the stream and open it again.

An input with a flow that is not JPEG XS, or with a frame rate that JPEG XS cannot signal, gets the status `STATE_NOT_ACCEPTED`.

## Protocol

`crates/ix-rtp` converts entries to packets and back. It has no sockets and no threads. A new codec implements two traits:

- `Packetizer` gets an entry and returns for each packet the bytes before the data and a range of the entry. `Sender` adds the RTP header.
- `Depacketizer` gets the payloads in the correct order and writes them with `Entries`. `Receiver` does everything that is the same for all codecs: headers, duplicates, order, lost packets and presentation times.

`functions/rtp/src/jpeg_xs.rs` creates both from the definition of the flow or the parameters.

A payload is copied once in user space, from the packet buffer to the shared memory of the flow. A packet that has to wait for a missing one stays in its buffer. For sending, an entry is copied once from the flow, because the writer could overwrite it while it is sent.

### JPEG XS

The sender creates the video support box and the color specification box from the definition of the flow and the picture header of the codestream. The data in all packets of a frame has the same size, a multiple of 8 bytes, except in the last one.

The receiver removes the boxes. It drops a frame if a packet is missing or if the size in the picture header is not the configured one, and the next entry has the flag `discontinuity`.

### Two paths

A stream has one or two paths. With two, the sender sends the same packets on both, as in SMPTE ST 2022-7. The receiver combines them by their sequence numbers. If one path fails, the stream continues without loss.

`reorder_limit_us` is the time that a packet waits for the ones before it. It must be longer than the difference between the delays of the paths. After a loss on all paths, the following packets are delayed by at most this time. If the window for waiting packets is full, the receiver reports the missing packets as lost earlier.

The receiver ignores packets with another SSRC, or with sequence numbers that are too far away, while the current stream continues. After 50 ms without packets, the new stream replaces it.

A sender that was started again can have the same SSRC and slightly lower sequence numbers, so its packets look like late duplicates. If the receiver gets only such packets for 100 ms, it starts the stream again. The frames until then are lost, and `ignored` does not count their packets.

### Presentation time

With `TIME_SOURCE_TIMESTAMP`, the RTP timestamps are PTP times. A timestamp has a resolution of 11 µs. If it belongs to the start of a frame at the configured rate, the entry gets the exact time of this frame, as in MXL.

`TIME_SOURCE_ARRIVAL` is for senders without PTP. The arrival of the first packet sets the time, and the following times have the distances of the timestamps. If the difference to the arrival is longer than a frame, the arrival sets the time again.

## The IO thread

One thread sends and receives the packets of all streams. The management layer opens the flows on its own thread and passes them to the IO thread, and closes them there too, because both can take some milliseconds.

The trait `PacketIo` has the functions that depend on the sockets. `SocketIo` implements it with `mio`, `recvmmsg` and `sendmmsg`. An implementation with AF_XDP or DPDK can replace it.

A frame is sent at its presentation time plus `offset_us`. Its packets are distributed over 96 % of the frame period, which is the part of the active lines in SMPTE ST 2110-21. The thread wakes up every 250 µs and sends all packets that are due, so they are sent in small bursts. The function does not claim to conform to a sender type of ST 2110-21. A late frame is sent at once and up to two times faster. If a path is blocked, its remaining packets are dropped at the end of the frame period, so the next frame starts in time on the other path. The thread checks the flows at the same interval, because epoll cannot wait for a futex.

`offset_us` must cover the latency of all functions before this one. The flow keeps 16 frames, so the time between the commit of a frame and its transmission must be shorter than that.

Every 10 s, the thread writes the problems of each stream to the log: lost, damaged and ignored packets, packets missing on one path, late and skipped frames.

The receive buffer of a socket is limited by `net.core.rmem_max`.

## Performance

Measured on 2026-12-29 with 3 bits per pixel and packets of up to 1460 bytes.

Between `ixdev-gpu0` and `ixdev-gpu1`, over the 100 Gbit/s interface, with four 1080p50 streams on two paths each, 2.5 Gbit/s in total. Other tests used the hosts at the same time:

| Value | Result |
|---|---|
| Lost frames | 0 of 2000 |
| IO thread of the sender | 38 % of a CPU |
| IO thread of the receiver | 35 % of a CPU |
| Time of a frame to its commit, offset 2 ms | median 21.4 ms, maximum 21.8 ms |

The minimum possible value of the last row is 21.2 ms, because the packets are sent in 19.2 ms.

In an earlier run with the same streams, in which the packets of the second path did not reach the receiver, no frame was lost, but the maximum of the last row was 97 ms. The cause is not known.

On the development machine over loopback:

- Ten 1080p50 streams, 3.1 Gbit/s, and three 2160p50 streams, 3.7 Gbit/s, had no lost frames.
- Sixteen 1080p50 and four 2160p50 streams, 10 Gbit/s, were too much for the thread. The sender skipped frames.
- The packets of a 1080p50 stream were sent in bursts of 7 or 8, and at most 13.

2160p streams and the spacing of the packets were not measured between two hosts.

## Tests

- `cargo test -p ix-rtp` tests the protocol without sockets: known packets, loss, order, duplicates, two paths and damaged packets.
- `cargo test -p rtp` runs the function with a control plane and sends packets over loopback. It compares all bytes of the received frames, also with loss on both paths and while streams are added and removed. It also tests when the packets of a frame are sent, without sockets.
- `test-pattern write-packets` and `check-packets --generated` write and check flows for measurements.
