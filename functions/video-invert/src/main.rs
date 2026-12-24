//! Inverts the samples of a v210 flow.
//!
//!     video-invert <domain> <input-flow-id> <output-flow-id> [--bypass]

use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use ix_core::{
    follow::{End, FollowLoop},
    gpu::GpuProcess,
    mxl::Instance,
    sink::FlowSink,
    source::FlowSource,
    wait::ThreadCounter,
};
use ix_processor::{Processor, ffi};
use serde_json::json;

#[allow(non_camel_case_types)]
mod processor {
    include!(concat!(env!("OUT_DIR"), "/processor.rs"));
}

const GPU: i32 = 0;
const RETRY: Duration = Duration::from_millis(50);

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

    let instance = Instance::open(domain)?;
    let Some(source) = open_input(&instance, input_id, &stop) else {
        return Ok(());
    };

    let mut definition = instance.flow_definition(input_id)?;
    let format = video_format(&definition)?;
    definition["id"] = json!(output_id);
    definition["label"] = json!("video-invert");
    definition["description"] = json!("video-invert");
    definition["tags"]["urn:x-nmos:tag:grouphint/v1.0"] = json!([format!("video-invert-{output_id}:Video")]);
    let sink = FlowSink::create(instance.clone(), &definition)?;

    let config = processor::ix_video_invert_config { format };
    let params = processor::ix_video_invert_params { enabled: enabled.into() };
    let native = unsafe {
        Processor::new::<_, processor::ix_video_invert_params, ()>(&*processor::ix_video_invert(), &config, GPU)
    }?;
    let counter = ThreadCounter::default();
    let process = GpuProcess::new(
        GPU,
        &counter,
        native,
        format,
        params,
        (source.directory(), source.grain_count()),
        (sink.directory(), sink.grain_count()),
    )?;

    let mut invert = FollowLoop::new(source, sink, process, {
        let instance = instance.clone();
        move || instance.time()
    });
    tracing::info!("running with {} threads", std::fs::read_dir("/proc/self/task")?.count());
    while invert.run_until(&counter, &stop)? == End::InputClosed {
        tracing::info!("the input is closed");
        let Some(source) = open_input(&instance, input_id, &stop) else {
            break;
        };
        let new = video_format(&instance.flow_definition(input_id)?)?;
        if (new.width, new.height) != (format.width, format.height) {
            return Err("the format of the input has changed".into());
        }
        invert.reconnect(source, |process, source| process.connect((source.directory(), source.grain_count())))?;
        tracing::info!("the input is open again");
    }

    let stats = invert.stats();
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
    tracing::info!("ended with {} threads", std::fs::read_dir("/proc/self/task")?.count());
    Ok(())
}

/// Tries again until the flow exists. Returns `None` if `stop` is set before.
fn open_input(instance: &Arc<Instance>, flow_id: &str, stop: &AtomicBool) -> Option<FlowSource> {
    while !stop.load(Ordering::Relaxed) {
        if let Ok(source) = FlowSource::open(instance.clone(), flow_id) {
            return Some(source);
        }
        std::thread::sleep(RETRY);
    }
    None
}

fn video_format(definition: &serde_json::Value) -> Result<ffi::ix_video_format, Box<dyn Error>> {
    if definition["media_type"] != "video/v210" {
        return Err("the input is not v210".into());
    }
    let size = |field: &str| -> Result<u32, Box<dyn Error>> {
        Ok(definition[field].as_u64().ok_or_else(|| format!("the flow definition has no {field}"))?.try_into()?)
    };
    let width = size("frame_width")?;
    Ok(ffi::ix_video_format {
        pixel: ffi::IX_PIXEL_V210,
        width,
        height: size("frame_height")?,
        // A v210 line has 128 bytes for each started group of 48 pixels.
        strides: [width.div_ceil(48) * 128, 0],
    })
}
