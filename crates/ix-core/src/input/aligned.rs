//! An input of a `timeline` or `adaptive` loop.

use std::sync::{
    Arc,
    atomic::{Ordering, fence},
};

use super::{Connection, Flow, Input, Select};
use crate::{
    AssetBuffer, Availability, Result, Tick,
    adaptive::Newest,
    black::Black,
    gpu::Uploads,
    processor::{InputState, InputStatus, Media},
    running::Event,
    source::{FlowSource, Source},
    video::{Frame, Location},
    wait::Notification,
};

pub(crate) enum Arrival {
    Ready,
    Pending(Notification),
    /// There is no flow, or the grain can no longer be read.
    Missing,
    /// The input has released its flow.
    Closed {
        flow_id: String,
    },
}

enum Place {
    /// The frame is in the ring buffer of the current flow, so the writer can overwrite it.
    Flow { index: u64 },
    /// The index is empty if the frame is from an earlier connection.
    Input { index: Option<u64> },
}

/// The last good frame.
struct Kept {
    frame: Frame,
    place: Place,
    /// TAI time of the grain.
    time: u64,
}

impl Kept {
    fn index(&self) -> Option<u64> {
        match self.place {
            Place::Flow { index } => Some(index),
            Place::Input { index } => index,
        }
    }
}

/// Not a real index. A check of it returns whether the flow is closed.
const NEVER: u64 = u64::MAX;

/// Selects the grain at the time of a tick. If it is missing, the input repeats the newest one before it,
/// and has a black frame if this one is too old. With `Select::Latest`, it selects the newest good grain of
/// any age.
pub(crate) struct AlignedInput {
    input: Input,
    black: Arc<Black>,
    /// Memory for a repeated frame. Is empty for an input on the GPU, because it always copies the frames.
    copy: Option<AssetBuffer>,
    kept: Option<Kept>,
    /// The grain that the current tick reads from the flow.
    reading: Option<u64>,
    /// The current tick is the first one with its grain.
    is_new: bool,
    /// The head of the current flow in the last call of `read`. Is only set with `Select::Latest`.
    last_head: Option<u64>,
    /// The maximum time in nanoseconds between a tick and a repeated grain.
    max_age: u64,
}

fn flow_source(connection: &mut Connection) -> &mut FlowSource {
    match &mut connection.flow {
        Flow::Video { source, .. } => source,
        Flow::Audio(_) => unreachable!("a timeline loop only has inputs with video"),
    }
}

impl AlignedInput {
    pub fn new(input: Input, black: Arc<Black>, max_age: u64) -> Self {
        let on_host = input.slot().location == Location::Host;
        let copy = on_host.then(|| AssetBuffer::zeroed(black.frame.layout.size()));
        Self { input, black, copy, kept: None, reading: None, is_new: false, last_head: None, max_age }
    }

    pub fn name(&self) -> &str {
        &self.input.name
    }

    fn source(&mut self) -> Option<&mut FlowSource> {
        self.input.connection().map(flow_source)
    }

    /// Takes a new connection. Must not be called during a tick.
    pub fn update(&mut self) -> Result<Option<Event>> {
        let Some(new) = self.input.take_new() else { return Ok(None) };
        if new.is_some() {
            self.detach()?;
        } else {
            self.kept = None;
        }
        self.input.replace(new);
        Ok(Some(self.input.connection_event()))
    }

    /// Makes the last frame independent of the flow.
    fn detach(&mut self) -> Result<()> {
        self.copy_kept()?;
        self.last_head = None;
        if let Some(kept) = &mut self.kept {
            kept.place = Place::Input { index: None };
        }
        Ok(())
    }

    /// Copies the last frame if it is in the ring buffer of the flow.
    fn copy_kept(&mut self) -> Result<()> {
        let (Some(kept), Some(copy)) = (&mut self.kept, &mut self.copy) else { return Ok(()) };
        let Place::Flow { index } = kept.place else { return Ok(()) };
        let target = copy.bytes_mut().as_mut_ptr();
        unsafe { target.copy_from_nonoverlapping(kept.frame.planes[0], kept.frame.layout.size()) };
        kept.frame.planes[0] = target;
        kept.place = Place::Input { index: Some(index) };
        self.reading = None;
        fence(Ordering::Acquire);
        if !self.is_unchanged(index)? {
            self.kept = None;
        }
        Ok(())
    }

