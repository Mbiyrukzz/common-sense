//! The databases that programs use. So far, there are only those of simulated runs: copies
//! that are gone afterwards.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use cns_vm::{Answer, Databases, FileError, Query, Refused, SqlError};

use crate::disk::{Copied, Original, SimulatedDisk};
use crate::sql::failed;
use crate::sqlite::{Simulated, Sqlite};

/// The databases of a real run.
pub struct RealDatabases;

const NOT_YET: &str =
    "databases only work in simulated runs so far; start the program with `--now` or `--seed`";

impl Databases for RealDatabases {
    fn open(&self, _: Option<&str>, _: &[&str], _: i64) -> Result<u64, SqlError> {
        Err(failed(NOT_YET))
    }

    fn ask(&self, _: u64, _: &Query, _: i64) -> Result<Answer, Refused> {
        Err(failed(NOT_YET).into())
    }

    fn close(&self, _: u64) {}
}

/// The databases of one simulated run. Those in files are copies.
pub struct SimulatedDatabases {
    folder: Rc<TemporaryFolder>,
    disk: Rc<SimulatedDisk>,
    seed: u64,
    /// Only there once the program needs them.
    own: OnceCell<Own>,
    open: RefCell<HashMap<u64, Rc<Open>>>,
    /// How many there were so far, open or not.
    count: Cell<u64>,
}

/// What a run has for itself.
struct Own {
    /// Everything in it can be removed afterwards.
    folder: PathBuf,
    simulated: Simulated,
}

struct Open {
    database: Sqlite,
    /// Missing for those without a file, as far as the program knows.
    copied: Option<Rc<Copied>>,
}

impl SimulatedDatabases {
    pub fn new(seed: u64, disk: &Rc<SimulatedDisk>, folder: &Rc<TemporaryFolder>) -> Self {
        SimulatedDatabases {
            folder: Rc::clone(folder),
            disk: Rc::clone(disk),
            seed,
            own: OnceCell::new(),
            open: RefCell::default(),
            count: Cell::new(0),
        }
    }

    fn own(&self) -> Result<&Own, SqlError> {
        if let Some(own) = self.own.get() {
            return Ok(own);
        }
        let folder = self.folder.new_path().and_then(|path| {
            fs::create_dir(&path)?;
            Ok(path)
        });
        let own = Own {
            folder: folder.map_err(no_folder)?,
            simulated: Simulated::new(self.seed)?,
        };
        Ok(self.own.get_or_init(|| own))
    }

    fn find(&self, id: u64) -> Option<Rc<Open>> {
        self.open.borrow().get(&id).cloned()
    }
}

fn cannot_open(path: &str, why: &str) -> SqlError {
    failed(format!("cannot open `{path}`: {why}"))
}

fn no_folder(error: io::Error) -> SqlError {
    let folder = std::env::temp_dir();
    let folder = folder.display();
    failed(format!(
        "cannot make a temporary folder in {folder}: {error}"
    ))
}

impl Databases for SimulatedDatabases {
    fn open(&self, path: Option<&str>, steps: &[&str], now: i64) -> Result<u64, SqlError> {
        let own = self.own()?;
        let id = self.count.get();
        self.count.set(id + 1);
        let new = own.folder.join(format!("{id}.db"));
        let (at, copied) = match path {
            None => (new, None),
            Some(path) => {
                let copy = |original: Original| {
                    self.folder.copy(original, &new)?;
                    Ok(new)
                };
                let copied = self.disk.database(path, copy).map_err(|error| {
                    let why = match error {
                        FileError::NotFound => "there is no such folder".to_string(),
                        FileError::NotAllowed => "the system does not allow it".to_string(),
                        FileError::NotText => "this is not text".to_string(),
                        FileError::Failed(why) => why,
                    };
                    cannot_open(path, &why)
                })?;
                (copied.at.clone(), Some(copied))
            }
        };
        let database = Sqlite::open(&at, &own.simulated).map_err(|error| match (path, error) {
            (Some(path), SqlError::Failed(why)) => cannot_open(path, &why),
            (_, error) => error,
        })?;
        if database.catch_up(steps, now)?
            && let Some(copied) = &copied
        {
            copied.is_changed.set(true);
        }
        let open = Rc::new(Open { database, copied });
        self.open.borrow_mut().insert(id, open);
        Ok(id)
    }

    fn ask(&self, id: u64, query: &Query, now: i64) -> Result<Answer, Refused> {
        let Some(open) = self.find(id) else {
            return Err(failed("this database is closed").into());
        };
        let answer = open.database.ask(query, now)?;
        if let Some(copied) = &open.copied
            && !copied.is_changed.get()
            && (answer.changed > 0 || open.database.has_new_tables())
        {
            copied.is_changed.set(true);
        }
        Ok(answer)
    }

    fn close(&self, id: u64) {
        let closed = self.open.borrow_mut().remove(&id);
        // Nobody can open it again.
        if let (Some(Open { copied: None, .. }), Some(own)) = (closed.as_deref(), self.own.get()) {
            drop(closed);
            remove(&own.folder.join(format!("{id}.db")));
        }
    }
}

impl Drop for SimulatedDatabases {
    fn drop(&mut self) {
        self.open.borrow_mut().clear();
        if let Some(own) = self.own.get() {
            // If this fails, the whole folder is still removed at the end.
            let _ = fs::remove_dir_all(&own.folder);
        }
    }
}

/// What a database consists of on the disk. The first one can be all there is.
const ENDS: [&str; 3] = ["", "-wal", "-journal"];

fn with_end(path: &Path, end: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(end);
    path.into()
}

