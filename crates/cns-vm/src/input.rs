//! What a program can read: lines that somebody types, or that another program writes.

/// Where the lines come from. Whoever runs the program decides that.
pub trait Input {
    /// The next line, without its end, or nothing if there will be no more. It can have `max` bytes.
    fn line(&self, max: usize) -> Result<Option<String>, NoLine>;

    /// Whether `line` could say something else than `NoLine::Later` now.
    fn has_news(&self) -> bool;
}

/// Why there is no line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoLine {
    /// It is not there yet. `Event::Elsewhere` tells the program when to try again.
    Later,
    TooLong,
}

/// For runs in which nobody types anything.
pub struct NoInput;

impl Input for NoInput {
    fn line(&self, _: usize) -> Result<Option<String>, NoLine> {
        Ok(None)
    }

    fn has_news(&self) -> bool {
        true
    }
}
