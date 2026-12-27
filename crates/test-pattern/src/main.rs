//! Writes and checks v210 flows, and creates assets, for tests of media functions.
//!
//!     test-pattern write <domain> <flow-id> <frames> [--colors|<color>] [--format=<format>]
//!         [--delay=<ms>] [--hold=<s>] [--alternate=<color>]
//!     test-pattern check <domain> <flow-id> <frames> [--inverted|--colors]
//!     test-pattern check-change <domain> <flow-id> <frames> <from> <to>
//!     test-pattern check-mix <domain> <flow-id> <frames> <from> <to>
//!     test-pattern check-areas <domain> <flow-id> <frames> <picture>... [--tolerance=<n>]
//!     test-pattern compare <domain> <flow-id> <frames> <other-flow-id>
//!     test-pattern picture <file> <color> [--format=<format>]
//!     test-pattern bundle <file> <content>...
//!
//! A format is `<width>x<height>@<rate>`, for example `1280x720@50` or `1920x1080@60000/1001`. The default
//! is `1920x1080@50`. The other commands read the format from the flow.
//!
//! `write` commits each grain at the time of its index, or later by `--delay`. With `--hold`, the flow stays
//! open for this time after the last grain. With `--alternate`, the grains have the other color in every
//! second interval of two seconds of TAI, so the colors of several writers change at the same time.
//!
//! With `--colors`, all samples are valid colors, so their RGB values are between 0 and 1.
//!
//! `check-change` checks that all grains have the color `from`, and then the color `to` for the number
//! of frames. It writes the index of the first grain with `to`. A color is `<Y>,<Cb>,<Cr>`, `black`, or
//! `bits` for the pattern without options. Black grains before the first one with `from` are ignored,
//! because a function that aligns its inputs writes them until the inputs are connected.
//!
//! `check-mix` does the same, but the grains between both colors can each have any one color. It writes
//! them as `mixed <index> <Y> <Cb> <Cr>`.
//!
//! `check-areas` checks rectangles that each have one color. A picture is a list of areas with spaces
//! between them, for example `"0,0,960,540=black 960,0,960,540=200,400,600"`. An area is
//! `<x>,<y>,<width>,<height>=<color>` in pixels, with an even x and width. The rest of the picture is not
//! checked. The flow must have the pictures one after the other, without other grains between them, and the
//! last one for the number of frames. Grains before the first picture are ignored. Each picture must begin
//! within 30 seconds after the one before it. The command writes `picture <number> begins at the grain
//! <index>, time <TAI time in nanoseconds>` for each of them. A sample can be different from the color by
//! the tolerance, which is 0 by default.
//!
//! `compare` checks that two flows with the same size have the same content.
//!
//! `picture` writes one v210 picture, and `bundle` writes an `ix.control.v1.Bundle` with the files, for
//! example fonts. Both are data of assets.

mod areas;
mod format;

use std::{
    error::Error,
    path::Path,
    sync::Arc,
    thread::sleep,
    time::{Duration, Instant},
};

use ix_control::v1::{Bundle, File};
use ix_core::{
    Availability, Grain, Validity,
    mxl::Instance,
    sink::FlowSink,
    source::{FlowSource, Source},
    video::{VideoFormat, VideoLayout, from_definition, to_definition},
};
use prost::Message;

use crate::{
    areas::{Picture, Sequence},
    format::{index_at, parse_format, time_of},
};

const TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(1);

/// A v210 word has three 10-bit samples. The upper two bits are zero.
const SAMPLE_BITS: u32 = 0x3fff_ffff;

/// Y, Cb and Cr.
const BLACK: [u32; 3] = [64, 512, 512];

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

/// The content of a word depends on its position and on the index of the grain.
#[derive(Clone, Copy, PartialEq)]
enum Pattern {
    /// Uses all code values.
    Bits,
    Inverted,
    /// The RGB values are between 0 and 1.
    Colors,
    /// The words of a group of six pixels with the same color.
    Flat([u32; 4]),
}