    fn is_unchanged(&mut self, index: u64) -> Result<bool> {
        let Some(source) = self.source() else { return Ok(false) };
        Ok(match source.check(index)? {
            Availability::Ready => true,
            // A closed flow has no writer, so the head does not change anymore. The writer could have begun
            // the grain after the head.
            Availability::Closed => source.newest()?.is_some_and(|head| head + 1 < index + source.capacity()),
            Availability::Pending | Availability::Lost => false,
        })
    }

    /// Is empty if there is no grain, and with `Select::Latest`, because the loop never waits for this input.
    pub fn newest(&mut self) -> Result<Option<Newest>> {
        if self.input.select == Select::Latest {
            return Ok(None);
        }
        let Some(source) = self.source() else { return Ok(None) };
        let Some(head) = source.newest()? else { return Ok(None) };
        let index = match source.check(head)? {
            // MXL changes the head at the first commit of a grain, and before the header of the grain.
            Availability::Pending => head - 1,
            Availability::Closed => return Ok(None),
            Availability::Ready | Availability::Lost => head,
        };
        let time = source.tick(index).time;
        // The writer opens the grain that replaces this one up to one period before its commit.
        let history = source.tick((index + source.capacity()).saturating_sub(1)).time.saturating_sub(time);
        Ok(Some(Newest { index, time, next_time: source.tick(index + 1).time, history }))
    }

    /// Returns whether the grain for the index of a loop with this rate can be read. Is never pending with
    /// `Select::Latest`.
    pub fn check(&mut self, index: u64, rate: &mxl_sys::Rational, skipped: bool) -> Result<Arrival> {
        if self.input.select == Select::Latest {
            return self.check_latest(skipped);
        }
        let Some(source) = self.source() else { return Ok(Arrival::Missing) };
        let notification = source.notification();
        let index = source.position(index, rate).index;
        Ok(match source.check(index)? {
            Availability::Ready => Arrival::Ready,
            Availability::Pending => Arrival::Pending(notification),
            Availability::Lost => Arrival::Missing,
            Availability::Closed => self.close()?,
        })
    }

    fn check_latest(&mut self, skipped: bool) -> Result<Arrival> {
        let last_head = self.last_head;
        let Some(source) = self.source() else { return Ok(Arrival::Missing) };
        if source.check(NEVER)? != Availability::Closed {
            return Ok(Arrival::Ready);
        }
        // The writer can have written its last grains after the previous tick, so they are read first.
        if !skipped && source.newest()? != last_head {
            return Ok(Arrival::Ready);
        }
        self.close()
    }

    fn close(&mut self) -> Result<Arrival> {
        self.detach()?;
        let flow_id = self.input.connection().expect("the input is connected").flow_id.clone();
        self.input.close();
        Ok(Arrival::Closed { flow_id })
    }

    /// TAI time of the last commit in the flow. Is empty if `Select::Latest` has selected the same grain as in
    /// an earlier tick, because the latency would increase while the source is stopped.
    pub fn last_write_time(&mut self) -> Result<Option<u64>> {
        if self.input.select == Select::Latest && !self.is_new {
            return Ok(None);
        }
        self.source().map_or(Ok(None), |source| source.last_write_time())
    }

    pub fn skip(&mut self) -> (Frame, InputStatus) {
        (self.black.frame, InputStatus::without_grain(InputState::Skipped))
    }

    /// Returns the frame for a tick. It does not wait for a grain that is not there yet.
    pub fn read(
        &mut self,
        tick: Tick,
        rate: &mxl_sys::Rational,
        mut uploads: Option<&mut Uploads>,
    ) -> Result<(Frame, InputStatus)> {
        if self.input.select == Select::Latest {
            return self.read_latest(tick, uploads);
        }
        let position = self.source().map(|source| source.position(tick.index, rate));
        if let Some(position) = position {
            if self.show(position.index, uploads.as_deref_mut())? {
                return Ok(self.kept_frame(tick, InputState::Live, position.phase));
            }
            self.show_older(position.index, tick, uploads)?;
        }
        // The writer can overwrite the grain before the next tick repeats it.
        self.copy_kept()?;
        if self.kept.as_ref().is_some_and(|kept| tick.time <= kept.time.saturating_add(self.max_age)) {
            return Ok(self.kept_frame(tick, InputState::Repeated, 0.0));
        }
        Ok(self.black_frame())
    }

