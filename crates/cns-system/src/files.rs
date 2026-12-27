//! The files of this computer.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf, is_separator};

use cns_vm::{Disk, FileError};

/// The files of this computer.
pub struct RealDisk<F> {
    check: F,
}

impl<F: Fn(&str) -> Result<(), FileError>> RealDisk<F> {
    /// `check` fails for the paths that the program may not use now, such as a database that it
    /// has open.
    pub fn new(check: F) -> Self {
        RealDisk { check }
    }
}

/// Gives the full path for a database at `path`, with a file there, which can be empty. The
/// program must not have it open yet.
pub fn database_file(path: &str) -> Result<PathBuf, FileError> {
    writable(look(path)?, path)?;
    // Opening it like this changes nothing, but says if that is allowed.
    let file = OpenOptions::new().append(true).create(true).open(path);
    file.map_err(problem)?;
    Path::new(path).canonicalize().map_err(problem)
}

/// What is at a path.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Found {
    File,
    Folder,
    Nothing,
}

impl<F: Fn(&str) -> Result<(), FileError>> Disk for RealDisk<F> {
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, FileError> {
        (self.check)(path)?;
        existing(look(path)?)?;
        read(Path::new(path), max)
    }

    fn write(&self, path: &str, text: &str) -> Result<u64, FileError> {
        (self.check)(path)?;
        writable(look(path)?, path)?;
        fs::write(path, text).map_err(problem)?;
        Ok(text.len() as u64)
    }

    fn append(&self, path: &str, text: &str) -> Result<u64, FileError> {
        (self.check)(path)?;
        writable(look(path)?, path)?;
        let file = OpenOptions::new().append(true).create(true).open(path);
        let mut file = file.map_err(problem)?;
        file.write_all(text.as_bytes()).map_err(problem)?;
        Ok(file.metadata().map_err(problem)?.len())
    }

    fn list(&self, folder: &str) -> Result<Vec<String>, FileError> {
        is_folder(look(folder)?)?;
        Ok(names(Path::new(folder))?.into_iter().collect())
    }

    fn remove(&self, path: &str) -> Result<bool, FileError> {
        (self.check)(path)?;
        match look(path)? {
            Found::File => fs::remove_file(path).map_err(problem).map(|()| true),
            Found::Folder => Err(failed("this is a folder")),
            Found::Nothing => Ok(false),
        }
    }

    fn make_folder(&self, path: &str) -> Result<bool, FileError> {
        match look(path)? {
            Found::Folder => return Ok(false),
            Found::File => return Err(in_the_way()),
            Found::Nothing if path.is_empty() => return Err(FileError::NotFound),
            Found::Nothing => {}
        }
        match fs::create_dir_all(path) {
            Ok(()) => Ok(true),
            Err(error) => Err(match error.kind() {
                io::ErrorKind::AlreadyExists | io::ErrorKind::NotADirectory => in_the_way(),
                _ => problem(error),
            }),
        }
    }
}

/// Why there can be no folder. The file can also be where one of those around it has to be.
pub fn in_the_way() -> FileError {
    failed("there is a file in the way")
}

/// Any other reason.
pub fn failed(why: &str) -> FileError {
    FileError::Failed(why.to_string())
}

/// What an error of the system means to a program.
pub fn problem(error: io::Error) -> FileError {
    match error.kind() {
        // The second one is for `notes.txt/more`.
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => FileError::NotFound,
        io::ErrorKind::PermissionDenied => FileError::NotAllowed,
        _ => FileError::Failed(error.to_string()),
    }
}

/// Opening a pipe can take forever, so this has to be known before.
pub fn look(path: impl AsRef<Path>) -> Result<Found, FileError> {
    match fs::metadata(path) {
        Ok(about) => kind(about.file_type()),
        Err(error) => match problem(error) {
            FileError::NotFound => Ok(Found::Nothing),
            other => Err(other),
        },
    }
}

/// Fails if it is neither a file nor a folder.
pub fn kind(of: fs::FileType) -> Result<Found, FileError> {
    if of.is_file() {
        Ok(Found::File)
    } else if of.is_dir() {
        Ok(Found::Folder)
    } else {
        Err(failed("this is not a normal file"))
    }
}

/// Fails unless there is a file to read.
pub fn existing(found: Found) -> Result<(), FileError> {
    match found {
        Found::File => Ok(()),
        Found::Folder => Err(failed("this is a folder")),
        Found::Nothing => Err(FileError::NotFound),
    }
}

/// Fails if there can be no file at `path`.
pub fn writable(found: Found, path: &str) -> Result<(), FileError> {
    match found {
        Found::Nothing if ends_with_name(Path::new(path)) => Ok(()),
        _ => existing(found),
    }
}

/// Fails unless there is a folder.
pub fn is_folder(found: Found) -> Result<(), FileError> {
    match found {
        Found::File => Err(failed("this is not a folder")),
        Found::Folder => Ok(()),
        Found::Nothing => Err(FileError::NotFound),
    }
}

/// False for paths such as `notes/` or `..`, which can only be folders.
pub fn ends_with_name(path: &Path) -> bool {
    // What is not text does not matter for this.
    let path = path.to_string_lossy();
    let name = path.rsplit(is_separator).next().unwrap_or_default();
    !["", ".", ".."].contains(&name)
}

/// The first `max + 1` bytes of a file.
pub fn read(path: &Path, max: usize) -> Result<Vec<u8>, FileError> {
    let file = fs::File::open(path).map_err(problem)?;
    let size = file.metadata().map_err(problem)?.len();
    let size = usize::try_from(size).unwrap_or(usize::MAX);
    let mut bytes = Vec::with_capacity(size.min(max).saturating_add(1));
    // The size can be wrong, as for the files in `/proc`.
    let mut start = file.take((max as u64).saturating_add(1));
    start.read_to_end(&mut bytes).map_err(problem)?;
    Ok(bytes)
}

/// The names of everything in a folder.
pub fn names(folder: &Path) -> Result<BTreeSet<String>, FileError> {
    let entries = fs::read_dir(folder).map_err(problem)?;
    let names = entries.map(|entry| {
        let name = entry.map_err(problem)?.file_name();
        name.into_string().map_err(|_| FileError::NotText)
    });
    names.collect()
}
