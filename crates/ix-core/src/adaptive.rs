//! Selects the inputs that an `adaptive` loop waits for, and its offset from TAI.

const MILLISECOND: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MILLISECOND;

/// The highest lateness is kept for this time, or for up to half of it less.
const WINDOW: u64 = 10 * SECOND;
/// Is added to the highest lateness.
const MARGIN: u64 = 2 * MILLISECOND;
/// The time before the loop waits again for an input that was too late soon after the last attempt. It is
/// doubled each time.
const MIN_BACKOFF: u64 = SECOND;
const MAX_BACKOFF: u64 = 60 * SECOND;
/// The weight of a new value in the average of the processing time.
const AVERAGE_WEIGHT: u64 = 16;

/// The newest complete grain of a flow. All times are in nanoseconds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Newest {
    pub index: u64,
    /// TAI time of the index.
    pub time: u64,
    /// TAI time of the next index.
    pub next_time: u64,
    /// The time from an index until the writer can overwrite its grain.
    pub history: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    /// The loop does not wait for the input anymore.
    Late,
    /// The loop waits for the input again.
    OnTime,
}

/// The maximum of the last values.
#[derive(Clone, Copy, Default)]
struct Peak {
    current: u64,
    previous: u64,
    /// The time at which `current` becomes `previous`.
    end: u64,
}

impl Peak {
    fn add(&mut self, now: u64, value: u64) {
        if now >= self.end {
            self.previous = if now < self.end + WINDOW / 2 { self.current } else { 0 };
            self.current = 0;
            self.end = now + WINDOW / 2;
        }
        self.current = self.current.max(value);
    }