impl Pattern {
    const BLACK: Self = Self::flat(BLACK);

    const fn flat([y, cb, cr]: [u32; 3]) -> Self {
        Self::Flat([word([cb, y, cr]), word([y, cb, y]), word([cr, y, cb]), word([y, cr, y])])
    }

    fn parse(color: &str) -> Result<Self> {
        match color {
            "black" => Ok(Self::BLACK),
            "bits" => Ok(Self::Bits),
            _ => Ok(Self::flat(parse_color(color)?)),
        }
    }

    fn word(self, index: u64, position: usize) -> u32 {
        let bits = (index as u32).wrapping_mul(2_654_435_761).wrapping_add((position as u32).wrapping_mul(40_503))
            & SAMPLE_BITS;
        match self {
            Self::Bits => bits,
            Self::Inverted => bits ^ SAMPLE_BITS,
            Self::Colors => {
                let luma = |sample: u32| 400 + (sample >> 3);
                let chroma = |sample: u32| 480 + (sample >> 4);
                let [a, b, c] = [bits & 0x3ff, bits >> 10 & 0x3ff, bits >> 20];
                // The words of a group begin with Cb, Y, Cr and Y.
                if position.is_multiple_of(2) {
                    word([chroma(a), luma(b), chroma(c)])
                } else {
                    word([luma(a), chroma(b), luma(c)])
                }
            }
            Self::Flat(words) => words[position % 4],
        }
    }

    fn matches(self, grain: &Grain) -> bool {
        let data = grain.data.cast::<u32>().cast_const();
        let count = words(grain);
        count > 0 && (0..count).all(|position| unsafe { data.add(position).read() } == self.word(grain.index, position))
    }
}

/// Reads `<Y>,<Cb>,<Cr>`.
fn parse_color(color: &str) -> Result<[u32; 3]> {
    let samples = parse_numbers(color)?;
    if samples.iter().any(|sample| *sample > 1023) {
        return Err("a sample is above 1023".into());
    }
    Ok(samples)
}

/// Reads numbers with commas between them.
fn parse_numbers<const N: usize>(text: &str) -> Result<[u32; N]> {
    let numbers = text.split(',').map(str::parse).collect::<std::result::Result<Vec<u32>, _>>()?;
    numbers.try_into().map_err(|_| format!("{text} does not have {N} numbers").into())
}

const fn word([a, b, c]: [u32; 3]) -> u32 {
    a | b << 10 | c << 20
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match &arguments[..] {
        ["picture", path, options @ ..] => return write_picture(path, options),
        ["bundle", path, files @ ..] if !files.is_empty() => return write_bundle(path, files),
        _ => {}
    }
    let [command, domain, flow_id, frames, options @ ..] = &arguments[..] else { return usage() };
    let instance = || Instance::open(domain);
    let frames = frames.parse()?;
    match (*command, options) {
        ("write", options) => {
            let (format, options) = split_option(options, "--format=");
            let (delay, options) = split_option(&options, "--delay=");
            let (hold, options) = split_option(&options, "--hold=");
            let (alternate, options) = split_option(&options, "--alternate=");
            let pattern = match options[..] {
                [] => Pattern::Bits,
                ["--colors"] => Pattern::Colors,
                [color] => Pattern::parse(color)?,
                _ => return usage(),
            };
            let schedule = WriteSchedule {
                frames,
                delay: Duration::from_millis(delay.map_or(Ok(0), str::parse)?),
                hold: Duration::from_secs(hold.map_or(Ok(0), str::parse)?),
            };
            let patterns = [pattern, alternate.map_or(Ok(pattern), Pattern::parse)?];
            write(instance()?, flow_id, &schedule, patterns, &parse_format(format)?)
        }
        ("check", []) => check(instance()?, flow_id, frames, Pattern::Bits),
        ("check", ["--inverted"]) => check(instance()?, flow_id, frames, Pattern::Inverted),
        ("check", ["--colors"]) => check(instance()?, flow_id, frames, Pattern::Colors),
        ("check-change", [from, to]) => {
            check_change(instance()?, flow_id, frames, Pattern::parse(from)?, Pattern::parse(to)?, false)
        }
        ("check-mix", [from, to]) => {
            check_change(instance()?, flow_id, frames, Pattern::parse(from)?, Pattern::parse(to)?, true)
        }
        ("check-areas", options) => {
            let (tolerance, pictures) = split_option(options, "--tolerance=");
            let tolerance = tolerance.map_or(Ok(0), str::parse)?;
            let pictures = pictures.into_iter().map(Picture::parse).collect::<Result<Vec<_>>>()?;
            if pictures.is_empty() {
                return usage();
            }
            check_areas(instance()?, flow_id, frames, &pictures, tolerance)
        }
        ("compare", [other]) => compare(instance()?, [flow_id, other], frames),
        _ => usage(),
    }
}

