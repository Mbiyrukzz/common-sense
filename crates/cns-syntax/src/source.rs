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

impl Source {
    /// The line and column at which `span` starts, both counted from 1.
    pub fn position(&self, span: Span) -> (usize, usize) {
        let before = &self.text[..(span.start - self.start) as usize];
        let line = before.rsplit('\n').next().unwrap_or_default();
        (before.matches('\n').count() + 1, line.chars().count() + 1)
    }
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
