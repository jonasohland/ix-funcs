use ix_core::Grain;

use crate::{
    Result,
    pattern::{Pattern, single_color},
};

pub struct Change {
    from: Pattern,
    to: Pattern,
    allows_mixes: bool,
    pub phase: Phase,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Waiting,
    Before { count: u64 },
    After { first: u64, before: u64 },
}

impl Change {
    pub fn new(from: Pattern, to: Pattern, allows_mixes: bool) -> Self {
        Self { from, to, allows_mixes, phase: Phase::Waiting }
    }

    pub fn add(&mut self, grain: &Grain, on_mix: impl FnOnce([u32; 3])) -> Result<()> {
        match self.phase {
            Phase::Waiting if self.from.matches(grain) => self.phase = Phase::Before { count: 1 },
            Phase::Waiting if Pattern::BLACK.matches(grain) => {}
            Phase::Before { count } if self.from.matches(grain) => self.phase = Phase::Before { count: count + 1 },
            Phase::Before { count } if self.to.matches(grain) => {
                self.phase = Phase::After { first: grain.index, before: count };
            }
            Phase::Before { .. }
                if self.allows_mixes
                    && let Some(color) = single_color(grain) =>
            {
                on_mix(color)
            }
            Phase::After { .. } if self.to.matches(grain) => {}
            _ => return Err(format!("the grain {} has a wrong color", grain.index).into()),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FROM: Pattern = Pattern::flat([200, 400, 600]);
    const TO: Pattern = Pattern::flat([300, 500, 700]);
    const MIX: Pattern = Pattern::flat([250, 450, 650]);

    #[derive(Debug, PartialEq)]
    struct Outcome {
        phase: Phase,
        mixes: Vec<[u32; 3]>,
        error: Option<String>,
    }

    fn add_all(patterns: &[Pattern], allows_mixes: bool) -> Outcome {
        let mut change = Change::new(FROM, TO, allows_mixes);
        let mut mixes = Vec::new();
        let error = (10..).zip(patterns).find_map(|(index, pattern)| {
            let mut words: Vec<u32> = (0..8).map(|position| pattern.word(index, position)).collect();
            let grain = Grain { index, slot: 0, data: words.as_mut_ptr().cast(), size: size_of_val(&words[..]) };
            change.add(&grain, |color| mixes.push(color)).err().map(|error| error.to_string())
        });
        Outcome { phase: change.phase, mixes, error }
    }

    fn wrong_color(index: u64) -> Option<String> {
        Some(format!("the grain {index} has a wrong color"))
    }

    #[test]
    fn black_is_ignored_before_the_first_pattern() {
        let outcome = add_all(&[Pattern::BLACK, Pattern::BLACK, FROM, FROM, TO, TO], false);
        assert_eq!(outcome, Outcome { phase: Phase::After { first: 14, before: 2 }, mixes: vec![], error: None });
        assert_eq!(add_all(&[FROM, Pattern::BLACK], false).error, wrong_color(11));
        assert_eq!(add_all(&[FROM, TO, Pattern::BLACK], true).error, wrong_color(12));
    }

    #[test]
    fn the_second_pattern_follows_the_first_one() {
        assert_eq!(add_all(&[TO], true).error, wrong_color(10));
        assert_eq!(add_all(&[Pattern::BLACK, TO], true).error, wrong_color(11));
        assert_eq!(add_all(&[FROM, TO, FROM], true).error, wrong_color(12));
    }

    #[test]
    fn mixes_are_only_allowed_between_the_patterns() {
        let outcome = add_all(&[FROM, MIX, FROM, Pattern::BLACK, TO], true);
        let mixes = vec![[250, 450, 650], [64, 512, 512]];
        assert_eq!(outcome, Outcome { phase: Phase::After { first: 14, before: 2 }, mixes, error: None });
        assert_eq!(add_all(&[FROM, MIX], false).error, wrong_color(11));
        assert_eq!(add_all(&[MIX], true).error, wrong_color(10));
        assert_eq!(add_all(&[FROM, TO, MIX], true).error, wrong_color(12));
        assert_eq!(add_all(&[FROM, Pattern::Bits], true).error, wrong_color(11));
    }
}