fn usage() -> Result<()> {
    Err("usage: test-pattern write|check|check-change|check-mix|check-areas|compare <domain> <flow-id> <frames> \
         [options], or test-pattern picture|bundle <file> <arguments>"
        .into())
}

/// Returns the value of the last option with this name, and the other options.
fn split_option<'a>(options: &[&'a str], name: &str) -> (Option<&'a str>, Vec<&'a str>) {
    let (values, others): (Vec<_>, Vec<_>) = options.iter().copied().partition(|option| option.starts_with(name));
    (values.last().map(|option| &option[name.len()..]), others)
}

fn words(grain: &Grain) -> usize {
    grain.size / size_of::<u32>()
}

fn write_picture(path: &str, options: &[&str]) -> Result<()> {
    let (format, options) = split_option(options, "--format=");
    let [color] = options[..] else { return usage() };
    let pattern = Pattern::parse(color)?;
    let words = VideoLayout::new(&parse_format(format)?)?.size() / size_of::<u32>();
    let data: Vec<u8> = (0..words).flat_map(|position| pattern.word(0, position).to_le_bytes()).collect();
    Ok(std::fs::write(path, data)?)
}

fn write_bundle(path: &str, files: &[&str]) -> Result<()> {
    let read = |file: &&str| -> Result<File> {
        let name = Path::new(file).file_name().ok_or("a path has no file name")?;
        Ok(File { path: name.to_string_lossy().into(), data: std::fs::read(file)? })
    };
    let files = files.iter().map(read).collect::<Result<_>>()?;
    Ok(std::fs::write(path, Bundle { files }.encode_to_vec())?)
}

struct WriteSchedule {
    frames: u64,
    delay: Duration,
    hold: Duration,
}

/// Copies blocks, because 16 processes that wrote single words of 2160p grains made the copies of the media
/// functions to the GPU 25 % slower.
fn fill(grain: &Grain, pattern: Pattern) {
    const BLOCK: usize = 1024;
    let mut block = [0; BLOCK];
    let count = words(grain);
    for start in (0..count).step_by(BLOCK) {
        if start == 0 || !matches!(pattern, Pattern::Flat(_)) {
            for (offset, word) in block.iter_mut().enumerate() {
                *word = pattern.word(grain.index, start + offset);
            }
        }
        let size = BLOCK.min(count - start);
        unsafe { grain.data.cast::<u32>().add(start).copy_from_nonoverlapping(block.as_ptr(), size) };
    }
}

