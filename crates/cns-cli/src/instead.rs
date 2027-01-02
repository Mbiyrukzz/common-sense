//! Starts another program in the place of `cns`.

use std::io;
use std::process::Command;

/// Only gives something if that does not work.
#[cfg(unix)]
pub fn start(mut command: Command) -> io::Error {
    use std::os::unix::process::CommandExt;
    command.exec()
}

/// Windows cannot do that. So this one stays until the other one ends, and then ends with the same code.
#[cfg(windows)]
pub fn start(mut command: Command) -> io::Error {
    // Ctrl-C reaches both, and the other one decides what happens.
    let ended = cns_windows::when_asked_to_end(|_| {}).and_then(|()| command.status());
    match ended {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    }
}
