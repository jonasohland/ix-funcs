//! Writes and checks v210 flows, and creates assets, for tests of media functions.
//!
//!     test-pattern write <domain> <flow-id> <frames> [--colors|<color>] [--format=<format>]
//!         [--delay=<ms>] [--hold=<s>] [--alternate=<color>]
//!     test-pattern check <domain> <flow-id> <frames> [--inverted|--colors]
//!     test-pattern check-change <domain> <flow-id> <frames> <from> <to>
//!     test-pattern check-mix <domain> <flow-id> <frames> <from> <to>
//!     test-pattern check-areas <domain> <flow-id> <frames> <picture>... [--tolerance=<n>]
//!     test-pattern write-packets <domain> <flow-id> <frames> [--format=<format>] [--bits-per-pixel=<n>]
//!     test-pattern check-packets <domain> <flow-id> <frames> [--generated] [--output=<file>]
//!     test-pattern compare <domain> <flow-id> <frames> <other-flow-id> [--tolerance=<n>]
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
//! `write-packets` writes a packet flow with the media type of JPEG XS. The frames have a valid picture header, and the
//! rest cannot be decoded. The default for `--bits-per-pixel` is 3.
//!
//! `check-packets` checks a packet flow with JPEG XS: the format in its definition, the markers at the start and
//! the end of each codestream, and that no frame is missing between the first and the last one. With
//! `--generated`, the frames must have the content from `write-packets`. With `--output`, it writes the last codestream
//! to a file.
//!
//! `compare` checks that two flows with the same size have the same content. Each sample can differ by the tolerance,
//! which is 0 by default.
//!
//! `picture` writes one v210 picture, and `bundle` writes an `ix.control.v1.Bundle` with the files, for
//! example fonts. Both are data of assets.

mod areas;
mod change;
mod format;
mod packets;
mod pattern;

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
    change::{Change, Phase},
    format::{index_at, parse_format, time_of},
    pattern::{Pattern, fill, words},
};

const TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(1);

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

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
        ("check-packets", options) => {
            let (output, options) = split_option(options, "--output=");
            let generated = match options[..] {
                [] => false,
                ["--generated"] => true,
                _ => return usage(),
            };
            packets::check(Path::new(domain), flow_id, frames, output, generated)
        }
        ("write-packets", options) => {
            let (format, options) = split_option(options, "--format=");
            let (bits_per_pixel, options) = split_option(&options, "--bits-per-pixel=");
            if !options.is_empty() {
                return usage();
            }
            let bits_per_pixel = bits_per_pixel.map_or(Ok(3.0), str::parse)?;
            packets::write(Path::new(domain), flow_id, frames, bits_per_pixel, parse_format(format)?)
        }
        ("compare", [other, options @ ..]) => {
            let (tolerance, options) = split_option(options, "--tolerance=");
            if !options.is_empty() {
                return usage();
            }
            compare(instance()?, [flow_id, other], frames, tolerance.map(str::parse).transpose()?)
        }
        _ => usage(),
    }
}

fn usage() -> Result<()> {
    Err("usage: test-pattern write|check|check-change|check-mix|check-areas|write-packets|check-packets|\
         compare <domain> <flow-id> <frames> \
         [options], or test-pattern picture|bundle <file> <arguments>"
        .into())
}