fn remove(database: &Path) {
    for end in ENDS {
        // Most of the time, there is only one of them.
        let _ = fs::remove_file(with_end(database, end));
    }
}

/// Copies a database as it is, without SQLite: that would make new files next to it.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let look = || {
        ENDS.map(|end| {
            let about = fs::metadata(with_end(from, end)).ok()?;
            Some((about.len(), about.modified().ok()))
        })
    };
    undisturbed(look, || {
        for end in ENDS {
            let (from, to) = (with_end(from, end), with_end(to, end));
            match fs::copy(from, &to) {
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound && !end.is_empty() => {
                    // It can be there from the last try.
                    let _ = fs::remove_file(to);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    })
}

/// How often to try to copy a database that others change.
const TRIES: usize = 50;

/// Does something until nothing has changed in the meantime, as far as `look` can tell.
fn undisturbed<T: PartialEq>(
    look: impl Fn() -> T,
    mut run: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    for _ in 0..TRIES {
        let before = look();
        run()?;
        if look() == before {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let why = "another program changes it all the time, so there is no way to copy it";
    Err(io::Error::other(why))
}

/// The names of all temporary folders start with this.
const PREFIX: &str = "cns-databases-";

/// Holds all copies. It is made when something needs it, and removed at the end. As long as it
/// is there, a file in it is locked. So if a program was killed, the next one can tell, and
/// removes what is left.
pub struct TemporaryFolder {
    /// There are more runs, and each has to find the same.
    has_more_runs: bool,
    made: OnceCell<(PathBuf, File)>,
    /// The databases as they were when the first run needed them.
    kept: RefCell<HashMap<PathBuf, PathBuf>>,
    count: Cell<u64>,
}

impl TemporaryFolder {
    pub fn new(has_more_runs: bool) -> Self {
        TemporaryFolder {
            has_more_runs,
            made: OnceCell::new(),
            kept: RefCell::default(),
            count: Cell::new(0),
        }
    }

    /// A path in the folder at which there is nothing yet.
    pub fn new_path(&self) -> io::Result<PathBuf> {
        let (folder, _) = match self.made.get() {
            Some(made) => made,
            None => {
                let made = make_folder(&std::env::temp_dir())?;
                self.made.get_or_init(|| made)
            }
        };
        let count = self.count.get();
        self.count.set(count + 1);
        Ok(folder.join(count.to_string()))
    }

    fn copy(&self, original: Original, to: &Path) -> io::Result<()> {
        let from = match original {
            Original::Missing => return Ok(()),
            Original::Bytes(bytes) => return fs::write(to, bytes),
            Original::File(from) => from,
        };
        if !self.has_more_runs {
            return copy(from, to);
        }
        let known = self.kept.borrow().get(from).cloned();
        let kept = match known {
            Some(kept) => kept,
            None => {
                let kept = self.new_path()?;
                copy(from, &kept)?;
                self.kept.borrow_mut().insert(from.to_owned(), kept.clone());
                kept
            }
        };
        copy(&kept, to)
    }
}

impl Drop for TemporaryFolder {
    fn drop(&mut self) {
        if let Some((folder, lock)) = self.made.take() {
            // Some systems do not remove open files.
            drop(lock);
            let _ = fs::remove_dir_all(folder);
        }
    }
}

/// Makes a folder that only this user can look into.
fn make_folder(all: &Path) -> io::Result<(PathBuf, File)> {
    remove_old(all);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    let mut count = 0;
    let folder = loop {
        let folder = all.join(format!("{PREFIX}{}-{count}", std::process::id()));
        match builder.create(&folder) {
            Ok(()) => break folder,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => count += 1,
            Err(error) => return Err(error),
        }
    };
    // If there is a `lock`, it was locked from the beginning.
    let not_locked = folder.join("new");
    let lock = File::create_new(&not_locked)?;
    lock.try_lock()?;
    fs::rename(not_locked, folder.join("lock"))?;
    Ok((folder, lock))
}

/// Removes the folders of programs that were killed.
fn remove_old(all: &Path) {
    let Ok(entries) = fs::read_dir(all) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(PREFIX) {
            continue;
        }
        let path = entry.path().join("lock");
        // Opening a pipe could take forever.
        if !fs::symlink_metadata(&path).is_ok_and(|about| about.is_file()) {
            continue;
        }
        if File::open(&path).is_ok_and(|lock| lock.try_lock().is_ok()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copying_starts_again_after_a_change() {
        // How many changes there still are, and how often it was copied.
        let with = |changes: usize| {
            let (left, copies) = (Cell::new(changes), Cell::new(0));
            let result = undisturbed(
                || left.get(),
                || {
                    copies.set(copies.get() + 1);
                    left.set(left.get().saturating_sub(1));
                    Ok(())
                },
            );
            (result.map_err(|error| error.to_string()), copies.get())
        };
        assert_eq!(with(0), (Ok(()), 1));
        assert_eq!(with(3), (Ok(()), 4));
        let (result, copies) = with(usize::MAX);
        assert!(result.unwrap_err().starts_with("another program changes"));
        assert_eq!(copies, TRIES);
    }

    #[test]
    fn all_runs_start_with_the_same_file() {
        let folder = TemporaryFolder::new(true);
        let original = folder.new_path().unwrap();
        let copies = ["before", "after"].map(|text| {
            fs::write(&original, text).unwrap();
            let copy = folder.new_path().unwrap();
            folder.copy(Original::File(&original), &copy).unwrap();
            fs::read_to_string(copy).unwrap()
        });
        assert_eq!(copies, ["before", "before"]);
    }
}
