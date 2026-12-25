//! What a program sees of time.

use std::cell::Cell;

/// The clock of whoever runs a program.
pub trait Clock {
    /// The time, in microseconds since the start of 1970 in UTC.
    fn now(&self) -> i64;

    /// The microseconds since some moment before the program started. Unlike with
    /// `now`, this never goes back, even if somebody sets the clock.
    fn elapsed(&self) -> i64;

    /// Returns once `elapsed` has reached this. The VM calls it when all tasks are
    /// waiting, at least one of them for a certain time, and none for the network.
    fn wait_until(&self, elapsed: i64);
}

/// A clock that stands still, except that it jumps ahead instead of waiting. So
/// nothing takes any time, and each run sees the same times.
pub struct SimulatedClock {
    start: i64,
    elapsed: Cell<i64>,
    step: i64,
}

impl SimulatedClock {
    /// `start` is what `now` gives at first.
    pub fn new(start: i64) -> Self {
        SimulatedClock {
            start,
            elapsed: Cell::new(0),
            step: 0,
        }
    }

    /// The same, but `elapsed` moves it by this much each time. The VM looks before each turn if
    /// somebody waits for a certain time. So a test can stop a task at any of them.
    pub fn with_step(self, step: i64) -> Self {
        SimulatedClock { step, ..self }
    }
}

impl Clock for SimulatedClock {
    fn now(&self) -> i64 {
        self.start.saturating_add(self.elapsed.get())
    }

    fn elapsed(&self) -> i64 {
        self.elapsed.set(self.elapsed.get() + self.step);
        self.elapsed.get()
    }

    fn wait_until(&self, elapsed: i64) {
        self.elapsed.set(elapsed.max(self.elapsed.get()));
    }
}
