//! One thread that sends and receives the packets of all streams.

mod pacing;
mod receive;
mod send;

use std::{
    collections::HashMap,
    io,
    mem::zeroed,
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use ix_rtp::{MAX_PATHS, Now};
use mio::Waker;

pub use self::{receive::ReceiveStream, send::SendStream};
use crate::{
    io::{Buffer, PacketIo, PathId, SocketIo, StreamId},
    settings::{Endpoint, ReceiverSettings, SenderSettings},
};

/// The time between two checks of the senders. Packets that must be sent in this time are sent together.
const TICK: Duration = Duration::from_micros(250);
/// The number of batches that are received before the senders are checked again.
const MAX_BATCHES: usize = 16;
const REPORT_INTERVAL: Duration = Duration::from_secs(10);
/// More buffers are only allocated while packets wait for missing ones.
const MAX_FREE_BUFFERS: usize = 4096;

pub enum Stream {
    Send(SendStream),
    Receive(ReceiveStream),
}

struct ActiveStream {
    stream: Box<Stream>,
    paths: Vec<Endpoint>,
}

struct Engine<I> {
    io: I,
    streams: HashMap<StreamId, ActiveStream>,
    next_id: StreamId,
    free: Vec<Buffer>,
    received: Vec<(PathId, Buffer)>,
    next_tick: Instant,
    next_report: Instant,
}

type Job = Box<dyn FnOnce(&mut Engine<SocketIo>) + Send>;

/// Dropping it ends the thread. All streams must be closed before.
pub struct EngineThread {
    jobs: Option<mpsc::Sender<Job>>,
    waker: Arc<Waker>,
    thread: Option<JoinHandle<()>>,
}

/// A stream of the engine. Dropping it closes the stream.
pub struct OpenStream {
    id: StreamId,
    engine: Arc<EngineThread>,
}

impl EngineThread {
    pub fn start() -> io::Result<Arc<Self>> {
        let (io, waker) = SocketIo::new()?;
        let (jobs, receiver) = mpsc::channel();
        let thread = std::thread::Builder::new().name("rtp-io".into()).spawn(move || Engine::new(io).run(&receiver))?;
        Ok(Arc::new(Self { jobs: Some(jobs), waker, thread: Some(thread) }))
    }

    /// Runs a function on the thread and waits for its result.
    fn call<T: Send + 'static>(&self, function: impl FnOnce(&mut Engine<SocketIo>) -> T + Send + 'static) -> T {
        let (sender, result) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |engine| {
            let _ = sender.send(function(engine));
        });
        let is_running = self.jobs.as_ref().is_some_and(|jobs| jobs.send(job).is_ok()) && self.waker.wake().is_ok();
        assert!(is_running, "the IO thread has ended");
        result.recv().expect("the IO thread has ended")
    }

    pub fn open(self: &Arc<Self>, stream: Stream, paths: &[Endpoint]) -> io::Result<OpenStream> {
        let (stream, paths) = (Box::new(stream), paths.to_vec());
        // The stream is returned after an error, because closing its flow can take some time.
        let result = self.call(move |engine| engine.add(stream, paths));
        match result {
            Ok(id) => Ok(OpenStream { id, engine: self.clone() }),
            Err((error, _stream)) => Err(error),
        }
    }
}

impl Drop for EngineThread {
    fn drop(&mut self) {
        self.jobs = None;
        let _ = self.waker.wake();
        if let Some(Err(panic)) = self.thread.take().map(JoinHandle::join)
            && !std::thread::panicking()
        {
            std::panic::resume_unwind(panic);
        }
    }
}

impl OpenStream {
    pub fn update_sender(&self, settings: SenderSettings) -> io::Result<()> {
        let id = self.id;
        self.engine.call(move |engine| {
            if let Some(Stream::Send(stream)) = engine.stream(id) {
                stream.configure(&settings);
            }
            engine.replace_paths(id, settings.paths)
        })
    }

    pub fn update_receiver(&self, settings: ReceiverSettings) -> io::Result<()> {
        let id = self.id;
        self.engine.call(move |engine| {
            if let Some(Stream::Receive(stream)) = engine.stream(id) {
                stream.configure(&settings);
            }
            engine.replace_paths(id, settings.paths)
        })
    }
}

impl Drop for OpenStream {
    fn drop(&mut self) {
        let id = self.id;
        // The stream is dropped on this thread.
        drop(self.engine.call(move |engine| engine.remove(id)));
    }
}

pub fn now() -> Now {
    let mut time: libc::timespec = unsafe { zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_TAI, &mut time) };
    Now { monotonic: Instant::now(), tai: time.tv_sec * 1_000_000_000 + time.tv_nsec }
}