    fn get(&self) -> u64 {
        self.current.max(self.previous)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum State {
    /// The input has no flow, or its flow has no grain.
    #[default]
    Empty,
    Used,
    /// The loop waits for the input to find out if it is on time.
    Probing,
    Late,
}

#[derive(Clone, Default)]
struct Arrivals {
    state: State,
    newest: Option<Newest>,
    last_look: u64,
    lateness: Peak,
    /// The time of the last change from `Late` to another state.
    readmitted: Option<u64>,
    backoff: u64,
    /// Is only used in the state `Late`.
    retry: u64,
}

impl Arrivals {
    fn admit(&mut self, state: State, now: u64, lateness: u64) {
        if self.state == State::Late {
            self.readmitted = Some(now);
        }
        self.state = state;
        self.lateness = Peak::default();
        self.lateness.add(now, lateness);
    }

    fn exclude(&mut self, now: u64) -> Option<Change> {
        let was_used = matches!(self.state, State::Used | State::Empty);
        let is_repeated = self.readmitted.is_some_and(|time| now - time < WINDOW);
        self.backoff = if is_repeated { (self.backoff * 2).clamp(MIN_BACKOFF, MAX_BACKOFF) } else { 0 };
        self.retry = now + self.backoff;
        self.state = State::Late;
        was_used.then_some(Change::Late)
    }

    /// The lateness of a new grain is not above the time since its index. A grain that was missing in the last
    /// call has at least the lateness that it had then.
    fn observe(&mut self, now: u64, max: u64, newest: Newest) -> Option<Change> {
        let last = self.newest.replace(newest);
        let last_look = std::mem::replace(&mut self.last_look, now);
        if now.saturating_sub(newest.next_time) >= max {
            return if self.state == State::Late { None } else { self.exclude(now) };
        }
        if last.is_some_and(|last| last.index == newest.index) {
            return None;
        }
        let lateness = now.saturating_sub(newest.time);
        match self.state {
            State::Empty => self.admit(State::Used, now, lateness.min(max)),
            State::Used => {
                let missed = last.map_or(0, |last| last_look.saturating_sub(last.next_time));
                self.lateness.add(now, lateness.max(missed).min(max));
            }
            State::Late if now < self.retry => {}
            State::Late | State::Probing if lateness <= max => {
                self.admit(State::Used, now, lateness);
                return Some(Change::OnTime);
            }
            State::Late => self.admit(State::Probing, now, max),
            State::Probing => {}
        }
        None
    }

    /// The first and the last offset at which the grain can be read. Is empty if the loop does not use the
    /// input.
    fn range(&self, max: u64, processing: u64) -> Option<(u64, u64)> {
        if !matches!(self.state, State::Used | State::Probing) {
            return None;
        }
        let history = self.newest?.history;
        Some(((self.lateness.get() + MARGIN).min(max), history.saturating_sub(processing)))
    }
}

pub(crate) struct Adaptive {
    inputs: Vec<Arrivals>,
    /// The offsets for each input in the current tick, see `Arrivals::range`.
    ranges: Vec<Option<(u64, u64)>>,
    offset: u64,
    /// The average.
    processing: u64,
}

impl Adaptive {
    pub fn new(input_count: usize) -> Self {
        Self {
            inputs: vec![Arrivals::default(); input_count],
            ranges: vec![None; input_count],
            offset: 0,
            processing: 0,
        }
    }

    /// Must be called if the input gets another flow.
    pub fn forget(&mut self, input: usize) {
        self.inputs[input] = Arrivals::default();
    }

    /// `now` must be read after `newest`. `max` is the highest offset.
    pub fn observe(&mut self, input: usize, now: u64, max: u64, newest: Option<Newest>) -> Option<Change> {
        let Some(newest) = newest else {
            self.forget(input);
            return None;
        };
        self.inputs[input].observe(now, max, newest)
    }

    pub fn add_processing(&mut self, duration: u64) {
        self.processing = (self.processing * (AVERAGE_WEIGHT - 1) + duration) / AVERAGE_WEIGHT;
    }

    /// Returns the lowest offset at which the largest number of inputs can be read.
    pub fn select_offset(&mut self, max: u64, is_skipped: impl Fn(usize) -> bool) -> u64 {
        for (position, (range, input)) in self.ranges.iter_mut().zip(&self.inputs).enumerate() {
            *range = if is_skipped(position) { None } else { input.range(max, self.processing) };
        }
        let mut best = (0, 0);
        for &(offset, _) in self.ranges.iter().flatten() {
            let count = self.ranges.iter().flatten().filter(|range| contains(**range, offset)).count();
            if count > best.0 || (count == best.0 && offset < best.1) {
                best = (count, offset);
            }
        }
        self.offset = best.1;
        self.offset
    }

    /// Whether the loop waits for this input with the last selected offset.
    pub fn waits_for(&self, input: usize) -> bool {
        self.ranges[input].is_some_and(|range| contains(range, self.offset))
    }

    /// A tick that has not started at this offset is skipped, because its grains can be overwritten.
    pub fn skip_offset(&self, max: u64) -> u64 {
        let ranges = self.inputs.iter().filter_map(|input| input.range(max, self.processing));
        ranges.map(|(_, last)| last).max().map_or(max, |last| last.min(max).max(self.offset))
    }
}

fn contains((first, last): (u64, u64), offset: u64) -> bool {
    first <= offset && offset <= last
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD: u64 = 20 * MILLISECOND;
    const MAX: u64 = 100 * MILLISECOND;
    const START: u64 = 1_000_000;

    /// The first value of an input can be too high by one period, and is not used after this number of ticks.
    const SETTLED: u64 = WINDOW / PERIOD + 1;

    /// Calls `observe` like a loop that has a tick for each index and waits for the inputs.
    struct Simulation {
        adaptive: Adaptive,
        /// The next index.
        index: u64,
        /// The end of the last tick.
        now: u64,
        changes: Vec<(usize, Change)>,
        history: u64,
    }

    impl Simulation {
        fn new(input_count: usize) -> Self {
            let history = 9 * PERIOD;
            let adaptive = Adaptive::new(input_count);
            Self { adaptive, index: START, now: START * PERIOD, changes: Vec::new(), history }
        }

        /// `committed` returns the time at which an input gets a grain. Returns the offset at which the tick
        /// has started, and whether each input had its grain.
        fn tick(&mut self, committed: impl Fn(usize, u64) -> Option<u64>) -> (u64, Vec<bool>) {
            let index = self.index;
            let count = self.adaptive.inputs.len();
            let mut now = self.now.max(index * PERIOD);
            loop {
                for input in 0..count {
                    let has = |index: &u64| committed(input, *index).is_some_and(|time| time <= now);
                    let newest = (index - 200..index + 20).rev().find(has).map(|index| Newest {
                        index,
                        time: index * PERIOD,
                        next_time: (index + 1) * PERIOD,
                        history: self.history,
                    });
                    let change = self.adaptive.observe(input, now, MAX, newest);
                    self.changes.extend(change.map(|change| (input, change)));
                }
                let deadline = index * PERIOD + self.adaptive.select_offset(MAX, |_| false);
                let is_ready = |input: usize| committed(input, index).is_some_and(|time| time <= now);
                let missing = (0..count).find(|input| self.adaptive.waits_for(*input) && !is_ready(*input));
                if now >= deadline || missing.is_none() {
                    self.index += 1;
                    self.now = now + 5 * MILLISECOND;
                    return (now - index * PERIOD, (0..count).map(is_ready).collect());
                }
                now = committed(missing.unwrap(), index).unwrap_or(u64::MAX).min(deadline);
            }
        }

        fn run(&mut self, ticks: u64, committed: impl Fn(usize, u64) -> Option<u64>) -> (u64, Vec<bool>) {
            (0..ticks).map(|_| self.tick(&committed)).last().unwrap()
        }
    }

    fn at(index: u64, lateness: u64) -> Option<u64> {
        Some(index * PERIOD + lateness * MILLISECOND)
    }

    #[test]
    fn waits_for_the_latest_input() {
        let mut simulation = Simulation::new(3);
        let (delay, ready) = simulation.run(SETTLED, |input, index| at(index, [1, 50, 15][input]));
        assert_eq!((delay, ready), (50 * MILLISECOND, vec![true; 3]));
        assert_eq!(simulation.adaptive.offset, 52 * MILLISECOND);
        assert!(simulation.changes.is_empty());
    }

    #[test]
    fn does_not_wait_for_an_input_above_the_maximum() {
        // The second one is so close to the maximum that the loop has to wait for it to find this out.
        for late in [150, 110] {
            let mut simulation = Simulation::new(2);
            let committed = |input: usize, index| at(index, [10, late][input]);
            let results: Vec<_> = (0..1000).map(|_| simulation.tick(committed)).collect();
            assert_eq!(results.last().unwrap(), &(10 * MILLISECOND, vec![true, false]), "{late}");
            let slow = results.iter().filter(|(delay, _)| *delay > 10 * MILLISECOND).count();
            assert!(slow < 40, "{slow} ticks with {late}");
            assert_eq!(simulation.changes, [(1, Change::Late)]);
        }
    }

    #[test]
    fn a_stopped_input_delays_only_a_few_ticks() {
        let mut simulation = Simulation::new(2);
        let end = START + 100;
        let restart = START + 200;
        let committed =
            |input: usize, index: u64| at(index, 10).filter(|_| input == 0 || !(end..restart).contains(&index));
        simulation.run(100, committed);
        let results: Vec<_> = (0..100).map(|_| simulation.tick(committed)).collect();
        let slow = results.iter().filter(|(delay, _)| *delay > 10 * MILLISECOND).count();
        assert!((1..10).contains(&slow), "{slow}");
        assert_eq!(simulation.changes, [(1, Change::Late)]);

        simulation.run(2, committed);
        assert_eq!(simulation.changes[1..], [(1, Change::OnTime)]);
        assert_eq!(simulation.run(5, committed), (10 * MILLISECOND, vec![true; 2]));
    }

    #[test]
    fn follows_an_input_that_becomes_later_and_earlier() {
        let mut simulation = Simulation::new(2);
        simulation.run(SETTLED, |_, index| at(index, 5));
        assert_eq!(simulation.adaptive.offset, 7 * MILLISECOND);
        let later = |input: usize, index| at(index, [5, 60][input]);
        let results: Vec<_> = (0..20).map(|_| simulation.tick(later)).collect();
        assert!(results[5..].iter().all(|(_, ready)| ready[1]), "{results:?}");
        assert_eq!(simulation.adaptive.offset, 62 * MILLISECOND);

        simulation.run(5, |_, index| at(index, 5));
        // The higher offset is only a deadline.
        assert_eq!(simulation.run(1, |_, index| at(index, 5)).0, 5 * MILLISECOND);
        assert_eq!(simulation.adaptive.offset, 62 * MILLISECOND);
        simulation.run(SETTLED, |_, index| at(index, 5));
        assert!(simulation.adaptive.offset <= 7 * MILLISECOND);
    }

    #[test]
    fn waits_again_for_an_input_just_below_the_maximum() {
        let mut simulation = Simulation::new(2);
        let end = START + 100;
        // Is always between the two limits when the loop looks at the head.
        let committed = |input: usize, index: u64| {
            at(index, [10, 95][input]).filter(|_| input == 0 || !(end..end + 50).contains(&index))
        };
        simulation.run(160, committed);
        assert_eq!(simulation.run(20, committed), (95 * MILLISECOND, vec![true; 2]));
        assert_eq!(simulation.changes, [(1, Change::Late), (1, Change::OnTime)]);
    }

    #[test]
    fn an_input_that_depends_on_the_output_is_rarely_waited_for() {
        let mut simulation = Simulation::new(2);
        let mut commits = std::collections::HashMap::new();
        let mut slow = 0;
        for _ in 0..3000 {
            let index = simulation.index;
            let (delay, _) = simulation.tick(|input, index| match input {
                0 => at(index, 10),
                _ => commits.get(&index).copied(),
            });
            commits.insert(index, simulation.now);
            slow += u32::from(delay > 10 * MILLISECOND);
        }
        assert!(slow < 150, "{slow}");
    }

    #[test]
    fn selects_the_offset_of_the_most_inputs() {
        let newest = |history| Newest { index: 1, time: SECOND, next_time: SECOND + PERIOD, history };
        let mut adaptive = Adaptive::new(4);
        // The grain of the first input is overwritten before the others are there.
        for (input, (lateness, history)) in [(5, 30), (60, 180), (70, 180), (90, 180)].into_iter().enumerate() {
            let now = SECOND + lateness * MILLISECOND;
            adaptive.observe(input, now, MAX, Some(newest(history * MILLISECOND)));
        }
        assert_eq!(adaptive.select_offset(MAX, |_| false), 92 * MILLISECOND);
        assert_eq!([0, 1, 2, 3].map(|input| adaptive.waits_for(input)), [false, true, true, true]);
        assert_eq!(adaptive.select_offset(MAX, |input| input >= 2), 7 * MILLISECOND);
        assert_eq!([0, 1, 2, 3].map(|input| adaptive.waits_for(input)), [true, false, false, false]);
        assert_eq!(adaptive.select_offset(MAX, |_| true), 0);
        assert_eq!(adaptive.skip_offset(MAX), MAX);
        assert_eq!(adaptive.skip_offset(SECOND), 180 * MILLISECOND);
    }
}
