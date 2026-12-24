//! What a program sees of files.

use std::fmt;

/// The files that a program can use. Whoever runs it decides which these are.
///
/// Paths are as the program wrote them. Nothing but normal files can be read and
/// written, as anything else could make the program wait forever.
pub trait Disk {
    /// The first `max + 1` bytes of a file. More than `max` means that it is too
    /// large.
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, FileError>;

    /// Makes a file or replaces what is in it. Gives its size.
    fn write(&self, path: &str, text: &str) -> Result<u64, FileError>;

    /// The same, but keeps what is in it.
    fn append(&self, path: &str, text: &str) -> Result<u64, FileError>;

    /// The names of everything in a folder, in the order of their bytes.
    fn list(&self, folder: &str) -> Result<Vec<String>, FileError>;

    /// Says whether there was such a file.
    fn remove(&self, path: &str) -> Result<bool, FileError>;
}

/// Why something did not work. Programs know this as an enum with the same name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileError {
    NotFound,
    NotAllowed,
    /// It is not UTF-8.
    NotText,
    /// Anything else, in the words of the system.
    Failed(String),
}

impl FileError {
    /// Which variant it is, and the String that comes with it.
    pub(crate) fn parts(&self) -> (i64, &str) {
        match self {
            FileError::NotFound => (0, ""),
            FileError::NotAllowed => (1, ""),
            FileError::NotText => (2, ""),
            FileError::Failed(why) => (3, why),
        }
    }

    /// The other way round.
    pub(crate) fn from_parts(variant: i64, why: &str) -> Self {
        match variant {
            0 => FileError::NotFound,
            1 => FileError::NotAllowed,
            2 => FileError::NotText,
            _ => FileError::Failed(why.to_string()),
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            FileError::NotFound => "there is no such file or folder",
            FileError::NotAllowed => "the system does not allow this",
            FileError::NotText => "this is not text in UTF-8",
            FileError::Failed(why) => why,
        })
    }
}

/// For programs that may not use any files.
pub struct NoDisk;

impl Disk for NoDisk {
    fn read(&self, _: &str, _: usize) -> Result<Vec<u8>, FileError> {
        Err(FileError::NotAllowed)
    }

    fn write(&self, _: &str, _: &str) -> Result<u64, FileError> {
        Err(FileError::NotAllowed)
    }

    fn append(&self, _: &str, _: &str) -> Result<u64, FileError> {
        Err(FileError::NotAllowed)
    }

    fn list(&self, _: &str) -> Result<Vec<String>, FileError> {
        Err(FileError::NotAllowed)
    }

    fn remove(&self, _: &str) -> Result<bool, FileError> {
        Err(FileError::NotAllowed)
    }
}
