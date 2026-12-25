//! Writes and checks a 1080p50 v210 flow for tests of media functions.
//!
//!     test-pattern write <domain> <flow-id> <frames>
//!     test-pattern check <domain> <flow-id> <frames> [--inverted]

use std::{
    error::Error,
    sync::Arc,
    thread::sleep,
    time::{Duration, Instant},
};

use ix_core::{
    Availability, Grain, Validity,
    mxl::Instance,
    sink::FlowSink,
    source::FlowSource,
    video::{VideoFormat, to_definition},
};
use ix_proto::v1::native::{IX_COLORSPACE_BT709, IX_PIXEL_V210, IX_RANGE_NARROW, IX_TRANSFER_SDR, ix_rational};

const PERIOD: u64 = 20_000_000;
const FORMAT: VideoFormat = VideoFormat {
    pixel: IX_PIXEL_V210,
    width: 1920,
    height: 1080,
    rate: ix_rational { numerator: 50, denominator: 1 },
    colorspace: IX_COLORSPACE_BT709,
    transfer: IX_TRANSFER_SDR,
    range: IX_RANGE_NARROW,
};
const TIMEOUT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(1);

/// A v210 word has three 10-bit samples. The upper two bits are zero.
const SAMPLE_BITS: u32 = 0x3fff_ffff;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match arguments.as_slice() {
        ["write", domain, flow_id, frames] => write(Instance::open(domain)?, flow_id, frames.parse()?),
        ["check", domain, flow_id, frames] => check(Instance::open(domain)?, flow_id, frames.parse()?, 0),
        ["check", domain, flow_id, frames, "--inverted"] => {
            check(Instance::open(domain)?, flow_id, frames.parse()?, SAMPLE_BITS)
        }
        _ => Err("usage: test-pattern write|check <domain> <flow-id> <frames> [--inverted]".into()),
    }
}

/// Different for each word of a grain and for each grain.
fn pattern(index: u64, word: usize) -> u32 {
    (index as u32).wrapping_mul(2_654_435_761).wrapping_add((word as u32).wrapping_mul(40_503)) & SAMPLE_BITS
}

fn words(grain: &Grain) -> usize {
    grain.size / size_of::<u32>()
}

fn write(instance: Arc<Instance>, flow_id: &str, frames: u64) -> Result<()> {
    let mut sink = FlowSink::create(instance.clone(), &to_definition(&FORMAT, flow_id, "test-pattern", "Video"))?;
    let first = instance.time() / PERIOD + 1;
    for index in first..first + frames {
        sleep(Duration::from_nanos((index * PERIOD).saturating_sub(instance.time())));
        let grain = sink.open(index)?.ok_or("the index is not after the head of the flow")?;
        let data = grain.data.cast::<u32>();
        for word in 0..words(&grain) {
            unsafe { data.add(word).write(pattern(index, word)) };
        }
        sink.commit(Validity::Valid)?;
    }
    println!("wrote {frames} grains");
    Ok(())
}

/// Starts with the first grain that can be read.
fn check(instance: Arc<Instance>, flow_id: &str, frames: u64, mask: u32) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    let mut source = open_flow(&instance, flow_id, deadline)?;
    let first = instance.time() / PERIOD;
    let (mut good, mut bad, mut lost) = (0, 0, 0);
    for index in first.. {
        if good + bad + lost >= frames {
            break;
        }
        match wait_for(&mut source, index, deadline)? {
            Availability::Pending => return Err(format!("no grain {index} before the timeout").into()),
            Availability::Closed => return Err("the flow is closed".into()),
            Availability::Lost => lost += u64::from(good + bad > 0),
            Availability::Ready => {
                let grain = source.grain(index)?.ok_or("the grain was overwritten")?;
                if has_pattern(&grain, mask) { good += 1 } else { bad += 1 }
            }
        }
    }
    println!("checked {frames} grains: {good} good, {bad} bad, {lost} lost");
    if good == frames { Ok(()) } else { Err("the flow does not have the expected pattern".into()) }
}

fn open_flow(instance: &Arc<Instance>, flow_id: &str, deadline: Instant) -> Result<FlowSource> {
    loop {
        match FlowSource::open(instance.clone(), flow_id) {
            Ok(source) => return Ok(source),
            Err(_) if Instant::now() < deadline => sleep(POLL),
            Err(error) => return Err(error.into()),
        }
    }
}

fn wait_for(source: &mut FlowSource, index: u64, deadline: Instant) -> Result<Availability> {
    loop {
        match source.check(index)? {
            Availability::Pending if Instant::now() < deadline => sleep(POLL),
            availability => return Ok(availability),
        }
    }
}

fn has_pattern(grain: &Grain, mask: u32) -> bool {
    let data = grain.data.cast::<u32>().cast_const();
    let count = words(grain);
    count > 0 && (0..count).all(|word| unsafe { data.add(word).read() } == pattern(grain.index, word) ^ mask)
}
