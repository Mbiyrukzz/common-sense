//! What this computer gives to programs, for `cns run` and for native programs.

mod clock;

pub use clock::{RealClock, unix_time};