/// The patterns alternate every two seconds.
fn write(
    instance: Arc<Instance>,
    flow_id: &str,
    schedule: &WriteSchedule,
    patterns: [Pattern; 2],
    format: &VideoFormat,
) -> Result<()> {
    let WriteSchedule { frames, delay, hold } = *schedule;
    let mut sink = FlowSink::create(instance.clone(), &to_definition(format, flow_id, "test-pattern", "Video"))?;
    let first = index_at(instance.time(), format.rate) + 1;
    for index in first..first + frames {
        let time = time_of(index, format.rate);
        let pattern = patterns[(time / 2_000_000_000 % 2) as usize];
        sleep((Duration::from_nanos(time) + delay).saturating_sub(Duration::from_nanos(instance.time())));
        let grain = sink.open(index)?.ok_or("the index is not after the head of the flow")?;
        fill(&grain, pattern);
        sink.commit(Validity::Valid)?;
    }
    println!("wrote {frames} grains, time of the last one {}", time_of(first + frames - 1, format.rate));
    sleep(hold);
    Ok(())
}

/// Starts with the first grain that can be read.
fn check(instance: Arc<Instance>, flow_id: &str, frames: u64, pattern: Pattern) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    let mut source = open_flow(&instance, flow_id, deadline)?;
    let first = current_index(&instance, flow_id)?;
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
                if pattern.matches(&grain) { good += 1 } else { bad += 1 }
            }
        }
    }
    println!("checked {frames} grains: {good} good, {bad} bad, {lost} lost");
    if good == frames { Ok(()) } else { Err("the flow does not have the expected pattern".into()) }
}

/// The color of the first pixel.
fn first_color(grain: &Grain) -> [u32; 3] {
    let word = unsafe { grain.data.cast::<u32>().read() };
    [word >> 10 & 0x3ff, word & 0x3ff, word >> 20 & 0x3ff]
}

/// The lost grains before the first one that can be read are ignored. With `mixes`, there can be flat
/// grains with other colors between both patterns.
fn check_change(
    instance: Arc<Instance>,
    flow_id: &str,
    frames: u64,
    from: Pattern,
    to: Pattern,
    mixes: bool,
) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    let mut source = open_flow(&instance, flow_id, deadline)?;
    let mut before = 0;
    let mut change = None;
    for index in current_index(&instance, flow_id)?.. {
        match wait_for(&mut source, index, deadline)? {
            Availability::Pending => return Err(format!("no grain {index} before the timeout").into()),
            Availability::Closed => return Err("the flow is closed".into()),
            Availability::Lost if before == 0 => continue,
            Availability::Lost => return Err(format!("the grain {index} is lost").into()),
            Availability::Ready => {}
        }
        let grain = source.grain(index)?.ok_or("the grain was overwritten")?;
        if change.is_none() && from.matches(&grain) {
            before += 1;
        } else if before > 0 && to.matches(&grain) {
            let first = *change.get_or_insert(index);
            if index + 1 - first >= frames {
                println!("changed at the grain {first}, after {before} grains");
                return Ok(());
            }
        } else if before == 0 && Pattern::BLACK.matches(&grain) {
            continue;
        } else if mixes && before > 0 && change.is_none() && Pattern::flat(first_color(&grain)).matches(&grain) {
            let [y, cb, cr] = first_color(&grain);
            println!("mixed {index} {y} {cb} {cr}");
        } else {
            return Err(format!("the grain {index} has a wrong color").into());
        }
    }
    unreachable!("the range of indexes has no end")
}

