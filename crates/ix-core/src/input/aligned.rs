//! An input of a `timeline` loop.

use std::sync::{
    Arc,
    atomic::{Ordering, fence},
};

use super::{Connection, Flow, Input};
use crate::{
    AssetBuffer, Availability, Result, Tick,
    black::Black,
    gpu::Stream,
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

/// The last good frame.
struct Kept {
    frame: Frame,
    /// Is empty if the frame is from an earlier connection.
    index: Option<u64>,
    /// TAI time of the grain.
    time: u64,
    /// The frame is in the ring buffer of the current flow, so the writer can overwrite it.
    in_flow: bool,
}

/// Selects the grain at the time of a tick. If it is missing, the input repeats the newest one before it,
/// and has a black frame if this one is too old.
pub(crate) struct AlignedInput {
    input: Input,
    black: Arc<Black>,
    /// Memory for a repeated frame. Is empty for an input on the GPU, because it always copies the frames.
    copy: Option<AssetBuffer>,
    kept: Option<Kept>,
    /// The grain that the current tick reads from the flow.
    reading: Option<u64>,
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
        Self { input, black, copy, kept: None, reading: None, max_age }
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
        if let Some(kept) = &mut self.kept {
            kept.index = None;
        }
        Ok(())
    }

    /// Copies the last frame if it is in the ring buffer of the flow.
    fn copy_kept(&mut self) -> Result<()> {
        let (Some(kept), Some(copy)) = (&mut self.kept, &mut self.copy) else { return Ok(()) };
        if !kept.in_flow {
            return Ok(());
        }
        let target = copy.bytes_mut().as_mut_ptr();
        unsafe { target.copy_from_nonoverlapping(kept.frame.planes[0], kept.frame.layout.size()) };
        kept.frame.planes[0] = target;
        kept.in_flow = false;
        self.reading = None;
        fence(Ordering::Acquire);
        let index = kept.index.expect("the frame is from the current flow");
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

    /// Returns whether the grain for the index of a loop with this rate can be read.
    pub fn check(&mut self, index: u64, rate: &mxl_sys::Rational) -> Result<Arrival> {
        let Some(source) = self.source() else { return Ok(Arrival::Missing) };
        let notification = source.notification();
        let index = source.position(index, rate).index;
        Ok(match source.check(index)? {
            Availability::Ready => Arrival::Ready,
            Availability::Pending => Arrival::Pending(notification),
            Availability::Lost => Arrival::Missing,
            Availability::Closed => {
                self.detach()?;
                let flow_id = self.input.connection().expect("the input is connected").flow_id.clone();
                self.input.close();
                Arrival::Closed { flow_id }
            }
        })
    }

    pub fn last_write_time(&mut self) -> Result<Option<u64>> {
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
        mut stream: Option<&mut Stream>,
    ) -> Result<(Frame, InputStatus)> {
        let position = self.source().map(|source| source.position(tick.index, rate));
        if let Some(position) = position {
            if self.show(position.index, stream.as_deref_mut())? {
                return Ok(self.kept_frame(tick, InputState::Live, position.phase));
            }
            self.show_older(position.index, tick, stream)?;
        }
        // The writer can overwrite the grain before the next tick repeats it.
        self.copy_kept()?;
        if self.kept.as_ref().is_some_and(|kept| tick.time <= kept.time.saturating_add(self.max_age)) {
            return Ok(self.kept_frame(tick, InputState::Repeated, 0.0));
        }
        let state = if position.is_some() { InputState::Replaced } else { InputState::Unconnected };
        Ok((self.black.frame, InputStatus::without_grain(state)))
    }

    fn kept_frame(&self, tick: Tick, state: InputState, phase: f32) -> (Frame, InputStatus) {
        let kept = self.kept.as_ref().expect("there is a frame");
        (kept.frame, InputStatus { state, age: tick.time.cast_signed() - kept.time.cast_signed(), phase })
    }

    /// Makes a grain of the flow the last good frame. Returns false if it cannot be read.
    fn show(&mut self, index: u64, stream: Option<&mut Stream>) -> Result<bool> {
        if self.kept.as_ref().is_some_and(|kept| kept.index == Some(index) && !kept.in_flow) {
            return Ok(true);
        }
        let mut media = Media::Video(self.black.frame);
        if !self.input.read(index, stream, &mut media)? {
            return Ok(false);
        }
        let time = self.source().expect("the input is connected").tick(index).time;
        self.kept = Some(Kept { frame: *media.video(), index: Some(index), time, in_flow: self.copy.is_some() });
        self.reading = Some(index);
        Ok(true)
    }

    /// Looks for the newest grain before the index that is not too old for a tick.
    fn show_older(&mut self, index: u64, tick: Tick, mut stream: Option<&mut Stream>) -> Result<()> {
        let source = self.source().expect("the input is connected");
        let Some(newest) = source.newest()? else { return Ok(()) };
        let oldest = (newest + 1).saturating_sub(source.capacity());
        for index in (oldest..=newest.min(index.saturating_sub(1))).rev() {
            let time = self.source().expect("the input is connected").tick(index).time;
            if time.saturating_add(self.max_age) < tick.time {
                break;
            }
            if self.show(index, stream.as_deref_mut())? {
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
