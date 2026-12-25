//! What this computer gives to programs, for `cns run` and for native programs: files, the clock,
//! the network and databases. For simulated runs, there are others that change nothing.

mod client;
mod clock;
pub mod databases;
pub mod disk;
pub mod files;
pub mod http1;
pub mod network;
pub mod real_databases;
mod server;
mod signals;
mod sql;
mod sqlite;
mod tls;

use std::io::{self, Write};

pub use clock::{RealClock, unix_time};

/// The value of an environment variable. If it is not valid text, no String can have it, and this is as
/// if it was not there.
pub fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Writes a line to stderr. If nobody reads that, this is no reason to stop.
pub fn say(text: &str) {
    let _ = io::stderr().write_all(format!("{text}\n").as_bytes());
}
