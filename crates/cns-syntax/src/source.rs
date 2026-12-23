//! The source files of a program.

use crate::Span;

/// The most source a program may have, in bytes.
pub const MAX_SOURCE: usize = 64 << 20;

#[derive(Debug)]
pub struct Source {
    /// How to refer to the file in messages.
    pub name: String,
    pub text: String,
    /// Positions in this file count from here. No two files share a position,
    /// so a `Span` also tells which file it is in.
    pub start: u32,
}

/// All files, in the order they were found.
#[derive(Debug, Default)]
pub struct Sources {
    files: Vec<Source>,
}

impl Sources {
    /// Returns the position the file starts at, or nothing if there is more
    /// source than allowed.
    pub fn add(&mut self, name: String, text: String) -> Option<u32> {
        let start = match self.files.last() {
            // The end of a file is a position as well.
            Some(last) => last.start + last.text.len() as u32 + 1,
            None => 0,
        };
        if text.len() > MAX_SOURCE.saturating_sub(start as usize) {
            return None;
        }
        self.files.push(Source { name, text, start });
        Some(start)
    }

    pub fn files(&self) -> &[Source] {
        &self.files
    }

    /// The index of the file that `span` is in.
    pub fn index(&self, span: Span) -> usize {
        let after = self.files.partition_point(|file| file.start <= span.start);
        after.saturating_sub(1)
    }
}