/// Returns the value of the last option with this name, and the other options.
fn split_option<'a>(options: &[&'a str], name: &str) -> (Option<&'a str>, Vec<&'a str>) {
    let (values, others): (Vec<_>, Vec<_>) = options.iter().copied().partition(|option| option.starts_with(name));
    (values.last().map(|option| &option[name.len()..]), others)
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
        match read_grain_unless_lost(&mut source, index, deadline)? {
            Some(grain) if pattern.matches(&grain) => good += 1,
            Some(_) => bad += 1,
            None => lost += u64::from(good + bad > 0),
        }
    }
    println!("checked {frames} grains: {good} good, {bad} bad, {lost} lost");
    if good == frames { Ok(()) } else { Err("the flow does not have the expected pattern".into()) }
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
    let mut change = Change::new(from, to, mixes);
    for index in current_index(&instance, flow_id)?.. {
        let Some(grain) = read_grain_unless_lost(&mut source, index, deadline)? else {
            if matches!(change.phase, Phase::Waiting) {
                continue;
            }
            return Err(format!("the grain {index} is lost").into());
        };
        change.add(&grain, |[y, cb, cr]| println!("mixed {index} {y} {cb} {cr}"))?;
        if let Phase::After { first, before } = change.phase
            && index + 1 - first >= frames
        {
            println!("changed at the grain {first}, after {before} grains");
            return Ok(());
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
        let Some(grain) = read_grain_unless_lost(&mut source, index, Instant::now() + TIMEOUT)? else {
            if begun == 0 {
                continue;
            }
            return Err(format!("the grain {index} is lost").into());
        };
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

/// Starts with the first grain that both flows have. No sample may differ by more than the tolerance. Without a
/// tolerance, all words must be the same, also those after the last sample of a line.
fn compare(instance: Arc<Instance>, flow_ids: [&str; 2], frames: u64, tolerance: Option<u32>) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    let [first, second] = flow_ids.map(|flow_id| open_flow(&instance, flow_id, deadline));
    let mut sources = [first?, second?];
    let (mut compared, mut largest) = (0, 0);
    let width = from_definition(&instance.flow_definition(flow_ids[0])?)?.width;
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
        if a.size != b.size {
            return Err(format!("the grain {index} has another size").into());
        }
        let is_same = (0..words(a)).all(|position| word(a, position) == word(b, position));
        if tolerance.is_none() && !is_same {
            return Err(format!("the grain {index} is different").into());
        }
        let differences = (0..words(a)).map(|position| {
            let [a, b] = [a, b].map(|grain| word(grain, position) & sample_mask(position, width));
            largest_difference(a, b)
        });
        let difference = differences.max().unwrap_or(0);
        if difference > tolerance.unwrap_or(0) {
            return Err(format!("a sample of the grain {index} differs by {difference}").into());
        }
        largest = largest.max(difference);
        compared += 1;
        if compared == frames {
            println!("compared {frames} grains up to {index}, the largest difference of a sample is {largest}");
            return Ok(());
        }
    }
    unreachable!("the range of indexes has no end")
}

/// The bits of a v210 word that have samples of a line with this width.
fn sample_mask(position: usize, width: u32) -> u32 {
    let line_words = width.div_ceil(48) as usize * 32;
    let count = (2 * width as usize).saturating_sub(position % line_words * 3).min(3);
    (1 << (10 * count)) - 1
}

/// The largest difference between the samples of two v210 words.
fn largest_difference(a: u32, b: u32) -> u32 {
    if a == b {
        return 0;
    }
    let difference = |shift: u32| (a >> shift & 0x3ff).abs_diff(b >> shift & 0x3ff);
    difference(0).max(difference(10)).max(difference(20))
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

fn read_grain_unless_lost(source: &mut FlowSource, index: u64, deadline: Instant) -> Result<Option<Grain>> {
    match wait_for(source, index, deadline)? {
        Availability::Pending => Err(format!("no grain {index} before the timeout").into()),
        Availability::Closed => Err("the flow is closed".into()),
        Availability::Lost => Ok(None),
        Availability::Ready => Ok(Some(source.grain(index)?.ok_or("the grain was overwritten")?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_the_samples_of_a_word() {
        let word = |a: u32, b: u32, c: u32| a | b << 10 | c << 20;
        assert_eq!(largest_difference(word(1, 2, 3), word(1, 2, 3)), 0);
        assert_eq!(largest_difference(word(1023, 5, 0), word(1020, 5, 1)), 3);
        assert_eq!(largest_difference(word(0, 0, 1023), word(0, 7, 1000)), 23);
    }

    #[test]
    fn finds_the_samples_of_a_line() {
        let samples = |width: u32| (0..64).map(|position| sample_mask(position, width).count_ones() / 10).sum::<u32>();
        // Two lines with 32 words, or one with 64.
        assert_eq!([2, 4, 46, 48, 50, 96].map(samples), [8, 16, 184, 192, 100, 192]);
        assert_eq!([0, 1, 2, 32].map(|position| sample_mask(position, 2)), [0x3fff_ffff, 0x3ff, 0, 0x3fff_ffff]);
    }

    #[test]
    fn options_can_have_any_position() {
        let split = |options: &[&'static str]| split_option(options, "--format=");
        assert_eq!(split(&["--colors"]), (None, vec!["--colors"]));
        assert_eq!(split(&["--format=a", "black"]), (Some("a"), vec!["black"]));
        assert_eq!(split(&["black", "--format="]), (Some(""), vec!["black"]));
    }
}
