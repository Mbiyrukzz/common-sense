//! What somebody types, or what another program writes into this one.

use std::cell::RefCell;
use std::io::{self, ErrorKind, Read};
use std::sync::mpsc::{Receiver, Sender, channel};

use cns_vm::{Event, Input, NoLine};

use crate::calls;

/// How many bytes to read at once, if there are that many.
const CHUNK: usize = 64 << 10;

/// The input of this program. Reading can take forever, so a thread does it, and only once the
/// program wants a line.
pub struct RealInput {
    events: Sender<Event>,
    thread: RefCell<Option<Reader>>,
    lines: RefCell<Lines>,
}

/// How to talk to the thread.
struct Reader {
    wanted: Sender<()>,
    /// Empty at the end of the input.
    chunks: Receiver<Vec<u8>>,
    /// Whether it has something to do.
    is_busy: bool,
}

impl RealInput {
    /// Tells the program with an event that there is something new.
    pub fn new(events: Sender<Event>) -> Self {
        RealInput {
            events,
            thread: RefCell::default(),
            lines: RefCell::default(),
        }
    }

    /// Takes what the thread has read. Gives false if it is still at it.
    fn is_ready(&self) -> bool {
        let mut thread = self.thread.borrow_mut();
        let Some(reader) = thread.as_mut().filter(|reader| reader.is_busy) else {
            return true;
        };
        let Ok(chunk) = reader.chunks.try_recv() else {
            return false;
        };
        reader.is_busy = false;
        self.lines.borrow_mut().add(&chunk);
        true
    }

    /// Lets the thread read more. If there can be none, this does it itself.
    fn read_more(&self) {
        let mut thread = self.thread.borrow_mut();
        let reader = match &mut *thread {
            Some(reader) => reader,
            None => match start(self.events.clone()) {
                Ok(reader) => thread.insert(reader),
                Err(_) => return self.lines.borrow_mut().add(&read()),
            },
        };
        reader.is_busy = reader.wanted.send(()).is_ok();
    }
}

impl Input for RealInput {
    fn line(&self, max: usize) -> Result<Option<String>, NoLine> {
        while self.is_ready() {
            if let Some(line) = self.lines.borrow_mut().next(max) {
                return line;
            }
            self.read_more();
        }
        Err(NoLine::Later)
    }

    fn has_news(&self) -> bool {
        self.is_ready()
    }
}

fn start(events: Sender<Event>) -> io::Result<Reader> {
    let (wanted, orders) = channel();
    let (to_program, chunks) = channel();
    calls::start("input", move || {
        while let Ok(()) = orders.recv() {
            if to_program.send(read()).is_err() {
                return;
            }
            // The program can be about to end.
            let _ = events.send(Event::Elsewhere);
        }
    })?;
    Ok(Reader {
        wanted,
        chunks,
        is_busy: false,
    })
}

/// Waits until there is something. Gives nothing at the end, or if it cannot be read.
fn read() -> Vec<u8> {
    let mut bytes = vec![0; CHUNK];
    let count = loop {
        match io::stdin().lock().read(&mut bytes) {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            result => break result.unwrap_or(0),
        }
    };
    bytes.truncate(count);
    bytes
}

/// Makes lines of what was read.
#[derive(Default)]
struct Lines {
    bytes: Vec<u8>,
    /// Where the next line starts.
    start: usize,
    /// Up to here, no line ends.
    searched: usize,
    is_over: bool,
}

impl Lines {
    /// Nothing means that the input is over.
    fn add(&mut self, chunk: &[u8]) {
        self.bytes.drain(..self.start);
        self.searched -= self.start;
        self.start = 0;
        self.bytes.extend_from_slice(chunk);
        self.is_over |= chunk.is_empty();
    }

    /// The next line, or `None` at the end. Gives nothing at all if more has to be read for that.
    fn next(&mut self, max: usize) -> Option<Result<Option<String>, NoLine>> {
        let mut rest = self.bytes[self.searched..].iter();
        let end = rest.position(|&byte| byte == b'\n');
        let (end, next) = match end.map(|at| self.searched + at) {
            Some(end) => (end, end + 1),
            None => (self.bytes.len(), self.bytes.len()),
        };
        self.searched = end;
        let line = &self.bytes[self.start..end];
        if line.len() > max {
            return Some(Err(NoLine::TooLong));
        }
        if next == end {
            if !self.is_over {
                return None;
            }
            if line.is_empty() {
                return Some(Ok(None));
            }
        }
        // As Windows writes it.
        let line = match next > end {
            true => line.strip_suffix(b"\r").unwrap_or(line),
            false => line,
        };
        // Whoever types it cannot know about bytes, so there is no error for this.
        let text = String::from_utf8_lossy(line).into_owned();
        (self.start, self.searched) = (next, next);
        Some(Ok(Some(text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All lines of a text that comes in pieces of this size.
    fn lines(text: &[u8], size: usize) -> Vec<String> {
        let mut lines = Lines::default();
        let mut chunks = text.chunks(size).chain([&[][..]]);
        let mut all = Vec::new();
        loop {
            match lines.next(100) {
                Some(Ok(Some(line))) => all.push(line),
                Some(Ok(None)) => break,
                Some(Err(why)) => panic!("{why:?}"),
                None => lines.add(chunks.next().expect("the last one is empty")),
            }
        }
        assert_eq!(chunks.next(), None);
        assert_eq!(lines.next(100), Some(Ok(None)), "it stays over");
        all
    }

    #[test]
    fn lines_do_not_depend_on_the_pieces() {
        for (text, wanted) in [
            (&b""[..], &[][..]),
            (b"\n", &[""]),
            (b"one", &["one"]),
            (b"one\n", &["one"]),
            (b"one\ntwo", &["one", "two"]),
            (b"one\n\ntwo\n", &["one", "", "two"]),
            (b"one\r\n\r\ntwo\r", &["one", "", "two\r"]),
            ("größer\nals\n".as_bytes(), &["größer", "als"]),
            (b"\xff!\n", &["\u{fffd}!"]),
        ] {
            for size in 1..=text.len().max(1) {
                assert_eq!(lines(text, size), wanted, "{text:?} by {size}");
            }
        }
    }

    #[test]
    fn a_line_can_be_too_long() {
        let mut lines = Lines::default();
        lines.add(b"four\nfiver\n");
        assert_eq!(lines.next(4), Some(Ok(Some("four".to_string()))));
        assert_eq!(lines.next(4), Some(Err(NoLine::TooLong)));
        // Without its end, it is known as soon as there is too much.
        let mut lines = Lines::default();
        lines.add(b"four");
        assert_eq!(lines.next(4), None);
        lines.add(b"!");
        assert_eq!(lines.next(4), Some(Err(NoLine::TooLong)));
    }
}
