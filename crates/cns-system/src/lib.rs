//! What this computer gives to programs, for `cns run` and for native programs.

mod clock;
pub mod files;

pub use clock::{RealClock, unix_time};
