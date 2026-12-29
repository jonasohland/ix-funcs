use std::{
    ops::Range,
    time::{Duration, Instant},
};

use ix_packet_flow::Writer;

use crate::{
    Clock, Entries, FrameRate, Header, Result, TimeSource,
    entries::EntryState,
    presentation::PresentationClock,
    reorder::{Next, Rejected, Reorder},
};

/// A stream with another source or with numbers outside of the window replaces the current one after this time
/// without packets. A second sender for the same address therefore does not disturb the first one.
const SILENCE: Duration = Duration::from_millis(50);
/// After this time with only late packets, they belong to a new stream with the same source. Late packets of the
/// current stream follow the other path by at most the time limit for reordering, which is shorter.
const MAX_LATE_TIME: Duration = Duration::from_millis(100);

pub const MAX_PATHS: usize = 2;

/// The part of a receiver that is different for each codec. The packets are in order.
pub trait Depacketizer: Send {
    /// Adds the payload to the open entry, or commits or discards entries. All packets with one timestamp belong to
    /// the same frame. After an error, the caller discards the open entry.
    fn packet(&mut self, marker: bool, payload: &[u8], entries: &mut Entries) -> Result<()>;

    /// Packets are missing before the next one. The caller has already discarded the open entry.
    fn lost(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiverConfig {
    pub payload_type: u8,
    /// How long a packet waits for the ones before it. With two paths, it must be longer than the difference
    /// between their delays.
    pub reorder_limit: Duration,
    pub time_source: TimeSource,
}

/// The current time of two clocks.
#[derive(Clone, Copy, Debug)]
pub struct Now {
    pub monotonic: Instant,
    /// In nanoseconds.
    pub tai: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathStats {
    pub received: u64,
    /// Packets that were not received on this path. The other path can have them.
    pub missing: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReceiverStats {
    pub paths: [PathStats; MAX_PATHS],
    /// Packets that were not received in time on any path.
    pub lost: u64,
    /// Packets that are not RTP, or have another payload type, or belong to another stream.
    pub ignored: u64,
    /// Packets with content that the depacketizer does not accept.
    pub damaged: u64,
}

struct Held<B> {
    header: Header,
    payload: Range<usize>,
    arrival: i64,
    buffer: B,
}

/// The stream that is received at the moment.
struct Stream {
    ssrc: u32,
    last_arrival: Instant,
    /// The first of the late packets since the last one that was not late.
    late_start: Option<Instant>,
    /// The sequence number of the newest packet. It is not reset at the end of the 16 bits.
    newest: u64,
    newest_timestamp: u32,
    /// The number after the last packet of each path, in the same count as `newest`.
    next: [Option<u64>; MAX_PATHS],
    /// The timestamp of the current frame.
    timestamp: Option<u32>,
}

/// Converts the packets of a stream from one or two paths to entries.
pub struct Receiver<B> {
    payload_type: u8,
    presentation: PresentationClock,
    reorder: Reorder<Held<B>>,
    stream: Option<Stream>,
    entries: EntryState,
    depacketizer: Box<dyn Depacketizer>,
    stats: ReceiverStats,
    last_error: Option<String>,
}

impl<B: AsRef<[u8]>> Receiver<B> {
    /// `capacity` is the number of packets that can wait for a missing one.
    pub fn new(
        config: ReceiverConfig,
        clock: Clock,
        frame_rate: FrameRate,
        capacity: usize,
        depacketizer: Box<dyn Depacketizer>,
    ) -> Self {
        Self {
            payload_type: config.payload_type,
            presentation: PresentationClock::new(config.time_source, clock, frame_rate),
            reorder: Reorder::new(capacity, config.reorder_limit),
            stream: None,
            entries: EntryState::default(),
            depacketizer,
            stats: ReceiverStats::default(),
            last_error: None,
        }
    }

    pub fn configure(&mut self, config: ReceiverConfig) {
        self.payload_type = config.payload_type;
        self.reorder.set_limit(config.reorder_limit);
        self.presentation.set_source(config.time_source);
    }

    pub fn stats(&self) -> &ReceiverStats {
        &self.stats
    }

    /// The last error of the depacketizer since the last call.
    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }

    /// When `poll` must be called if no packet is received before.
    pub fn deadline(&self) -> Option<Instant> {
        self.reorder.deadline()
    }

    /// Handles a packet from the path with this index. Buffers that are not needed anymore are added to `free`.
    pub fn receive(&mut self, path: usize, buffer: B, now: Now, writer: &mut Writer, free: &mut Vec<B>) {
        let Some((header, payload)) =
            Header::parse(buffer.as_ref()).filter(|(header, _)| header.payload_type == self.payload_type)
        else {
            self.stats.ignored += 1;
            free.push(buffer);
            return;
        };
        if self.stream.as_ref().is_none_or(|stream| stream.ssrc != header.ssrc && stream.is_silent(now)) {
            self.restart(&header, now, writer, free);
        }
        let mut held = Held { header, payload, arrival: now.tai, buffer };
        while self.is_current(&header) {
            match self.reorder.insert(header.sequence, now.monotonic, held) {
                Ok(()) => {
                    self.current().add(&header);
                    return self.accept(path, header.sequence, now, writer, free);
                }
                Err((Rejected::Full, rejected)) => {
                    held = rejected;
                    let missing = self.reorder.skip_gap().expect("a full window has packets");
                    self.lose(missing, writer);
                    self.poll(now.monotonic, writer, free);
                    continue;
                }
                Err((Rejected::Late, rejected)) => {
                    match self.current().check_late(&header, now) {
                        Late::Duplicate => {
                            free.push(rejected.buffer);
                            return self.accept(path, header.sequence, now, writer, free);
                        }
                        Late::Other => {}
                        Late::NewStream => {
                            self.restart(&header, now, writer, free);
                            held = rejected;
                            continue;
                        }
                    }
                    held = rejected;
                }
                Err((Rejected::Outside, rejected)) => held = rejected,
            }
            if !self.current().is_silent(now) {
                break;
            }
            // The window then starts at this packet.
            self.restart(&header, now, writer, free);
        }
        self.stats.ignored += 1;
        free.push(held.buffer);
    }

    /// Reports packets as lost if the time limit has ended.
    pub fn poll(&mut self, now: Instant, writer: &mut Writer, free: &mut Vec<B>) {
        while let Some(next) = self.reorder.next(now) {
            match next {
                Next::Packet(held) => {
                    if let Err(error) = self.deliver(&held, writer) {
                        self.stats.damaged += 1;
                        self.last_error = Some(error.to_string());
                        self.discard(writer);
                    }
                    free.push(held.buffer);
                }
                Next::Lost(count) => self.lose(count, writer),
            }
        }
    }

    fn lose(&mut self, count: u16, writer: &mut Writer) {
        self.stats.lost += u64::from(count);
        self.discard(writer);
        self.depacketizer.lost();
    }

    fn current(&mut self) -> &mut Stream {
        self.stream.as_mut().expect("there is a stream")
    }

    fn is_current(&self, header: &Header) -> bool {
        self.stream.as_ref().is_some_and(|stream| stream.ssrc == header.ssrc)
    }

    fn restart(&mut self, header: &Header, now: Now, writer: &mut Writer, free: &mut Vec<B>) {
        self.reorder.restart(header.sequence, |held| free.push(held.buffer));
        if self.stream.is_some() {
            self.discard(writer);
            self.depacketizer.lost();
        }
        self.presentation.forget_offset();
        self.stream = Some(Stream {
            ssrc: header.ssrc,
            last_arrival: now.monotonic,
            late_start: None,
            // The numbers can also be lower than the first one.
            newest: (1 << 16) + u64::from(header.sequence),
            newest_timestamp: header.timestamp,
            next: [None; MAX_PATHS],
            timestamp: None,
        });
    }

    fn accept(&mut self, path: usize, sequence: u16, now: Now, writer: &mut Writer, free: &mut Vec<B>) {
        let stream = self.stream.as_mut().expect("a packet was accepted");
        stream.last_arrival = now.monotonic;
        let number = stream.number(sequence);
        let stats = &mut self.stats.paths[path];
        stats.received += 1;
        let next = stream.next[path].get_or_insert(number);
        if number >= *next {
            stats.missing += number - *next;
            *next = number + 1;
        } else {
            // It was counted as missing before.
            stats.missing = stats.missing.saturating_sub(1);
        }
        self.poll(now.monotonic, writer, free);
    }

    fn deliver(&mut self, held: &Held<B>, writer: &mut Writer) -> Result<()> {
        let timestamp = held.header.timestamp;
        let stream = self.stream.as_mut().expect("a packet was accepted");
        if stream.timestamp.replace(timestamp) != Some(timestamp) {
            if writer.size() > 0 {
                self.discard(writer);
            }
            self.entries.time = self.presentation.time(timestamp, held.arrival);
        }
        let payload = &held.buffer.as_ref()[held.payload.clone()];
        let mut entries = Entries { writer, state: &mut self.entries };
        self.depacketizer.packet(held.header.marker, payload, &mut entries)
    }

    fn discard(&mut self, writer: &mut Writer) {
        Entries { writer, state: &mut self.entries }.discard();
    }
}

enum Late {
    /// It was received on the other path or reported as lost.
    Duplicate,
    /// It is from another stream, and the current one may continue.
    Other,
    NewStream,
}

impl Stream {
    fn is_silent(&self, now: Now) -> bool {
        now.monotonic.saturating_duration_since(self.last_arrival) >= SILENCE
    }

    /// The complete sequence number that is nearest to the newest one.
    fn number(&self, sequence: u16) -> u64 {
        self.newest.wrapping_add_signed(i64::from(sequence.wrapping_sub(self.newest as u16) as i16))
    }

    fn add(&mut self, header: &Header) {
        self.late_start = None;
        self.newest = self.newest.max(self.number(header.sequence));
        if self.is_newer(header) {
            self.newest_timestamp = header.timestamp;
        }
    }

    fn is_newer(&self, header: &Header) -> bool {
        header.timestamp.wrapping_sub(self.newest_timestamp) as i32 > 0
    }

    /// A sender that was started again can use the same source and lower sequence numbers.
    fn check_late(&mut self, header: &Header, now: Now) -> Late {
        if self.is_newer(header) {
            return Late::Other;
        }
        if self.is_silent(now) {
            self.late_start = None;
        }
        let start = *self.late_start.get_or_insert(now.monotonic);
        if now.monotonic.saturating_duration_since(start) >= MAX_LATE_TIME { Late::NewStream } else { Late::Duplicate }
    }
}
