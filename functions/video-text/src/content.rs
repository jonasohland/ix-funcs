//! What is visible in a tick.

use ix_core::{Asset, Assets, Tick};
use ix_proto::InvalidField;

use crate::proto::native::{ix_video_text_cue, ix_video_text_cue_sheet, ix_video_text_params};

const NANOSECONDS: i128 = 1_000_000_000;

pub struct Content {
    pub cue: Option<ix_video_text_cue>,
    /// `HH:MM:SS`
    clock: [u8; 8],
}

impl Content {
    pub fn new(
        tick: Tick,
        params: &ix_video_text_params,
        assets: &Assets,
        cues: Asset<ix_video_text_cue_sheet>,
    ) -> Self {
        let cue = assets.get(cues).and_then(|sheet| {
            let cues = all(sheet);
            Some(cues[find_cue(cues, tick.time.checked_sub(params.cues.start)?)?])
        });
        Self { cue, clock: clock(tick.time, params.clock_offset_s) }
    }

    pub fn clock(&self) -> &str {
        std::str::from_utf8(&self.clock).expect("the clock has only digits and colons")
    }
}

fn all(sheet: &ix_video_text_cue_sheet) -> &[ix_video_text_cue] {
    &sheet.cues[..sheet.cues_count as usize]
}

pub fn check_cues(sheet: &ix_video_text_cue_sheet) -> Result<(), InvalidField> {
    let mut last_end = 0;
    for (index, cue) in all(sheet).iter().enumerate() {
        let error = |field, reason| Err(InvalidField::new(format!("cues[{index}].{field}"), reason));
        if cue.start_ms < last_end {
            return error("start_ms", "is before the end of the previous cue");
        }
        if cue.end_ms <= cue.start_ms {
            return error("end_ms", "is not after the start");
        }
        last_end = cue.end_ms;
    }
    Ok(())
}

/// `position` is in nanoseconds.
fn find_cue(cues: &[ix_video_text_cue], position: u64) -> Option<usize> {
    let position = position / 1_000_000;
    let next = cues.partition_point(|cue| u64::from(cue.start_ms) <= position);
    let index = next.checked_sub(1)?;
    (position < u64::from(cues[index].end_ms)).then_some(index)
}

fn clock(time: u64, offset_s: i32) -> [u8; 8] {
    let seconds = (i128::from(time).div_euclid(NANOSECONDS) + i128::from(offset_s)).rem_euclid(86_400) as u32;
    let mut text = *b"00:00:00";
    for (position, value) in [(0, seconds / 3600), (3, seconds / 60 % 60), (6, seconds % 60)] {
        text[position] += (value / 10) as u8;
        text[position + 1] += (value % 10) as u8;
    }
    text
}

#[cfg(test)]
mod tests {
    use ix_proto::ToNative;

    use super::*;
    use crate::proto::{Cue, CueSheet};

    fn sheet(times: &[(u32, u32)]) -> Box<ix_video_text_cue_sheet> {
        let cue = |&(start, end)| Cue { start_ms: Some(start), end_ms: Some(end), text: Some("x".into()) };
        CueSheet { cues: times.iter().map(cue).collect() }.to_boxed_native().unwrap()
    }

    #[test]
    fn finds_the_cue_of_a_time() {
        let sheet = sheet(&[(100, 200), (200, 300), (500, 501)]);
        let find = |ms: u64| find_cue(all(&sheet), ms * 1_000_000);
        assert_eq!(
            [99, 100, 199, 200, 299, 300, 500, 501].map(find),
            [None, Some(0), Some(0), Some(1), Some(1), None, Some(2), None]
        );
        assert_eq!(find_cue(&[], 0), None);
    }

    #[test]
    fn checks_the_order_of_the_cues() {
        let error = |times: &[(u32, u32)]| check_cues(&sheet(times)).err().map(|error| error.path);
        assert_eq!(error(&[(0, 1), (1, 2), (5, 6)]), None);
        assert_eq!(error(&[(0, 1), (1, 1)]), Some("cues[1].end_ms".into()));
        assert_eq!(error(&[(0, 10), (9, 20)]), Some("cues[1].start_ms".into()));
    }

    #[test]
    fn shows_the_time_with_the_offset() {
        // 2026-12-26 13:14:15 UTC.
        let time = 1_798_290_855 + 37;
        assert_eq!(&clock(time * 1_000_000_000 + 999_999_999, -37), b"13:14:15");
        assert_eq!(&clock(time * 1_000_000_000, 3600 - 37), b"14:14:15");
        assert_eq!(&clock(0, -37), b"23:59:23");
    }
}
