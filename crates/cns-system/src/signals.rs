//! Ctrl-C, and what else asks a program to stop: a signal on Unix, and on Windows somebody who closes its console.
//!
//! Unix has a way to wait for these and the network at the same time. Windows calls a function instead.

pub use system::{Signals, end_program};

/// What it was, as the system counts.
pub type Number = i32;

#[cfg(unix)]
mod system {
    use std::io::{self, ErrorKind, Read};
    use std::os::unix::net::UnixStream;

    use mio::{Interest, Registry, Token};
    use signal_hook::consts::{SIGINT, SIGTERM};
    use signal_hook::low_level::{emulate_default_handler, pipe};

    use super::Number;

    const ALL: [Number; Signals::COUNT] = [SIGINT, SIGTERM];

    /// Something to read for each time that a signal arrives. Without this, they would end the
    /// program.
    pub struct Signals {
        first: usize,
        streams: [mio::net::UnixStream; Self::COUNT],
    }

    impl Signals {
        pub const COUNT: usize = 2;

        /// Uses the tokens from `first` on. So nobody has to be told.
        pub fn new(
            registry: &Registry,
            first: usize,
            _tell: impl Fn(Number) + Send + 'static,
        ) -> io::Result<Signals> {
            let stream = |at: usize| {
                let (read, write) = UnixStream::pair()?;
                read.set_nonblocking(true)?;
                let mut read = mio::net::UnixStream::from_std(read);
                registry.register(&mut read, Token(first + at), Interest::READABLE)?;
                pipe::register(ALL[at], write)?;
                Ok::<_, io::Error>(read)
            };
            let streams = [stream(0)?, stream(1)?];
            Ok(Signals { first, streams })
        }

        /// The signal that the token stands for, if it does.
        pub fn arrived(&mut self, token: Token) -> Option<Number> {
            let at = token.0.checked_sub(self.first)?;
            let stream = self.streams.get_mut(at)?;
            // How often it arrived makes no difference.
            while let Err(error) = stream.read(&mut [0; 16])
                && error.kind() == ErrorKind::Interrupted
            {}
            Some(ALL[at])
        }
    }

    /// Does what the signal does if nobody listens to it.
    pub fn end_program(signal: Number) {
        // This fails only for signals that do not exist.
        let _ = emulate_default_handler(signal);
    }
}

#[cfg(windows)]
mod system {
    use std::io;

    use mio::{Registry, Token};

    use super::Number;

    /// Nothing arrives by a token.
    pub struct Signals;

    impl Signals {
        pub const COUNT: usize = 0;

        /// From now on, calls `tell` each time. That is in another thread.
        pub fn new(
            _: &Registry,
            _: usize,
            tell: impl Fn(Number) + Send + 'static,
        ) -> io::Result<Signals> {
            cns_windows::when_asked_to_end(move |how| tell(how as Number))?;
            Ok(Signals)
        }

        pub fn arrived(&mut self, _: Token) -> Option<Number> {
            None
        }
    }

    /// Does what Windows does if nobody listens.
    pub fn end_program(_: Number) {
        std::process::exit(cns_windows::ENDED_FROM_OUTSIDE);
    }
}
