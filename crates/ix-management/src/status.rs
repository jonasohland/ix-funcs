use std::fmt::Display;

pub struct Status<State> {
    pub state: State,
    pub error: String,
}

impl<State: Copy + PartialEq> Status<State> {
    pub fn new(state: State) -> Self {
        Self { state, error: String::new() }
    }

    pub fn fail(&mut self, state: State, error: impl Display) -> bool {
        let new = Self { state, error: error.to_string() };
        let is_different = self.state != new.state || self.error != new.error;
        *self = new;
        is_different
    }
}
