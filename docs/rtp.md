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

- `Packetizer` gets an entry, which the writer can overwrite at any time, and returns for each packet the bytes before the data and a range of the entry. `Sender` adds the RTP header.
- `Depacketizer` gets the payloads in the correct order and writes them with `Entries`. `Receiver` does everything that is the same for all codecs: headers, duplicates, order, lost packets and presentation times.

`functions/rtp/src/jpeg_xs.rs` creates both from the definition of the flow or the parameters.

A payload is copied once in user space, from the packet buffer to the shared memory of the flow. A packet that has to wait for a missing one stays in its buffer. A buffer has 64 KB and can have several packets, see `UDP_GRO` in the section about the IO thread, and it is used again when none of them is needed. For sending, there is no copy in user space. The kernel copies the data of each packet from the shared memory of the flow. The function does not detect if the writer overwrites a frame before it is completely sent, see `offset_us` in the section about the IO thread.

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

`offset_us` must cover the latency of all functions before this one. The flow keeps 16 frames, and the writer starts to overwrite a frame about 15 frame periods after its commit. The frame must be completely sent before that, which takes one more frame period after `offset_us`. At 60 fps, `offset_us` must therefore be below about 230 ms. With a larger value, packets can have the data of a newer frame.

Packets of a stream that are due together are passed to the kernel as one message of up to 16 KB, and the kernel or the interface splits it (`UDP_SEGMENT`). The packets of a message must have the same size, and only the last one can be smaller. Packets of 8960 bytes are always sent separately, because the receiver lost packets when several of them were in one message. If the kernel rejects the segmentation, for example because the packets are larger than the MTU, the path sends single messages until it is opened again.

The kernel combines received packets of a stream to one message (`UDP_GRO`), and `receive` in `io/batch.rs` splits it.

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

Two 2160p50 streams on one path each, 2.5 Gbit/s in total, between the same hosts without other tests:

| Value | Result |
|---|---|
| Lost frames | 0 of 1000 |
| IO thread of the sender | 37 % of a CPU |
| IO thread of the receiver | 37 % of a CPU |
| Time of a frame to its commit, offset 2 ms | median 21.4 ms and 21.7 ms, maximum 22.1 ms |

In the first 10 s, 2 of 501 frames of each stream were sent late, by up to 16.5 ms.

The two tables above are from before `UDP_SEGMENT` and `UDP_GRO` were used.

The maximum of one sender on `ixdev-gpu0` and one receiver on `ixdev0`, which has a 25 Gbit/s interface, with 1080p50 streams on one path each. All bytes were compared for 8 s in each run:

| Packets | Streams | Network | IO thread of the sender | IO thread of the receiver | Kernel of the receiver | Lost packets |
|---|---|---|---|---|---|---|
| 1460 bytes, neither | 18 | 5.8 Gbit/s | 92 % | 61 % | 1.1 CPUs | none |
| 1460 bytes, neither | 22 | 7.0 Gbit/s | 94 % | 67 % | 1.2 CPUs | none, but frames up to 120 ms late |
| 1460 bytes, only `UDP_SEGMENT` | 28 | 9.1 Gbit/s | 58 % | 75 % | 1.7 CPUs | none |
| 1460 bytes, only `UDP_SEGMENT` | 32 | 10.4 Gbit/s | 67 % | 82 % | 1.8 CPUs | 1100 to 8000 for each stream |
| 1460 bytes, both | 30 | 9.7 Gbit/s | 63 % | 64 % | 0.7 CPUs | none in 2 runs |
| 1460 bytes, both | 32 | 10.4 Gbit/s | 67 % | 67 % | 0.7 CPUs | none in 2 of 4 runs, otherwise up to about 30 for each stream |
| 1460 bytes, both | 36 | 11.7 Gbit/s | 75 % | 73 % | 0.8 CPUs | some, 16 of 36 streams had gaps |
| 8960 bytes, both | 36 | 11.3 Gbit/s | 70 % | 60 % | 0.5 CPUs | none in 3 runs |

"Kernel of the receiver" is the time in software interrupts, which is not part of the IO thread.

The runs in this table are from before the sender read the frames directly from the shared memory. Without the copy, the IO thread of the sender needs less time:

| Packets | Streams | Network | With the copy | Without the copy |
|---|---|---|---|---|
| 1460 bytes | 28 | 9.1 Gbit/s | 59 % | 52 % |
| 1460 bytes | 40 | 12.9 Gbit/s | 89 % | 80 % |
| 8960 bytes | 36 | 11.3 Gbit/s | 69 % | 58 % |

`ixdev-gpu1` is slower as a receiver, although its interface has 100 Gbit/s. With 28 streams and both options, its IO thread used 84 % of a CPU and about 15,000 packets of each stream were lost. Without `UDP_GRO`, there were about 70,000. It has only 8 CPUs, and the programs that check the frames also run on them.

Between two `g5g.xlarge` instances on AWS (4 CPUs, Graviton2) in one availability zone, with 1080p50 streams, packets of 1460 bytes and an MTU of 1500, without the copy in the sender. All bytes were compared for 8 s in each run:

| Streams | Network | IO thread of the sender | IO thread of the receiver | Result |
|---|---|---|---|---|
| 12 | 3.9 Gbit/s | 50 % | 35 % | no lost packets |
| 20 | 6.5 Gbit/s | 82 % | 54 % | no lost packets |
| 24 | 7.8 Gbit/s | 91 % | 64 % | no lost packets |
| 28 | 9.1 Gbit/s | 92 % | 61 % | no lost packets in 2 runs, but frames up to 7.5 ms late |
| 32 | 9.9 Gbit/s | 95 % | 57 % | lost packets, and frames up to 300 ms late |

The network interface does not support `UDP_SEGMENT`, so the kernel splits the messages. In a run of 5 minutes with 24 streams, the rate did not change, and 2 of the streams lost 209 packets in total.

The spacing of the packets was not measured between two hosts.

## Tests

- `cargo test -p ix-rtp` tests the protocol without sockets: known packets, loss, order, duplicates, two paths and damaged packets.
- `cargo test -p rtp` runs the function with a control plane and sends packets over loopback. It compares all bytes of the received frames, also with loss on both paths and while streams are added and removed. It also tests when the packets of a frame are sent, without sockets.
- `test-pattern write-packets` and `check-packets --generated` write and check flows for measurements.
