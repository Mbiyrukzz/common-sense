//! The clock of this computer.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cns_vm::Clock;

/// The clock of this computer, and when the program started.
pub struct RealClock(Instant);

impl RealClock {
    /// For a program that starts now.
    pub fn start() -> Self {
        RealClock(Instant::now())
    }
}

fn micros(time: Duration) -> i64 {
    i64::try_from(time.as_micros()).unwrap_or(i64::MAX)
}

/// The time now, in microseconds since the start of 1970 in UTC.
pub fn unix_time() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(since) => micros(since),
        Err(before) => -micros(before.duration()),
    }
}

/// Calls something that waits, but at most for this time. Some systems would otherwise let it wait for much longer.
pub fn on_time<T>(time: Duration, wait: impl FnOnce(Duration) -> T) -> T {
    #[cfg(windows)]
    let _on_time = cns_windows::OnTime::for_wait(time);
    wait(time)
}

impl Clock for RealClock {
    fn now(&self) -> i64 {
        unix_time()
    }

    fn elapsed(&self) -> i64 {
        micros(self.0.elapsed())
    }

    fn wait_until(&self, elapsed: i64) {
        let left = elapsed.saturating_sub(self.elapsed());
        std::thread::sleep(Duration::from_micros(left.max(0) as u64));
    }
}
