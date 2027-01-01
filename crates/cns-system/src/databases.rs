//! The databases of simulated runs: copies that are gone afterwards.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use cns_vm::{Answer, Databases, FileError, Query, Refused, SqlError, Wants};

use crate::disk::{Copied, Original, SimulatedDisk};
use crate::simulated_servers::SimulatedServers;
use crate::sql::failed;
use crate::sqlite::{Asked, Kind, Simulated, Sqlite};
use crate::test_servers::TestServer;

/// How long each call takes, in microseconds.
const DELAY: i64 = 1_000;

/// The databases of one simulated run. Those in files are copies, and those on a server are new ones
/// on a server for tests.
pub struct SimulatedDatabases {
    folder: Rc<TemporaryFolder>,
    disk: Rc<SimulatedDisk>,
    seed: u64,
    /// Only there once the program needs them.
    own: OnceCell<Own>,
    open: RefCell<HashMap<u64, Known>>,
    /// Those that are not in a file. The numbers are for all of them.
    servers: SimulatedServers,
    /// How many numbers there were so far.
    count: Cell<u64>,
    /// How many transactions are over.
    over: Cell<u64>,
}

/// What can be behind a number.
#[derive(Clone)]
enum Known {
    Database(Rc<Open>),
    Transaction(Rc<Transaction>),
}

/// What a run has for itself.
struct Own {
    /// Everything in it can be removed afterwards.
    folder: PathBuf,
    simulated: Simulated,
}

struct Open {
    /// For everything that is not in a transaction.
    database: Sqlite,
    /// For the next transaction. It has another connection, so that the rest does not see what
    /// was changed before the `commit`. There can only be one at a time.
    spare: RefCell<Option<Sqlite>>,
    has_transaction: Cell<bool>,
    path: PathBuf,
    /// Missing for those without a file, as far as the program knows.
    copied: Option<Rc<Copied>>,
    /// Removes the files after the connections are closed.
    _files: Option<OwnFiles>,
}

/// The files of a database that nobody can open again.
pub struct OwnFiles(pub PathBuf);

impl Drop for OwnFiles {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

struct Transaction {
    of: Rc<Open>,
    state: RefCell<State>,
}

enum State {
    /// With the number of rows that it has added, changed or removed.
    Open(Sqlite, Cell<u64>),
    /// There was an error. It was undone, and only gives this error now.
    Failed(SqlError),
    Over,
}

impl Open {
    /// Notes that the real file would be another one now, if this is so.
    fn note_changes(&self, database: &Sqlite, changed: u64) {
        if let Some(copied) = &self.copied
            && !copied.is_changed.get()
            && (changed > 0 || database.has_new_tables())
        {
            copied.is_changed.set(true);
        }
    }
}

impl SimulatedDatabases {
    pub fn new(
        seed: u64,
        disk: &Rc<SimulatedDisk>,
        folder: &Rc<TemporaryFolder>,
        server: Option<&Rc<TestServer>>,
    ) -> Self {
        SimulatedDatabases {
            folder: Rc::clone(folder),
            disk: Rc::clone(disk),
            seed,
            own: OnceCell::new(),
            open: RefCell::default(),
            servers: SimulatedServers::new(seed, server.cloned()),
            count: Cell::new(0),
            over: Cell::new(0),
        }
    }

    /// False if this would have been the same with any other seed, as far as databases can tell.
    pub fn has_used_seed(&self) -> bool {
        let own = self.own.get();
        self.servers.has_used_seed() || own.is_some_and(|own| own.simulated.has_used_seed())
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

    fn find(&self, id: u64) -> Result<Known, SqlError> {
        let known = self.open.borrow().get(&id).cloned();
        known.ok_or_else(|| failed("this database is closed"))
    }

    fn find_transaction(&self, id: u64) -> Result<Rc<Transaction>, SqlError> {
        match self.find(id)? {
            Known::Transaction(transaction) => Ok(transaction),
            Known::Database(_) => Err(failed("this is no transaction")),
        }
    }

    fn new_number(&self) -> u64 {
        let id = self.count.get();
        self.count.set(id + 1);
        id
    }

    /// Ends a transaction, unless it is already over. Whatever was not committed is undone.
    fn end(&self, transaction: &Transaction, state: State) {
        let mut now = transaction.state.borrow_mut();
        if let State::Open(database, _) = std::mem::replace(&mut *now, state) {
            // If it cannot be undone, closing the connection does it.
            if database.roll_back().is_ok() {
                transaction.of.spare.replace(Some(database));
            }
            transaction.of.has_transaction.set(false);
            self.over.set(self.over.get() + 1);
        }
    }
}

pub fn cannot_open(path: &str, why: &str) -> SqlError {
    failed(format!("cannot open `{path}`: {why}"))
}

/// Why there can be no database at a path.
pub fn why_not(error: FileError) -> String {
    match error {
        FileError::NotFound => "there is no such folder".to_string(),
        FileError::NotAllowed => "the system does not allow it".to_string(),
        FileError::NotText => "this is not text".to_string(),
        FileError::Failed(why) => why,
    }
}

pub fn no_folder(error: io::Error) -> SqlError {
    let folder = std::env::temp_dir();
    let folder = folder.display();
    failed(format!(
        "cannot make a temporary folder in {folder}: {error}"
    ))
}

impl Databases for SimulatedDatabases {
    fn open(&self, path: Option<&str>, steps: &[&str], now: i64) -> Result<u64, Refused> {
        let own = self.own()?;
        let id = self.new_number();
        let new = own.folder.join(format!("{id}.db"));
        let (at, copied) = match path {
            None => (new, None),
            Some(path) => {
                let copy = |original: Original| {
                    self.folder.copy(original, &new)?;
                    Ok(new)
                };
                let copied = self.disk.database(path, copy);
                let copied = copied.map_err(|error| cannot_open(path, &why_not(error)))?;
                (copied.at.clone(), Some(copied))
            }
        };
        let files = copied.is_none().then(|| OwnFiles(at.clone()));
        let database =
            Sqlite::open(&at, Kind::Simulated(&own.simulated)).map_err(|error| {
                match (path, error) {
                    (Some(path), SqlError::Failed(why)) => cannot_open(path, &why),
                    (_, error) => error,
                }
            })?;
        if database.catch_up(steps, now)?
            && let Some(copied) = &copied
        {
            copied.is_changed.set(true);
        }
        let open = Rc::new(Open {
            database,
            spare: RefCell::new(None),
            has_transaction: Cell::new(false),
            path: at,
            copied,
            _files: files,
        });
        self.open.borrow_mut().insert(id, Known::Database(open));
        Ok(id)
    }

