//! A connection to a database on a server, which one thread uses.
//!
//! The thread waits in the system most of the time, but looks now and then whether anybody still
//! needs what it does.

use std::borrow::Cow;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use rustls::ClientConnection;
use socket2::{SockRef, TcpKeepalive};

use crate::tls;

/// How long a thread waits in the system before it looks around.
const LOOK: Duration = Duration::from_millis(50);

/// The system asks the server whether it is still there if there was nothing for this long, then
/// each time after `ASK_AGAIN`, and gives up after `TRIES`. A query can take much longer. Windows always tries 10 times.
const ASK: Duration = Duration::from_secs(15);
const ASK_AGAIN: Duration = Duration::from_secs(5);
#[cfg(not(windows))]
const TRIES: u32 = 3;

/// How many bytes to read at once.
pub const PIECE: usize = 16 << 10;

/// Why nothing more can come or go.
#[derive(Debug, PartialEq, Eq)]
pub enum Broken {
    /// The connection is gone, for this reason.
    Lost(String),
    /// It took too long.
    Late,
    /// Nobody waits for it any more.
    Gone,
}

/// For how long to wait for the server.
#[derive(Clone, Copy)]
pub struct Watch<'a> {
    pub is_gone: &'a dyn Fn() -> bool,
    pub until: Option<Instant>,
}

impl Watch<'_> {
    pub fn look(&self) -> Result<(), Broken> {
        if (self.is_gone)() {
            return Err(Broken::Gone);
        }
        match self.until {
            Some(until) if Instant::now() >= until => Err(Broken::Late),
            _ => Ok(()),
        }
    }
}

/// What is in a message, of which one thing after another is taken away.
pub struct Parts<'a>(pub &'a [u8]);

impl<'a> Parts<'a> {
    pub fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    pub fn number<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    /// The highest byte comes first, as PostgreSQL writes them.
    pub fn short(&mut self) -> Option<u16> {
        self.number().map(u16::from_be_bytes)
    }

    pub fn long(&mut self) -> Option<u32> {
        self.number().map(u32::from_be_bytes)
    }

    /// Up to a byte that is 0.
    pub fn text(&mut self) -> Option<Cow<'a, str>> {
        let end = self.0.iter().position(|&byte| byte == 0)?;
        let text = self.take(end)?;
        self.take(1)?;
        Some(String::from_utf8_lossy(text))
    }
}

pub struct Wire {
    stream: TcpStream,
    tls: Option<Box<ClientConnection>>,
    /// What has come, and how much of that was used.
    came: Vec<u8>,
    used: usize,
}

fn lost(error: &io::Error) -> Broken {
    Broken::Lost(format!("the connection broke: {error}"))
}

fn closed() -> Broken {
    Broken::Lost("the server has closed the connection".to_string())
}

