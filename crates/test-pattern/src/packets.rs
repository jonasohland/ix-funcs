use std::{
    path::Path,
    thread::sleep,
    time::{Duration, Instant},
};

use ix_core::{
    mxl::Instance,
    packets::{CodedVideo, CodedVideoInfo},
    video::VideoFormat,
};
use ix_packet_flow::{EntryInfo, Error, Read, Reader, Writer};
use ix_testing::codestream;

use crate::{
    POLL, Result, TIMEOUT,
    format::{index_at, time_of},
};

const START_OF_CODESTREAM: [u8; 2] = [0xff, 0x10];
const END_OF_CODESTREAM: [u8; 2] = [0xff, 0x11];

/// The number of different frames that `write` uses. Their order depends on the time only.
const GENERATED: u64 = 4;

/// Writes data that has the picture header of a codestream but cannot be decoded.
pub fn write(domain: &Path, flow_id: &str, frames: u64, bits_per_pixel: f64, format: VideoFormat) -> Result<()> {
    let pixels = f64::from(format.width) * f64::from(format.height);
    let max_size = (pixels * bits_per_pixel / 8.0) as usize;
    let video = CodedVideo { format, media_type: "video/jxsv", max_size };
    let definition = video.to_definition(flow_id, "test-pattern", "packets").to_string();
    let mut writer = Writer::create(domain, flow_id, &definition, video.ring()?)?;
    let codestreams: Vec<_> = (0..GENERATED).map(|seed| generate(&format, max_size, seed)).collect();
    let instance = Instance::open(domain)?;
    let first = index_at(instance.time(), format.rate) + 1;
    for index in first..first + frames {
        let time = time_of(index, format.rate);
        sleep(Duration::from_nanos(time.saturating_sub(instance.time())));
        let time = time as i64;
        let info = EntryInfo {
            presentation_time: time,
            decoding_time: time,
            keyframe: true,
            discontinuity: false,
            end_of_frame: true,
        };
        writer.write(&codestreams[(index % GENERATED) as usize], info)?;
    }
    println!("wrote {frames} frames");
    Ok(())
}

fn generate(format: &VideoFormat, size: usize, seed: u64) -> Vec<u8> {
    codestream(format.width as u16, format.height as u16, size, seed)
}

struct Codestreams {
    nanoseconds_per_frame: f64,
    last_time: Option<i64>,
    count: u64,
    size: usize,
}

impl Codestreams {
    fn new(nanoseconds_per_frame: f64) -> Self {
        Self { nanoseconds_per_frame, last_time: None, count: 0, size: 0 }
    }

    fn add(&mut self, data: &[u8], info: EntryInfo) -> Result<()> {
        let time = info.presentation_time;
        if !data.starts_with(&START_OF_CODESTREAM) || !data.ends_with(&END_OF_CODESTREAM) {
            return Err(format!("the frame at {time} has {} bytes and is not a codestream", data.len()).into());
        }
        if !info.keyframe || !info.end_of_frame {
            return Err(format!("the frame at {time} is not complete").into());
        }
        // The times are rounded to nanoseconds.
        if let Some(last) = self.last_time
            && ((time - last) as f64 - self.nanoseconds_per_frame).abs() > 2.0
        {
            return Err(format!("the frame after {last} has the time {time}").into());
        }
        self.last_time = Some(time);
        self.size += data.len();
        self.count += 1;
        Ok(())
    }
}

