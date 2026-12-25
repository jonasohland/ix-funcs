//! Inverts the samples of a v210 flow.
//!
//!     video-invert <domain> <input-flow-id> <output-flow-id> [--bypass]

use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{RecvTimeoutError, sync_channel},
    },
    time::Duration,
};

use ix_core::{
    Context, Event, Loop, Schedule, Setup,
    gpu::Native,
    mxl::Instance,
    video::{self, Accepts, Location, VideoFormat},
};
use ix_processor::ffi;
use ix_proto::ToNative;
use proto::native::{ix_video_invert_config as Config, ix_video_invert_params as Params};

// The message `Config` is not used until it comes from the control plane.
#[allow(dead_code)]
mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.video_invert.v1.rs"));
}

unsafe extern "C" {
    fn ix_video_invert() -> *const ffi::ix_processor_type;
}

const GPU: i32 = 0;
const RETRY: Duration = Duration::from_millis(50);

fn setup(config: &Config, setup: &mut Setup<Params>) -> ix_core::Result<()> {
    let input = setup.video_input("input", Location::Gpu, Accepts::Only(config.format))?;
    let output = setup.video_output("output", Location::Gpu, &config.format)?;
    let process = unsafe { Native::new(&*ix_video_invert(), config, setup.gpu()?) }?;
    setup.follow(input, Loop { inputs: vec![input], outputs: vec![output], prepare: |_, _: &Params| (), process })
}

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let (domain, input_id, output_id, enabled) = match arguments.as_slice() {
        [domain, input, output] => (domain, input, output, true),
        [domain, input, output, option] if option == "--bypass" => (domain, input, output, false),
        _ => return Err("usage: video-invert <domain> <input-flow-id> <output-flow-id> [--bypass]".into()),
    };

    let _logging = ix_logging::init();
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register(signal, stop.clone())?;
    }

    let mxl = Instance::open(domain)?;
    // The control plane will send the config and the parameters.
    let Some(format) = input_format(&mxl, input_id, &stop)? else {
        return Ok(());
    };
    let params = proto::Params { enabled: Some(enabled) }.to_native()?;
    let mut instance = Setup::new(Context {
        mxl,
        name: format!("video-invert-{output_id}"),
        gpu: Some(GPU),
        outputs: vec![("output".into(), output_id.clone())],
    });
    setup(&Config { format }, &mut instance)?;
    let (sender, events) = sync_channel(16);
    let running = instance.start(Schedule::constant(params), move |event| {
        let _ = sender.try_send(event);
    })?;
    tracing::info!("running with {} threads", std::fs::read_dir("/proc/self/task")?.count());

    let mut connected = false;
    while !stop.load(Ordering::Relaxed) {
        if !connected {
            match running.connect("input", input_id) {
                Ok(()) => connected = true,
                Err(error @ ix_core::Error::Format(_)) => return Err(error.into()),
                Err(error) => tracing::debug!("cannot open the input: {error}"),
            }
        }
        match events.recv_timeout(RETRY) {
            Ok(Event::Connected { .. }) => {
                tracing::info!("the input is open");
                running.collect();
            }
            Ok(Event::Closed { .. }) => {
                tracing::info!("the input is closed");
                connected = false;
            }
            Ok(Event::Failed { .. }) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }

    for stats in running.stop()? {
        tracing::info!(
            "{} grains, {} lost, {} overwritten, {} dropped",
            stats.grains,
            stats.lost,
            stats.overwritten,
            stats.dropped
        );
        if let Some([processing, latency]) = stats.timings() {
            tracing::info!("processing: median {:.0} us, max {:.0} us", processing.0, processing.1);
            tracing::info!("input commit to output commit: median {:.0} us, max {:.0} us", latency.0, latency.1);
        }
    }
    tracing::info!("ended with {} threads", std::fs::read_dir("/proc/self/task")?.count());
    Ok(())
}

/// Tries again until the flow exists. Returns `None` if `stop` is set before.
fn input_format(mxl: &Instance, flow_id: &str, stop: &AtomicBool) -> ix_core::Result<Option<VideoFormat>> {
    while !stop.load(Ordering::Relaxed) {
        if let Ok(definition) = mxl.flow_definition(flow_id) {
            return video::from_definition(&definition).map(Some);
        }
        std::thread::sleep(RETRY);
    }
    Ok(None)
}