/// Whether the system only says that it took a while.
fn is_pause(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

impl Wire {
    pub fn connect(to: SocketAddr, at_most: Duration) -> io::Result<Self> {
        let stream = TcpStream::connect_timeout(&to, at_most)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(LOOK))?;
        stream.set_write_timeout(Some(LOOK))?;
        let socket = SockRef::from(&stream);
        let ask = TcpKeepalive::new().with_time(ASK).with_interval(ASK_AGAIN);
        #[cfg(not(windows))]
        let ask = ask.with_retries(TRIES);
        socket.set_tcp_keepalive(&ask)?;
        // The same for what was sent, and never arrived. Otherwise, that takes a quarter of an hour.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        socket.set_tcp_user_timeout(Some(ASK + ASK_AGAIN * TRIES))?;
        Ok(Wire {
            stream,
            tls: None,
            came: Vec::new(),
            used: 0,
        })
    }

    /// From now on, waits for this long in the system before it looks around.
    pub fn set_look(&mut self, look: Duration) {
        // If this fails, it looks less often.
        let _ = self.stream.set_read_timeout(Some(look));
    }

    /// Where it leads.
    pub fn to(&self) -> io::Result<SocketAddr> {
        self.stream.peer_addr()
    }

    /// From now on, nobody else can read what goes over it, and the server is the right one.
    pub fn secure(&mut self, tls: ClientConnection, watch: Watch) -> Result<(), Broken> {
        // Whatever came before could be from anybody.
        if self.used < self.came.len() {
            return Err(Broken::Lost("it says something before it is secure".into()));
        }
        let mut tls = Box::new(tls);
        while tls.is_handshaking() {
            match tls.complete_io(&mut self.stream) {
                Ok(_) => {}
                Err(error) if is_pause(&error) => watch.look()?,
                Err(error) => {
                    let wrong = error.get_ref().and_then(|inside| inside.downcast_ref());
                    let why = wrong.map_or_else(|| error.to_string(), tls::why);
                    return Err(Broken::Lost(format!(
                        "there is no secure connection: {why}"
                    )));
                }
            }
        }
        self.tls = Some(tls);
        Ok(())
    }

    pub fn is_secure(&self) -> bool {
        self.tls.is_some()
    }

    /// Sends all of it. If there is an error, the second value says whether the end of it can have
    /// arrived anyway.
    pub fn send(&mut self, bytes: &[u8], watch: Watch) -> Result<(), (Broken, bool)> {
        let Some(tls) = &mut self.tls else {
            let mut sent = 0;
            while sent < bytes.len() {
                match self.stream.write(&bytes[sent..]) {
                    Ok(0) => return Err((closed(), false)),
                    Ok(count) => sent += count,
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) if is_pause(&error) => {
                        watch.look().map_err(|broken| (broken, false))?;
                    }
                    Err(error) => return Err((lost(&error), false)),
                }
            }
            return Ok(());
        };
        let (mut taken, mut has_sent) = (0, false);
        while taken < bytes.len() || tls.wants_write() {
            if taken < bytes.len() {
                let count = tls.writer().write(&bytes[taken..]);
                taken += count.map_err(|error| (lost(&error), false))?;
            }
            while tls.wants_write() {
                // Whoever has all of it can open it, even if something else had to follow.
                let failed = |broken| (broken, has_sent && taken == bytes.len());
                match tls.write_tls(&mut self.stream) {
                    Ok(0) => return Err(failed(closed())),
                    Ok(_) => has_sent = true,
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) if is_pause(&error) => watch.look().map_err(failed)?,
                    Err(error) => return Err(failed(lost(&error))),
                }
            }
        }
        Ok(())
    }

    /// The next bytes, as soon as there are that many. They stay, for the next one that asks.
    pub fn see(&mut self, count: usize, watch: Watch) -> Result<&[u8], Broken> {
        if self.came.len() - self.used < count {
            self.came.drain(..self.used);
            self.used = 0;
            // A long value has come and gone.
            if self.came.capacity() > PIECE << 6 && self.came.len() < PIECE {
                self.came.shrink_to(PIECE);
            }
            while self.came.len() < count {
                self.read(count - self.came.len(), watch)?;
            }
        }
        Ok(&self.came[self.used..self.used + count])
    }

    /// The same, but these are gone afterwards. If there is an error, nothing is.
    pub fn take(&mut self, count: usize, watch: Watch) -> Result<&[u8], Broken> {
        self.see(count, watch)?;
        self.used += count;
        Ok(&self.came[self.used - count..self.used])
    }

    /// Exactly one byte, and nothing that comes after it.
    pub fn take_only_one(&mut self, watch: Watch) -> Result<u8, Broken> {
        loop {
            let mut byte = [0];
            match self.stream.read(&mut byte) {
                Ok(0) => return Err(closed()),
                Ok(_) => return Ok(byte[0]),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if is_pause(&error) => watch.look()?,
                Err(error) => return Err(lost(&error)),
            }
        }
    }

    /// Reads what there is, once there is something. `missing` says how much is needed.
    fn read(&mut self, missing: usize, watch: Watch) -> Result<(), Broken> {
        let start = self.came.len();
        // A long value does not need many small steps, but nobody has to believe how long it is.
        self.came
            .resize(start + missing.clamp(PIECE, PIECE << 6), 0);
        let space = &mut self.came[start..];
        let result = loop {
            let read = match &mut self.tls {
                Some(tls) => rustls::Stream::new(&mut **tls, &mut self.stream).read(space),
                None => self.stream.read(space),
            };
            match read {
                Ok(0) => break Err(closed()),
                Ok(count) => break Ok(count),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::UnexpectedEof => break Err(closed()),
                Err(error) if is_pause(&error) => {
                    if let Err(broken) = watch.look() {
                        break Err(broken);
                    }
                }
                Err(error) => break Err(lost(&error)),
            }
        };
        self.came.truncate(start + result.as_ref().unwrap_or(&0));
        result.map(|_| ())
    }

    /// Whether the server has said something without being asked, or closed the connection. Only
    /// for a connection that nobody waits for.
    pub fn has_news(&self) -> bool {
        if self.used < self.came.len() || self.stream.set_nonblocking(true).is_err() {
            return true;
        }
        let seen = self.stream.peek(&mut [0]);
        let is_quiet = seen.is_err_and(|error| error.kind() == ErrorKind::WouldBlock);
        !is_quiet || self.stream.set_nonblocking(false).is_err()
    }

    /// Says goodbye, if the server still wants to hear it.
    pub fn close(mut self, last: &[u8]) {
        let watch = Watch {
            is_gone: &|| false,
            until: Some(Instant::now()),
        };
        if self.send(last, watch).is_ok()
            && let Some(tls) = &mut self.tls
        {
            tls.send_close_notify();
            let _ = tls.write_tls(&mut self.stream);
        }
    }
}
