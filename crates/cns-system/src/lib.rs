//! What this computer gives to programs, for `cns run` and for native programs: files, the clock,
//! the input, the network and databases. For simulated runs, there are others that change nothing.

mod base64;
mod calls;
pub mod checking;
mod client;
mod clock;
pub mod databases;
pub mod disk;
pub mod events;
pub mod files;
mod hints;
pub mod http1;
mod input;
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

pub use base64::{from_base64, to_base64};
pub use clock::{RealClock, on_time, unix_time};
pub use input::RealInput;

/// The value of an environment variable. If it is not valid text, no String can have it, and this is as
/// if it was not there.
pub fn variable(name: &str) -> Option<String> {
    // No name has this in it. The C library of Android stops reading there, and gives `PATH` for `PATH=/`.
    let can_be_there = !name.contains('=');
    can_be_there.then(|| std::env::var(name).ok()).flatten()
}

/// What comes after the name of this program. A path that is not valid text cannot be used, but the
/// others keep their places.
pub fn arguments() -> Vec<String> {
    let args = std::env::args_os().skip(1);
    args.map(|arg| arg.to_string_lossy().into_owned()).collect()
}

/// How many cores this program may use.
pub fn cores() -> usize {
    #[cfg(windows)]
    if let Some(cores) = cns_windows::cores() {
        return cores;
    }
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// Writes a line to stderr. If nobody reads that, this is no reason to stop.
pub fn say(text: &str) {
    let _ = io::stderr().write_all(format!("{text}\n").as_bytes());
}