/// Starts with the first frame that it reads. `output` is the path for the last codestream. If `generated` is true, the
/// frames must have the content from `write`.
pub fn check(domain: &Path, flow_id: &str, frames: u64, output: Option<&str>, generated: bool) -> Result<()> {
    let mut reader = open(domain, flow_id)?;
    let video = CodedVideoInfo::from_definition(reader.definition())?;
    if video.media_type != "video/jxsv" {
        return Err(format!("the media type is {}", video.media_type).into());
    }
    let rate = video.format.rate;
    let mut codestreams = Codestreams::new(f64::from(rate.denominator) * 1e9 / f64::from(rate.numerator));
    let mut expected: Vec<Vec<u8>> = Vec::new();
    let mut delays = Vec::new();
    let mut data = Vec::new();
    let deadline = Instant::now() + TIMEOUT;
    while codestreams.count < frames {
        let entry = match reader.read(&mut data)? {
            Read::Entry(entry) => entry,
            Read::Pending if Instant::now() < deadline => {
                reader.wait(Duration::from_millis(100))?;
                continue;
            }
            Read::Pending => return Err("no frame before the timeout".into()),
            Read::Lost => return Err("frames are lost".into()),
            Read::Closed => return Err("the flow is closed".into()),
        };
        codestreams.add(&data, entry.info)?;
        let time = entry.info.presentation_time;
        delays.push(entry.commit_time as i64 - time);
        if generated {
            if expected.is_empty() {
                expected = (0..GENERATED).map(|seed| generate(&video.format, data.len(), seed)).collect();
            }
            // The time can be rounded down.
            let index = index_at(time as u64 + 1, rate);
            if data != expected[(index % GENERATED) as usize] {
                return Err(format!("the frame at {time} has other content").into());
            }
        }
    }
    if let Some(path) = output {
        std::fs::write(path, &data)?;
    }
    let Codestreams { size, last_time, .. } = codestreams;
    println!("checked {frames} codestreams with {size} bytes, time of the last one {}", last_time.unwrap_or(0));
    delays.sort_unstable();
    if let [min, .., max] = delays[..] {
        let [min, median, max] = [min, delays[delays.len() / 2], max].map(|delay| delay as f64 / 1e6);
        println!(
            "from the time of a frame to its commit: minimum {min:.3} ms, median {median:.3} ms, maximum {max:.3} ms"
        );
    }
    Ok(())
}

fn open(domain: &Path, flow_id: &str) -> Result<Reader> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match Reader::open(domain, flow_id) {
            Err(Error::NotFound(_)) if Instant::now() < deadline => sleep(POLL),
            result => return Ok(result?),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODESTREAM: &[u8] = &[0xff, 0x10, 1, 0xff, 0x11];
    const PERIOD: i64 = 20_000_000;

    fn complete(presentation_time: i64) -> EntryInfo {
        EntryInfo { presentation_time, keyframe: true, end_of_frame: true, ..EntryInfo::default() }
    }

    fn add_all(entries: &[(&[u8], EntryInfo)]) -> Result<Codestreams, String> {
        let mut codestreams = Codestreams::new(PERIOD as f64);
        for (data, info) in entries {
            codestreams.add(data, *info).map_err(|error| error.to_string())?;
        }
        Ok(codestreams)
    }

    #[test]
    fn counts_codestreams_without_gaps() {
        let times = [PERIOD, 2 * PERIOD + 2, 3 * PERIOD];
        let codestreams = add_all(&times.map(|time| (CODESTREAM, complete(time)))).unwrap();
        assert_eq!((codestreams.count, codestreams.size, codestreams.last_time), (3, 15, Some(3 * PERIOD)));
    }

    #[test]
    fn rejects_a_wrong_period() {
        for time in [PERIOD, 2 * PERIOD - 3, 2 * PERIOD + 3, 3 * PERIOD] {
            let error = add_all(&[(CODESTREAM, complete(PERIOD)), (CODESTREAM, complete(time))]).err();
            assert_eq!(error, Some(format!("the frame after {PERIOD} has the time {time}")));
        }
    }

    #[test]
    fn rejects_incomplete_frames() {
        for data in [&CODESTREAM[1..], &CODESTREAM[..4]] {
            let error = add_all(&[(data, complete(PERIOD))]).err();
            assert_eq!(error, Some(format!("the frame at {PERIOD} has 4 bytes and is not a codestream")));
        }
        let (no_keyframe, no_end) =
            (EntryInfo { keyframe: false, ..complete(PERIOD) }, EntryInfo { end_of_frame: false, ..complete(PERIOD) });
        for info in [no_keyframe, no_end] {
            let error = add_all(&[(CODESTREAM, info)]).err();
            assert_eq!(error, Some(format!("the frame at {PERIOD} is not complete")));
        }
    }
}