    fn read_latest(&mut self, tick: Tick, uploads: Option<&mut Uploads>) -> Result<(Frame, InputStatus)> {
        let is_live = self.show_latest(uploads)?;
        if !is_live || self.is_overwritten_soon(tick) {
            self.copy_kept()?;
        }
        if self.kept.is_none() {
            return Ok(self.black_frame());
        }
        let state = if is_live { InputState::Live } else { InputState::Repeated };
        Ok(self.kept_frame(tick, state, 0.0))
    }

    /// Whether the last frame is so old that the writer can overwrite it before the next tick. A source that
    /// has stopped can continue with a much higher index.
    fn is_overwritten_soon(&mut self, tick: Tick) -> bool {
        let Some(index) = self.kept.as_ref().and_then(Kept::index) else { return false };
        self.source().is_some_and(|source| source.tick(index + source.capacity() / 2).time <= tick.time)
    }

    /// The frame if there is no good grain.
    fn black_frame(&mut self) -> (Frame, InputStatus) {
        let state = if self.source().is_some() { InputState::Replaced } else { InputState::Unconnected };
        (self.black.frame, InputStatus::without_grain(state))
    }

    fn kept_frame(&self, tick: Tick, state: InputState, phase: f32) -> (Frame, InputStatus) {
        let kept = self.kept.as_ref().expect("there is a frame");
        (kept.frame, InputStatus { state, age: tick.time.cast_signed() - kept.time.cast_signed(), phase })
    }

    /// Makes a grain of the flow the last good frame. Returns false if it cannot be read.
    fn show(&mut self, index: u64, uploads: Option<&mut Uploads>) -> Result<bool> {
        self.is_new = self.kept.as_ref().is_none_or(|kept| kept.index() != Some(index));
        if let Some(Kept { place: Place::Input { index: Some(kept) }, .. }) = self.kept
            && kept == index
        {
            return Ok(true);
        }
        let mut media = Media::Video(self.black.frame);
        if !self.input.read(index, uploads, &mut media)? {
            return Ok(false);
        }
        let time = self.source().expect("the input is connected").tick(index).time;
        let place = if self.copy.is_some() { Place::Flow { index } } else { Place::Input { index: Some(index) } };
        self.kept = Some(Kept { frame: *media.video(), place, time });
        self.reading = Some(index);
        Ok(true)
    }

    /// Makes the newest good grain of the flow the last good frame. Returns false if there is none, or if a
    /// newer one is invalid or lost.
    fn show_latest(&mut self, mut uploads: Option<&mut Uploads>) -> Result<bool> {
        let Some(source) = self.source() else { return Ok(false) };
        let capacity = source.capacity();
        let newest = source.newest()?;
        self.last_head = newest;
        let Some(newest) = newest else { return Ok(false) };
        let mut is_live = true;
        for index in ((newest + 1).saturating_sub(capacity)..=newest).rev() {
            if self.show(index, uploads.as_deref_mut())? {
                return Ok(is_live);
            }
            // A writer that commits slices has an incomplete newest grain most of the time.
            let source = self.source().expect("the input is connected");
            is_live &= source.check(index)? != Availability::Lost;
        }
        Ok(false)
    }

    /// Looks for the newest grain before the index that is not too old for a tick.
    fn show_older(&mut self, index: u64, tick: Tick, mut uploads: Option<&mut Uploads>) -> Result<()> {
        let source = self.source().expect("the input is connected");
        let Some(newest) = source.newest()? else { return Ok(()) };
        let oldest = (newest + 1).saturating_sub(source.capacity());
        for index in (oldest..=newest.min(index.saturating_sub(1))).rev() {
            let time = self.source().expect("the input is connected").tick(index).time;
            if time.saturating_add(self.max_age) < tick.time {
                break;
            }
            if self.show(index, uploads.as_deref_mut())? {
                break;
            }
        }
        Ok(())
    }

    /// Returns whether the grain that this tick has read was not overwritten.
    pub fn is_intact(&mut self) -> Result<bool> {
        let Some(index) = self.reading.take() else { return Ok(true) };
        let intact = self.is_unchanged(index)?;
        if !intact {
            self.kept = None;
        }
        Ok(intact)
    }
}
