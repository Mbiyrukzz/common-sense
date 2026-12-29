//! What a program sees of files.

use std::fmt;

use crate::TrapKind;
use crate::bytes::MakeBytes;
use crate::text::MakeText;

/// The files that a program can use. Whoever runs it decides which these are.
///
/// Paths are as the program wrote them. Nothing but normal files can be read and
/// written, as anything else could make the program wait forever.
pub trait Disk {
    /// The first `max + 1` bytes of a file. More than `max` means that it is too
    /// large.
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, FileError>;

    /// Makes a file or replaces what is in it. Gives its size.
    fn write(&self, path: &str, bytes: &[u8]) -> Result<u64, FileError>;

    /// The same, but keeps what is in it.
    fn append(&self, path: &str, bytes: &[u8]) -> Result<u64, FileError>;

    /// The names of everything in a folder, in the order of their bytes.
    fn list(&self, folder: &str) -> Result<Vec<String>, FileError>;

    /// Says whether there was such a file.
    fn remove(&self, path: &str) -> Result<bool, FileError>;

    /// Makes a folder, and those around it. Says whether it was not there before.
    fn make_folder(&self, path: &str) -> Result<bool, FileError>;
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
    pub fn parts(&self) -> (i64, &str) {
        match self {
            FileError::NotFound => (0, ""),
            FileError::NotAllowed => (1, ""),
            FileError::NotText => (2, ""),
            FileError::Failed(why) => (3, why),
        }
    }

    /// The other way round.
    pub fn from_parts(variant: i64, why: &str) -> Self {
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

/// What is in a file, unless it does not fit into a String of `max` bytes, or into the memory that is `left`.
fn read(
    disk: &dyn Disk,
    path: &str,
    max: usize,
    left: usize,
    what: &str,
) -> Result<Result<Vec<u8>, FileError>, TrapKind> {
    let bytes = match disk.read(path, max.min(left)) {
        Ok(bytes) => bytes,
        Err(error) => return Ok(Err(error)),
    };
    // Unlike the text that a program makes, this one is not its own doing.
    if bytes.len() > max {
        let most = max >> 20;
        let why = format!("the file is larger than {what} can be, which is {most} MiB");
        return Ok(Err(FileError::Failed(why)));
    }
    if bytes.len() > left {
        return Err(TrapKind::OutOfMemory);
    }
    Ok(Ok(bytes))
}

/// The text in a file, unless it does not fit into a String.
pub fn read_text<M: MakeText>(
    disk: &dyn Disk,
    path: &str,
    make: &M,
) -> Result<Result<M::Text, FileError>, TrapKind> {
    let bytes = match read(disk, path, make.longest(), make.left(), "a String")? {
        Ok(bytes) => bytes,
        Err(error) => return Ok(Err(error)),
    };
    match String::from_utf8(bytes) {
        Ok(text) => make.text(text.len(), || text).map(Ok),
        Err(_) => Ok(Err(FileError::NotText)),
    }
}

/// The bytes in a file. There can be as many as in a String.
pub fn read_bytes<M: MakeText + MakeBytes>(
    disk: &dyn Disk,
    path: &str,
    make: &M,
) -> Result<Result<M::Bytes, FileError>, TrapKind> {
    match read(disk, path, make.longest(), make.left(), "Bytes")? {
        Ok(bytes) => make.bytes(&[&bytes]).map(Ok),
        Err(error) => Ok(Err(error)),
    }
}

/// For programs that may not use any files.
pub struct NoDisk;

impl Disk for NoDisk {
    fn read(&self, _: &str, _: usize) -> Result<Vec<u8>, FileError> {
        Err(FileError::NotAllowed)
    }

    fn write(&self, _: &str, _: &[u8]) -> Result<u64, FileError> {
        Err(FileError::NotAllowed)
    }

    fn append(&self, _: &str, _: &[u8]) -> Result<u64, FileError> {
        Err(FileError::NotAllowed)
    }

    fn list(&self, _: &str) -> Result<Vec<String>, FileError> {
        Err(FileError::NotAllowed)
    }

    fn remove(&self, _: &str) -> Result<bool, FileError> {
        Err(FileError::NotAllowed)
    }

    fn make_folder(&self, _: &str) -> Result<bool, FileError> {
        Err(FileError::NotAllowed)
    }
}