/// The lost grains before the first picture are ignored.
fn check_areas(
    instance: Arc<Instance>,
    flow_id: &str,
    frames: u64,
    pictures: &[Picture],
    tolerance: u32,
) -> Result<()> {
    let mut deadline = Instant::now() + TIMEOUT;
    let mut source = open_flow(&instance, flow_id, deadline)?;
    let VideoFormat { width, height, .. } = from_definition(&instance.flow_definition(flow_id)?)?;
    if !pictures.iter().all(|picture| picture.fits(width, height)) {
        return Err(format!("an area is outside of the picture with {width}x{height} pixels").into());
    }
    let mut sequence = Sequence::new(pictures);
    for index in current_index(&instance, flow_id)?.. {
        let begun = sequence.begun;
        match wait_for(&mut source, index, Instant::now() + TIMEOUT)? {
            Availability::Pending => return Err(format!("no grain {index} before the timeout").into()),
            Availability::Closed => return Err("the flow is closed".into()),
            Availability::Lost if begun == 0 => continue,
            Availability::Lost => return Err(format!("the grain {index} is lost").into()),
            Availability::Ready => {}
        }
        let grain = source.grain(index)?.ok_or("the grain was overwritten")?;
        let word = |position| unsafe { grain.data.cast::<u32>().add(position).read() };
        let result = sequence.add(|picture| picture.find_error(word, width, tolerance));
        if begun > 0 {
            result.map_err(|error| format!("the grain {index} is {error}"))?;
        }
        if sequence.begun > begun {
            println!("picture {} begins at the grain {index}, time {}", sequence.begun, source.tick(index).time);
            deadline = Instant::now() + TIMEOUT;
        }
        match sequence.next() {
            Some(next) if Instant::now() >= deadline => {
                let error = next.find_error(word, width, tolerance).unwrap_or_default();
                return Err(format!("picture {} has not begun, grain {index}: {error}", sequence.begun + 1).into());
            }
            None if sequence.count >= frames => {
                println!("checked {frames} grains with picture {}", sequence.begun);
                return Ok(());
            }
            _ => {}
        }
    }
    unreachable!("the range of indexes has no end")
}

/// Starts with the first grain that both flows have.
fn compare(instance: Arc<Instance>, flow_ids: [&str; 2], frames: u64) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    let [first, second] = flow_ids.map(|flow_id| open_flow(&instance, flow_id, deadline));
    let mut sources = [first?, second?];
    let mut compared = 0;
    for index in current_index(&instance, flow_ids[0])?.. {
        let mut is_lost = false;
        for source in &mut sources {
            match wait_for(source, index, deadline)? {
                Availability::Pending => return Err(format!("no grain {index} before the timeout").into()),
                Availability::Closed => return Err("a flow is closed".into()),
                Availability::Lost => is_lost = true,
                Availability::Ready => {}
            }
        }
        if is_lost {
            if compared > 0 {
                return Err(format!("the grain {index} is lost").into());
            }
            continue;
        }
        let [first, second] = &mut sources;
        let grains = [first.grain(index)?, second.grain(index)?];
        let [Some(a), Some(b)] = &grains else { return Err("a grain was overwritten".into()) };
        let word = |grain: &Grain, position| unsafe { grain.data.cast::<u32>().add(position).read() };
        if a.size != b.size || (0..words(a)).any(|position| word(a, position) != word(b, position)) {
            return Err(format!("the grain {index} is different").into());
        }
        compared += 1;
        if compared == frames {
            println!("compared {frames} grains up to {index}, all are the same");
            return Ok(());
        }
    }
    unreachable!("the range of indexes has no end")
}

/// The newest index of the flow whose time is not after the current time.
fn current_index(instance: &Instance, flow_id: &str) -> Result<u64> {
    let format = from_definition(&instance.flow_definition(flow_id)?)?;
    Ok(index_at(instance.time(), format.rate))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_colors() {
        assert_eq!(parse_color("200,400,1023").unwrap(), [200, 400, 1023]);
        for text in ["", "1,2", "1,2,3,4", "1,2,1024", "1,2,x", "-1,2,3"] {
            assert!(parse_color(text).is_err(), "{text}");
        }
    }

    #[test]
    fn options_can_have_any_position() {
        let split = |options: &[&'static str]| split_option(options, "--format=");
        assert_eq!(split(&["--colors"]), (None, vec!["--colors"]));
        assert_eq!(split(&["--format=a", "black"]), (Some("a"), vec!["black"]));
        assert_eq!(split(&["black", "--format="]), (Some(""), vec!["black"]));
    }
}
