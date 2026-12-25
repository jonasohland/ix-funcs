use std::time::Duration;

const FIRST_DELAY: Duration = Duration::from_millis(100);
const MAX_DELAY: Duration = Duration::from_secs(5);

pub struct Backoff(Duration);

impl Backoff {
    pub fn new() -> Self {
        Self(FIRST_DELAY)
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn is_first(&self) -> bool {
        self.0 == FIRST_DELAY
    }

    pub fn next_delay(&mut self) -> Duration {
        let delay = self.0;
        self.0 = (delay * 2).min(MAX_DELAY);
        delay
    }
}
