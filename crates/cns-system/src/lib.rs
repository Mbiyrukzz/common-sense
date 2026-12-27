//! What this computer gives to programs, for `cns run` and for native programs: files, the clock,
//! the network and databases. For simulated runs, there are others that change nothing.

mod calls;
pub mod checking;
mod client;
mod clock;
pub mod databases;
pub mod disk;
pub mod files;
mod hints;
pub mod http1;
mod mysql;
pub mod network;
mod postgres;
pub mod real_databases;
mod rows;
mod server;
pub mod server_tables;
pub mod servers;
mod signals;
mod simulated_servers;
mod sql;
mod sqlite;
pub mod test_servers;
mod tls;
mod trying;
mod wire;
mod words;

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