impl<I: PacketIo> Engine<I> {
    fn new(io: I) -> Self {
        let now = Instant::now();
        Self {
            io,
            streams: HashMap::new(),
            next_id: 0,
            free: Vec::new(),
            received: Vec::new(),
            next_tick: now,
            next_report: now + REPORT_INTERVAL,
        }
    }

    fn add(&mut self, stream: Box<Stream>, paths: Vec<Endpoint>) -> Result<StreamId, (io::Error, Box<Stream>)> {
        let id = self.next_id;
        self.next_id += 1;
        for (index, endpoint) in paths.iter().enumerate() {
            if let Err(error) = self.open_path(PathId::new(id, index), endpoint) {
                self.close_paths(id);
                return Err((error, stream));
            }
        }
        self.streams.insert(id, ActiveStream { stream, paths });
        Ok(id)
    }

    fn remove(&mut self, id: StreamId) -> Option<ActiveStream> {
        self.close_paths(id);
        self.streams.remove(&id)
    }

    fn close_paths(&mut self, id: StreamId) {
        (0..MAX_PATHS).for_each(|index| self.io.close(PathId::new(id, index)));
    }

    fn stream(&mut self, id: StreamId) -> Option<&mut Stream> {
        self.streams.get_mut(&id).map(|active| &mut *active.stream)
    }

    fn open_path(&mut self, id: PathId, endpoint: &Endpoint) -> io::Result<()> {
        self.io.open(id, endpoint).map_err(|error| {
            let Endpoint { address, interface, .. } = endpoint;
            let interface = if interface.is_empty() { String::new() } else { format!(" on {interface}") };
            io::Error::new(error.kind(), format!("{address}{interface}: {error}"))
        })
    }

    /// Paths that do not change stay open.
    fn replace_paths(&mut self, id: StreamId, new: Vec<Endpoint>) -> io::Result<()> {
        let active = self.streams.get_mut(&id).expect("an open stream is active");
        let old = std::mem::replace(&mut active.paths, new.clone());
        let changed: Vec<_> =
            (0..old.len().max(new.len())).filter(|index| old.get(*index) != new.get(*index)).collect();
        changed.iter().for_each(|index| self.io.close(PathId::new(id, *index)));
        for index in changed {
            if let Some(endpoint) = new.get(index) {
                self.open_path(PathId::new(id, index), endpoint)?;
            }
        }
        Ok(())
    }

    fn receive(&mut self) -> bool {
        for _ in 0..MAX_BATCHES {
            let has_more = self.io.receive(&mut self.free, &mut self.received);
            let now = now();
            for (path, buffer) in self.received.drain(..) {
                match self.streams.get_mut(&path.stream()).map(|active| &mut *active.stream) {
                    Some(Stream::Receive(stream)) => {
                        stream.receive(path.index(), buffer, now, &mut self.free);
                    }
                    _ => self.free.push(buffer),
                }
            }
            if !has_more {
                return false;
            }
        }
        true
    }

    /// Does the work of all streams that depends on the time, and returns when it must be called again.
    fn work(&mut self) -> Option<Instant> {
        let now = now();
        let is_tick = now.monotonic >= self.next_tick;
        if is_tick {
            self.next_tick = now.monotonic + TICK;
        }
        let is_report = now.monotonic >= self.next_report;
        if is_report {
            self.next_report = now.monotonic + REPORT_INTERVAL;
            self.free.truncate(MAX_FREE_BUFFERS);
        }
        let mut next = (!self.streams.is_empty()).then_some(self.next_report);
        for (id, active) in &mut self.streams {
            let deadline = match &mut *active.stream {
                Stream::Send(stream) => {
                    if is_tick {
                        stream.send(now, |path, packets| self.io.send(PathId::new(*id, path), packets));
                    }
                    if is_report {
                        stream.report();
                    }
                    Some(self.next_tick)
                }
                Stream::Receive(stream) => {
                    let deadline = stream.poll(now.monotonic, &mut self.free);
                    if is_report {
                        stream.report();
                    }
                    deadline
                }
            };
            next = next.min(deadline).or(next);
        }
        next
    }
}

impl Engine<SocketIo> {
    /// Returns when there can be no more jobs.
    fn run(mut self, jobs: &mpsc::Receiver<Job>) {
        loop {
            loop {
                match jobs.try_recv() {
                    Ok(job) => job(&mut self),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
            let has_more = self.receive();
            let next = self.work();
            let timeout = match next {
                _ if has_more => Some(Duration::ZERO),
                next => next.map(|next| next.saturating_duration_since(Instant::now())),
            };
            self.io.wait(timeout).expect("epoll does not fail");
        }
    }
}
