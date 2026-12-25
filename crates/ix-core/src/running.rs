//! The threads of an instance.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};

use crate::{
    Error, Result,
    follow::Stats,
    input::Connector,
    mxl::Instance,
    schedule::{Schedule, ScheduleLink},
    setup::LoopParts,
    wait::ThreadCounter,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The loop uses the last connection of this input. `Running::collect` releases the one before.
    Connected { input: String, flow_id: String },
    /// The flow has been removed or replaced. `Running::connect` opens it again.
    Closed { input: String, flow_id: String },
    /// The input has no flow after `Running::disconnect`. `Running::collect` releases the last one.
    Disconnected { input: String },
    /// A loop has ended because of an error, and `Running::stop` returns it.
    Failed { message: String },
}

pub(crate) type Events = Arc<dyn Fn(Event) + Send + Sync>;

struct RunningLoop<Params> {
    thread: Option<JoinHandle<Result<Stats>>>,
    counter: ThreadCounter,
    schedule: Arc<ScheduleLink<Params>>,
    /// The last schedule that was sent to the loop.
    current: Schedule<Params>,
}

/// An instance whose loops run. Dropping it stops the loops.
pub struct Running<Params> {
    mxl: Arc<Instance>,
    /// With the index of the loop.
    connectors: Vec<(Connector, usize)>,
    loops: Vec<RunningLoop<Params>>,
    stop: Arc<AtomicBool>,
}

impl<Params: Clone + Send + 'static> Running<Params> {
    pub(crate) fn start(
        mxl: Arc<Instance>,
        connectors: Vec<(Connector, usize)>,
        parts: Vec<LoopParts<Params>>,
        schedule: Schedule<Params>,
        events: Events,
    ) -> Result<Self> {
        let mut running = Self { mxl, connectors, loops: Vec::new(), stop: Arc::default() };
        for (position, part) in parts.into_iter().enumerate() {
            part.schedule.incoming.send(Box::new(schedule.clone()));
            let mut runner = part.runner;
            let (counter, stop, events) = (part.counter.clone(), running.stop.clone(), events.clone());
            let thread = std::thread::Builder::new()
                .name(format!("loop-{position}"))
                .spawn(move || {
                    let result = runner.run_until(&counter, &stop, &events);
                    if let Err(error) = &result {
                        events(Event::Failed { message: error.to_string() });
                    }
                    result
                })
                .map_err(|error| Error::Io("cannot start a thread".into(), error))?;
            running.loops.push(RunningLoop {
                thread: Some(thread),
                counter: part.counter,
                schedule: part.schedule,
                current: schedule.clone(),
            });
        }
        Ok(running)
    }

    pub fn inputs(&self) -> impl Iterator<Item = &str> {
        self.connectors.iter().map(|(connector, _)| connector.name.as_str())
    }

    fn connector(&self, input: &str) -> Result<(&Connector, &ThreadCounter)> {
        self.connectors
            .iter()
            .find(|(connector, _)| connector.name == input)
            .map(|(connector, position)| (connector, &self.loops[*position].counter))
            .ok_or_else(|| Error::Setup(format!("there is no input {input}")))
    }

    /// Opens the flow and passes it to the loop. This can take 100 ms, and fails if the flow does
    /// not exist or if the input does not accept its format. The input then keeps its current flow.
    pub fn connect(&self, input: &str, flow_id: &str) -> Result<()> {
        let (connector, counter) = self.connector(input)?;
        connector.connect(&self.mxl, flow_id, counter)
    }

    pub fn disconnect(&self, input: &str) -> Result<()> {
        let (connector, counter) = self.connector(input)?;
        connector.disconnect(counter);
        Ok(())
    }

    /// Releases the flows that the loops do not use anymore.
    pub fn collect(&self) {
        self.connectors.iter().for_each(|(connector, _)| connector.collect());
    }

    /// Replaces the parameters of all loops from the first time in the schedule on. A loop that is
    /// behind this time uses the previous parameters until then.
    pub fn set_schedule(&mut self, schedule: Schedule<Params>) {
        for running in &mut self.loops {
            let progress = running.schedule.progress.load(Ordering::Relaxed);
            running.current = running.current.followed_by(&schedule, progress);
            running.schedule.incoming.send(Box::new(running.current.clone()));
        }
    }

    /// Ends each loop after its current tick. Returns the statistics of the loops in the order
    /// of their declaration.
    pub fn stop(mut self) -> Result<Vec<Stats>> {
        self.end().into_iter().collect()
    }
}

impl<Params> Running<Params> {
    fn end(&mut self) -> Vec<Result<Stats>> {
        self.stop.store(true, Ordering::Relaxed);
        self.loops.iter().for_each(|running| running.counter.wake());
        self.loops
            .iter_mut()
            .filter_map(|running| running.thread.take())
            .map(|thread| thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .collect()
    }
}

impl<Params> Drop for Running<Params> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.end();
        }
    }
}
