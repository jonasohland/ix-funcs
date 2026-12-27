use std::{
    sync::mpsc::{Receiver, channel},
    time::Duration,
};

use ix_core::{
    Context, DEFAULT_DEADLINE_OFFSET, Event, Result, Running, Schedule, Setup, Stats,
    mxl::Instance,
    processor::{Info, Processor},
    video::{self, VideoFormat},
};
use ix_testing::{Domain, definition, follow, map_bytes};

pub const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a01";
pub const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a02";
pub const OTHER: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a03";

pub fn format() -> VideoFormat {
    video::from_definition(&definition(INPUT, 50)).unwrap()
}

/// Inverts the samples and adds the parameter.
pub struct InvertOnCpu;

impl Processor<u8, ()> for InvertOnCpu {
    fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
        map_bytes(&info, |_, byte| (!byte).wrapping_add(*info.params));
        Ok(())
    }
}

pub fn setup(domain: &Domain) -> Setup<u8> {
    Setup::new(Context {
        mxl: Instance::open(domain.path()).unwrap(),
        name: "test".into(),
        gpu: None,
        outputs: vec![("output".into(), OUTPUT.into())],
        deadline_offset: DEFAULT_DEADLINE_OFFSET,
    })
}

pub struct Function {
    pub running: Running<u8>,
    events: Receiver<Event>,
}

impl Function {
    pub fn new(setup: Setup<u8>) -> Self {
        let (sender, events) = channel();
        let running = setup.start(Schedule::constant(0), move |event| sender.send(event).unwrap()).unwrap();
        Self { running, events }
    }

    pub fn start(domain: &Domain) -> Self {
        let mut setup = setup(domain);
        follow(&mut setup, &format(), vec![], vec![], InvertOnCpu).unwrap();
        Self::new(setup)
    }

    pub fn connected(domain: &Domain) -> Self {
        let function = Self::start(domain);
        function.connect();
        function
    }

    pub fn connect(&self) {
        self.running.connect("input", INPUT).unwrap();
        assert_eq!(self.event(), Event::Connected { input: "input".into(), flow_id: INPUT.into() });
    }

    pub fn event(&self) -> Event {
        self.events.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    pub fn stop(self) -> Stats {
        self.running.stop().unwrap().remove(0)
    }
}