    fn connect(&self, url: &str, steps: &[&str], now: i64) -> Result<u64, Refused> {
        let id = self.new_number();
        self.servers.connect(id, url, steps, now)?;
        Ok(id)
    }

    fn ask(&self, id: u64, query: &Query, now: i64) -> Result<Answer, Refused> {
        if self.servers.has(id) {
            return self.servers.ask(id, query, now, || self.new_number());
        }
        let transaction = match self.find(id)? {
            Known::Transaction(transaction) => transaction,
            Known::Database(open) => {
                // SQLite would say the same, but only after it has read the query.
                if open.has_transaction.get() && query.wants == Wants::Nothing {
                    return Err(Refused::Busy);
                }
                return match open.database.ask(query, now)? {
                    Asked::Answer(answer) => {
                        open.note_changes(&open.database, answer.changed);
                        Ok(answer)
                    }
                    Asked::NeedsTransaction => {
                        let change = self.begin(id)?;
                        let mut answer = self.ask(change, query, now).inspect_err(|_| {
                            self.close(change);
                        })?;
                        answer.open = Some(change);
                        Ok(answer)
                    }
                };
            }
        };
        let result = match &*transaction.state.borrow() {
            State::Open(database, changed) => {
                let answer = database.ask_within(query, now);
                let more = answer.as_ref().map_or(0, |answer| answer.changed);
                changed.set(changed.get() + more);
                answer
            }
            State::Failed(error) => return Err(error.clone().into()),
            State::Over => return Err(failed("this transaction is over").into()),
        };
        if let Err(Refused::Error(error)) = &result {
            self.end(&transaction, State::Failed(error.clone()));
        }
        result
    }

    fn begin(&self, id: u64) -> Result<u64, Refused> {
        if self.servers.has(id) {
            return self.servers.begin(id, || self.new_number());
        }
        let Known::Database(open) = self.find(id)? else {
            return Err(failed("a transaction cannot start another one").into());
        };
        // Without this, each try would need a new connection.
        if open.has_transaction.get() {
            return Err(Refused::Busy);
        }
        let database = match open.spare.take() {
            Some(database) => database,
            None => Sqlite::open(&open.path, Kind::Simulated(&self.own()?.simulated))?,
        };
        if let Err(refused) = database.begin() {
            open.spare.replace(Some(database));
            return Err(refused);
        }
        open.has_transaction.set(true);
        let transaction = Transaction {
            of: open,
            state: RefCell::new(State::Open(database, Cell::new(0))),
        };
        let id = self.new_number();
        let known = Known::Transaction(Rc::new(transaction));
        self.open.borrow_mut().insert(id, known);
        Ok(id)
    }

    fn commit(&self, id: u64) -> Result<u64, Refused> {
        if self.servers.has(id) {
            return self.servers.commit(id);
        }
        let transaction = self.find_transaction(id)?;
        let result = match &*transaction.state.borrow() {
            State::Open(database, changed) => database.commit().map(|()| {
                transaction.of.note_changes(database, changed.get());
                changed.get()
            }),
            State::Failed(error) => Err(error.clone()),
            State::Over => Err(failed("this transaction is over")),
        };
        self.end(&transaction, State::Over);
        result.map_err(Refused::from)
    }

    fn fail(&self, id: u64, why: SqlError) {
        if self.servers.has(id) {
            return self.servers.fail(id, why);
        }
        if let Ok(transaction) = self.find_transaction(id)
            && matches!(*transaction.state.borrow(), State::Open(..))
        {
            self.end(&transaction, State::Failed(why));
        }
    }

    fn close(&self, id: u64) {
        self.servers.close(id);
        let closed = self.open.borrow_mut().remove(&id);
        if let Some(Known::Transaction(transaction)) = closed {
            self.end(&transaction, State::Over);
        }
    }

    fn count_over(&self) -> u64 {
        self.over.get() + self.servers.count_over()
    }

    fn delay(&self) -> i64 {
        DELAY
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

pub fn with_end(path: &Path, end: &str) -> PathBuf {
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
    // On Windows, the folder for temporary files already belongs to this user alone.
    #[cfg_attr(windows, allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    let folder = loop {
        // Never the same name again: another program could still be removing the last one.
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder = all.join(format!("{PREFIX}{}-{count}", std::process::id()));
        match builder.create(&folder) {
            Ok(()) => break folder,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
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
