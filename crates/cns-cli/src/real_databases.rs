//! The databases of a real run.
//!
//! Each file that the program has open has a thread that changes it, up to four that read it, and
//! one that waits for the disk. A commit only writes to the log of SQLite, so the next one can
//! follow at once. The program is told about it after the next sync of the log, which counts for
//! all that were written before.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use cns_system::files::database_file;
use cns_vm::{Answer, Databases, Done, Event, FileError, Query, Refused, SqlError, Value, Wants};

use crate::databases::{OwnFiles, TemporaryFolder, cannot_open, why_not, with_end};
use crate::sql::failed;
use crate::sqlite::{Asked, Kind, Sqlite};

/// How many queries that only read can run at once in the same database.
const READERS: usize = 4;

/// How long to wait before looking again whether another program is done with a database.
const PAUSES: [Duration; 2] = [Duration::from_millis(1), Duration::from_millis(20)];

/// How long the log can get before queries that change something wait for those that read, and
/// how long they do that. SQLite only starts again at its beginning when nobody reads. If there
/// is always somebody, it would get longer and longer. For a log that is longer, they also wait
/// longer, but never as long as it takes until others give up.
const LONG_LOG: u64 = 64 << 20;
const PATIENCE: Duration = Duration::from_secs(1);

/// A call that a thread carries out. Either it starts, or the program gives up before that.
/// Whoever comes first decides, so both sides know which it was.
pub struct Call {
    id: u64,
    state: AtomicU8,
}

const WAITS: u8 = 0;
const RUNS: u8 = 1;
const GONE: u8 = 2;

impl Call {
    fn new(id: u64, state: u8) -> Arc<Self> {
        let state = AtomicU8::new(state);
        Arc::new(Call { id, state })
    }

    fn change(&self, from: u8, to: u8) -> bool {
        let changed = self
            .state
            .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire);
        changed.is_ok()
    }

    fn start(&self) -> bool {
        self.change(WAITS, RUNS)
    }

    /// Another thread has to do it.
    fn wait_again(&self) -> bool {
        self.change(RUNS, WAITS)
    }

    fn give_up(&self) -> bool {
        self.change(WAITS, GONE)
    }

    fn forget(&self) {
        self.state.store(GONE, Ordering::Release);
    }

    /// Whether nobody wants to know what comes of it.
    pub fn is_gone(&self) -> bool {
        self.state.load(Ordering::Acquire) == GONE
    }
}

/// Things for threads that wait for them.
struct Line<T> {
    state: Mutex<LineState<T>>,
    changed: Condvar,
}

struct LineState<T> {
    all: VecDeque<T>,
    /// How many threads wait.
    idle: usize,
    is_closed: bool,
}

impl<T> Line<T> {
    fn new() -> Self {
        let state = LineState {
            all: VecDeque::new(),
            idle: 0,
            is_closed: false,
        };
        Line {
            state: Mutex::new(state),
            changed: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, LineState<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Gives false if all threads have something else to do.
    fn push(&self, value: T) -> bool {
        let mut state = self.state();
        state.all.push_back(value);
        self.changed.notify_one();
        state.all.len() <= state.idle
    }

    /// Waits until `take` gives something. Gives nothing once the line is closed, whatever is
    /// left in it.
    fn wait<R>(&self, take: impl Fn(&mut VecDeque<T>) -> Option<R>) -> Option<R> {
        let mut state = self.state();
        state.idle += 1;
        let found = loop {
            if state.is_closed {
                break None;
            }
            if let Some(found) = take(&mut state.all) {
                break Some(found);
            }
            let woken = self.changed.wait(state);
            state = woken.unwrap_or_else(PoisonError::into_inner);
        };
        state.idle -= 1;
        found
    }

    fn next(&self) -> Option<T> {
        self.wait(VecDeque::pop_front)
    }

    fn take_all(&self) -> Option<VecDeque<T>> {
        self.wait(|all| (!all.is_empty()).then(|| std::mem::take(all)))
    }

    fn close(&self) {
        self.state().is_closed = true;
        self.changed.notify_all();
    }

    fn is_closed(&self) -> bool {
        self.state().is_closed
    }
}

/// Something to do for the threads.
struct Job {
    call: Arc<Call>,
    what: What,
}

enum What {
    /// The program opens the database, which it calls like this. These steps lead to its tables.
    Open(Option<String>, Vec<String>),
    Ask(Question),
    Begin,
}

/// Something to do in a transaction.
struct Step {
    call: Arc<Call>,
    /// Without a query, it is the `commit`.
    what: Option<Question>,
}

/// A query on its way to a thread.
struct Question {
    wants: Wants,
    texts: Vec<String>,
    values: Vec<Value>,
    room: usize,
    max_text: usize,
    steps: u64,
}

impl Question {
    fn new(query: &Query) -> Self {
        Question {
            wants: query.wants,
            texts: query.texts.iter().map(|text| text.to_string()).collect(),
            values: query.values.to_vec(),
            room: query.room,
            max_text: query.max_text,
            steps: query.steps,
        }
    }

    fn query(&self) -> Query<'_> {
        Query {
            wants: self.wants,
            texts: self.texts.iter().map(String::as_str).collect(),
            values: &self.values,
            room: self.room,
            max_text: self.max_text,
            steps: self.steps,
        }
    }
}

/// What a thread has to say. If nobody wants it, dropping it undoes the transaction in it.
enum Reply {
    Open,
    Begun(Sender<Step>),
    Committed(u64),
    /// With a transaction if the query has changed something.
    Answered(Answer, Option<Sender<Step>>),
}

type Told = (u64, Result<Reply, Refused>);

/// Something that the program can only know once the disk has it.
struct Written {
    call: Arc<Call>,
    reply: Reply,
    /// How many commits it can be about.
    needs: u64,
}

/// What the threads of a database share.
struct Shared {
    path: PathBuf,
    /// False if nobody needs the file after this run.
    is_kept: bool,
    changes: Line<Job>,
    reads: Line<Job>,
    written: Line<Written>,
    /// How many commits have begun to be written, have been written, and are on the disk. Others
    /// can see one of them a moment before it counts as written.
    begun: AtomicU64,
    done: AtomicU64,
    synced: AtomicU64,
    /// Why nothing can be trusted any more.
    broken: OnceLock<String>,
    to_program: Sender<Told>,
    events: Sender<Event>,
    readers: Mutex<Vec<JoinHandle<()>>>,
}

impl Shared {
    fn new(path: PathBuf, is_kept: bool, to_program: Sender<Told>, events: Sender<Event>) -> Self {
        Shared {
            path,
            is_kept,
            changes: Line::new(),
            reads: Line::new(),
            written: Line::new(),
            begun: AtomicU64::new(0),
            done: AtomicU64::new(0),
            synced: AtomicU64::new(0),
            broken: OnceLock::new(),
            to_program,
            events,
            readers: Mutex::default(),
        }
    }

    fn readers(&self) -> MutexGuard<'_, Vec<JoinHandle<()>>> {
        self.readers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, call: &Call, result: Result<Reply, Refused>) {
        if !call.is_gone() {
            // The program can be about to end.
            let _ = self.to_program.send((call.id, result));
            let _ = self.events.send(Event::Elsewhere);
        }
    }

    /// Tells the program something once everything that it can be about is on the disk.
    fn tell_when_safe(&self, call: Arc<Call>, reply: Reply) {
        let needs = self.begun.load(Ordering::SeqCst);
        if !self.is_kept || self.synced.load(Ordering::SeqCst) >= needs {
            self.tell(&call, Ok(reply));
        } else {
            self.written.push(Written { call, reply, needs });
        }
    }

    fn why_broken(&self) -> Option<Refused> {
        let why = self.broken.get()?;
        let why = format!("this database cannot be used any more, as the disk had an error: {why}");
        Some(failed(why).into())
    }

    /// Opens a connection. Another program can be in the way, which takes until it is done or
    /// `give_up` says so.
    fn connect(&self, give_up: impl Fn() -> bool) -> Result<Sqlite, SqlError> {
        let mut pauses = Pauses::default();
        loop {
            let kind = match self.is_kept {
                true => Kind::File,
                false => Kind::Memory,
            };
            match Sqlite::open(&self.path, kind) {
                Err(SqlError::Again(_)) if !give_up() => pauses.wait(),
                result => return result,
            }
        }
    }

    fn close(&self) {
        self.changes.close();
        self.reads.close();
        self.written.close();
    }
}

/// The pauses get longer, but only up to a point.
#[derive(Default)]
struct Pauses(u32);

impl Pauses {
    fn wait(&mut self) {
        let [first, last] = PAUSES;
        std::thread::sleep((first * 2_u32.saturating_pow(self.0)).min(last));
        self.0 += 1;
    }
}

/// Starts a thread. If it fails, so does the program, which could wait for it forever.
fn start(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    let named = std::thread::Builder::new().name(name.to_string());
    named.spawn(move || {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err() {
            std::process::abort();
        }
    })
}

/// The only one that changes a database. So a transaction does not have to wait for others of
/// the same program, except in the line.
struct Changer {
    shared: Arc<Shared>,
    database: Sqlite,
    log: PathBuf,
    /// How long the log can get before the next try to empty it.
    longest_log: Cell<u64>,
}

impl Changer {
    fn new(shared: &Arc<Shared>, database: Sqlite) -> Self {
        Changer {
            shared: Arc::clone(shared),
            database,
            log: with_end(&shared.path, "-wal"),
            longest_log: Cell::new(LONG_LOG),
        }
    }

    fn run(shared: &Arc<Shared>) {
        let opened = shared
            .connect(|| shared.changes.is_closed())
            .and_then(|database| {
                let syncer = Syncer::start(shared).map_err(|error| failed(error.to_string()))?;
                Ok((database, syncer))
            });
        match opened {
            Ok((database, syncer)) => {
                let changer = Changer::new(shared, database);
                changer.work();
                let readers = std::mem::take(&mut *changer.shared.readers());
                for thread in readers.into_iter().chain(syncer) {
                    let _ = thread.join();
                }
                // Only the last connection removes the log. If two were closed at once, none of
                // them would be the last.
                drop(changer);
            }
            Err(error) => {
                while let Some(job) = shared.changes.next() {
                    if job.call.start() {
                        let error = in_open(&job.what, error.clone());
                        shared.tell(&job.call, Err(error.into()));
                    }
                }
            }
        }
    }

    fn work(&self) {
        let shared = &*self.shared;
        while let Some(Job { call, what }) = shared.changes.next() {
            if let Some(why) = shared.why_broken() {
                if call.start() {
                    shared.tell(&call, Err(why));
                }
                continue;
            }
            self.database.watch(&call);
            if let What::Open(_, steps) = &what {
                let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
                match self.catch_up(&call, &steps) {
                    Ok(()) => shared.tell_when_safe(call, Reply::Open),
                    Err(error) => shared.tell(&call, Err(error)),
                }
                continue;
            }
            if !self.begin(&call) {
                continue;
            }
            let What::Ask(question) = what else {
                let (steps, to_do) = mpsc::channel();
                shared.tell(&call, Ok(Reply::Begun(steps)));
                self.transaction(&to_do, 0);
                continue;
            };
            match self.database.ask_within(&question.query(), 0) {
                Ok(answer) if question.wants == Wants::Nothing => {
                    self.commit(call, Reply::Answered(answer, None));
                }
                // It only stays if the program can read the rows.
                Ok(answer) => {
                    let (changed, (steps, to_do)) = (answer.changed, mpsc::channel());
                    shared.tell(&call, Ok(Reply::Answered(answer, Some(steps))));
                    self.transaction(&to_do, changed);
                }
                Err(error) => self.undo(&call, error),
            }
        }
    }

    /// Carries out the steps that the database has not had. Another program can be in the way.
    fn catch_up(&self, call: &Call, steps: &[&str]) -> Result<(), Refused> {
        let mut pauses = Pauses::default();
        self.shared.begun.fetch_add(1, Ordering::SeqCst);
        let result = loop {
            match self.database.catch_up(steps, 0) {
                Err(Refused::Busy | Refused::Error(SqlError::Again(_)))
                    if !call.is_gone() && !self.shared.changes.is_closed() =>
                {
                    pauses.wait();
                }
                result => break result,
            }
        };
        self.shared.done.fetch_add(1, Ordering::SeqCst);
        result.map(|_| ())
    }

    /// Waits until no other program changes the database. Gives false if the call is over.
    fn begin(&self, call: &Call) -> bool {
        let mut pauses = Pauses::default();
        loop {
            match self.database.begin() {
                Ok(()) if call.start() => return true,
                Ok(()) => {
                    self.roll_back();
                    return false;
                }
                Err(Refused::Busy) if call.is_gone() || self.shared.changes.is_closed() => {
                    return false;
                }
                Err(Refused::Busy) => pauses.wait(),
                Err(error) => {
                    if call.start() {
                        self.shared.tell(call, Err(error));
                    }
                    return false;
                }
            }
        }
    }

    /// Does what the program says until the transaction is over. It has already changed some
    /// rows.
    fn transaction(&self, to_do: &Receiver<Step>, mut changed: u64) {
        while let Ok(Step { call, what }) = to_do.recv() {
            self.database.watch(&call);
            let Some(question) = what else {
                return self.commit(call, Reply::Committed(changed));
            };
            match self.database.ask_within(&question.query(), 0) {
                Ok(answer) => {
                    changed += answer.changed;
                    self.shared.tell(&call, Ok(Reply::Answered(answer, None)));
                }
                Err(error) => return self.undo(&call, error),
            }
        }
        // The program has no use for it any more.
        self.roll_back();
    }

    fn commit(&self, call: Arc<Call>, reply: Reply) {
        let shared = &self.shared;
        // One that has only read something can still have read what is not on the disk yet.
        let count = u64::from(self.database.has_written());
        shared.begun.fetch_add(count, Ordering::SeqCst);
        let result = self.database.commit();
        shared.done.fetch_add(count, Ordering::SeqCst);
        match result {
            Ok(()) => shared.tell_when_safe(call, reply),
            Err(error) => self.undo(&call, error.into()),
        }
        self.look_at_log();
    }

    /// Empties the log if it is too long.
    fn look_at_log(&self) {
        let length = fs::metadata(&self.log).map_or(0, |about| about.len());
        if length > self.longest_log.get() {
            let times = (length / LONG_LOG).min(4) as u32;
            let is_empty = self.database.empty_log(PATIENCE * times);
            // Queries that take longer than that must not hold up each commit.
            let next = if is_empty { LONG_LOG } else { length * 2 };
            self.longest_log.set(next);
        }
    }

    fn undo(&self, call: &Call, error: Refused) {
        self.roll_back();
        self.shared.tell(call, Err(error));
    }

    fn roll_back(&self) {
        // Without this, the next one would become a part of it.
        if let Err(error) = self.database.roll_back() {
            let _ = self.shared.broken.set(format!("{error:?}"));
        }
    }
}

/// Runs queries that only read.
fn read(shared: &Arc<Shared>) {
    let mut connection = None;
    while let Some(Job { call, what }) = shared.reads.next() {
        let What::Ask(question) = &what else { continue };
        if !call.start() {
            continue;
        }
        if let Some(why) = shared.why_broken() {
            shared.tell(&call, Err(why));
            continue;
        }
        let is_over = || call.is_gone() || shared.reads.is_closed();
        let database = match connection.take() {
            Some(database) => Ok(database),
            None => shared.connect(is_over),
        };
        let database = match database {
            Ok(database) => connection.insert(database),
            Err(error) => {
                shared.tell(&call, Err(error.into()));
                continue;
            }
        };
        database.watch(&call);
        let mut pauses = Pauses::default();
        let result = loop {
            match database.ask(&question.query(), 0) {
                // Another program is just repairing or closing it.
                Err(Refused::Busy | Refused::Error(SqlError::Again(_))) if !is_over() => {
                    pauses.wait();
                }
                result => break result,
            }
        };
        match result {
            Ok(Asked::Answer(answer)) => {
                shared.tell_when_safe(call, Reply::Answered(answer, None));
            }
            Ok(Asked::NeedsTransaction) => {
                if call.wait_again() {
                    shared.changes.push(Job { call, what });
                }
            }
            Err(error) => shared.tell(&call, Err(error)),
        }
    }
}

/// Waits for the disk.
struct Syncer {
    shared: Arc<Shared>,
    log: File,
}

impl Syncer {
    /// Opens the log, which is there as long as somebody has the database open. The first sync is
    /// for what a program has left that was killed: others see it, but it can still get lost.
    fn start(shared: &Arc<Shared>) -> io::Result<Option<JoinHandle<()>>> {
        if !shared.is_kept {
            return Ok(None);
        }
        let log = File::open(with_end(&shared.path, "-wal"))?;
        log.sync_data()?;
        sync_folder(&shared.path)?;
        let shared = Arc::clone(shared);
        let syncer = Syncer { shared, log };
        let sync = move || syncer.run(File::sync_data);
        start("database sync", sync).map(Some)
    }

    fn run(self, sync: impl Fn(&File) -> io::Result<()>) {
        let Syncer { shared, log } = self;
        while let Some(all) = shared.written.take_all() {
            // Whatever these are about was written before they came here.
            let most = all.iter().map(|written| written.needs).max();
            if most > Some(shared.synced.load(Ordering::SeqCst)) && shared.broken.get().is_none() {
                let done = shared.done.load(Ordering::SeqCst);
                match sync(&log) {
                    Ok(()) => shared.synced.store(done, Ordering::SeqCst),
                    // The system can forget what it could not write, and say that the next sync
                    // went well.
                    Err(error) => {
                        let _ = shared.broken.set(error.to_string());
                    }
                }
            }
            for Written { call, reply, .. } in all {
                let result = match shared.broken.get() {
                    None => Ok(reply),
                    Some(why) => {
                        let why = format!("the disk had an error: {why}");
                        Err(SqlError::NoAnswer(why).into())
                    }
                };
                shared.tell(&call, result);
            }
        }
    }
}

/// Makes sure that a new file is still in its folder after the power has failed.
fn sync_folder(path: &Path) -> io::Result<()> {
    match path.parent() {
        // Other systems cannot open a folder.
        Some(folder) if cfg!(unix) => File::open(folder)?.sync_all(),
        _ => Ok(()),
    }
}

/// What to say if a database cannot be opened.
fn in_open(what: &What, error: SqlError) -> SqlError {
    match (what, error) {
        (What::Open(Some(path), _), SqlError::Failed(why)) => cannot_open(path, &why),
        (_, error) => error,
    }
}

/// A database that the program has open, or is about to open.
struct Store {
    shared: Arc<Shared>,
    file: Option<FileId>,
    /// The one that changes it. It waits for the others at the end.
    thread: Option<JoinHandle<()>>,
    files: Rc<OpenFiles>,
    own: Option<OwnFiles>,
}

impl Store {
    fn read(&self, job: Job) -> Result<(), SqlError> {
        let has_idle = self.shared.reads.push(job);
        let mut readers = self.shared.readers();
        if has_idle || readers.len() == READERS {
            return Ok(());
        }
        let shared = Arc::clone(&self.shared);
        match start("database reader", move || read(&shared)) {
            Ok(thread) => {
                readers.push(thread);
                Ok(())
            }
            // The others do it when they have time.
            Err(_) if !readers.is_empty() => Ok(()),
            Err(error) => Err(no_thread(&error)),
        }
    }
}

fn no_thread(error: &io::Error) -> SqlError {
    failed(format!("cannot start a thread for the database: {error}"))
}

impl Drop for Store {
    fn drop(&mut self) {
        self.shared.close();
        self.files.closing.borrow_mut().push(Closing {
            path: self.shared.path.clone(),
            file: self.file,
            thread: self.thread.take(),
            _own: self.own.take(),
        });
    }
}

/// Which file it is, whatever its name is.
type FileId = (u64, u64);

#[cfg(unix)]
fn file_id(about: &Metadata) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    Some((about.dev(), about.ino()))
}

#[cfg(not(unix))]
fn file_id(_: &Metadata) -> Option<FileId> {
    None
}

/// The files that the program has open as a database.
///
/// It must not open them in another way, not even to read them: on most systems, closing a file
/// also ends the locks that SQLite has on it. Then another program could change the database at
/// the same time, and destroy it.
#[derive(Default)]
pub struct OpenFiles {
    open: RefCell<Vec<Weak<Store>>>,
    /// Those that are about to be closed.
    closing: RefCell<Vec<Closing>>,
}

struct Closing {
    path: PathBuf,
    file: Option<FileId>,
    thread: Option<JoinHandle<()>>,
    /// Goes last, as some systems do not remove open files.
    _own: Option<OwnFiles>,
}

impl Closing {
    fn finish(self) {
        if let Some(thread) = self.thread {
            let _ = thread.join();
        }
    }
}

/// Where a path leads.
struct Place {
    path: PathBuf,
    file: Option<FileId>,
}

/// Whether SQLite can use the file at `path` while the database is open.
pub fn belongs_to(path: &Path, database: &Path) -> bool {
    let mut ends = ["", "-wal", "-shm", "-journal"].iter();
    ends.any(|end| path == with_end(database, end))
}

impl Place {
    /// Gives nothing if there is nothing, and no folder where it could be.
    fn new(path: &str) -> Option<Self> {
        let path = Path::new(path);
        let full = || {
            let folder = path.parent().filter(|folder| *folder != Path::new(""));
            let folder = folder.unwrap_or(Path::new(".")).canonicalize().ok()?;
            Some(folder.join(path.file_name()?))
        };
        Some(Place {
            path: path.canonicalize().ok().or_else(full)?,
            file: fs::metadata(path).ok().and_then(|about| file_id(&about)),
        })
    }

    /// Whether this is the database at `path`, or one of the files that SQLite has next to it.
    fn belongs_to(&self, path: &Path, file: Option<FileId>) -> bool {
        self.is_same(path, file) || belongs_to(&self.path, path)
    }

    fn is_same(&self, path: &Path, file: Option<FileId>) -> bool {
        self.path == path || self.file.is_some() && self.file == file
    }
}

impl OpenFiles {
    /// Whether this is a database that the program has open. If it was just closed, this waits
    /// until nothing uses it any more.
    pub fn has(&self, path: &str) -> bool {
        self.tidy();
        if self.open.borrow().is_empty() && self.closing.borrow().is_empty() {
            return false;
        }
        let Some(place) = Place::new(path) else {
            return false;
        };
        self.finish(|closing| place.belongs_to(&closing.path, closing.file));
        let open = self.open.borrow();
        let mut open = open.iter().filter_map(Weak::upgrade);
        open.any(|store| place.belongs_to(&store.shared.path, store.file))
    }

    fn find(&self, place: &Place) -> Option<Rc<Store>> {
        let open = self.open.borrow();
        let mut open = open.iter().filter_map(Weak::upgrade);
        open.find(|store| place.is_same(&store.shared.path, store.file))
    }

    /// Waits for those of them that are about to be closed.
    fn finish(&self, which: impl Fn(&Closing) -> bool) {
        let mut closing = self.closing.borrow_mut();
        let found: Vec<Closing> = closing.extract_if(.., |closing| which(closing)).collect();
        drop(closing);
        found.into_iter().for_each(Closing::finish);
    }

    fn tidy(&self) {
        self.open
            .borrow_mut()
            .retain(|store| store.strong_count() > 0);
        self.finish(|closing| closing.thread.as_ref().is_none_or(JoinHandle::is_finished));
    }
}

/// The databases of a real run.
pub struct RealDatabases {
    folder: TemporaryFolder,
    files: Rc<OpenFiles>,
    open: RefCell<HashMap<u64, Known>>,
    calls: RefCell<HashMap<u64, Waiting>>,
    /// How many numbers there were so far.
    count: Cell<u64>,
    answers: Receiver<Told>,
    to_program: Sender<Told>,
    events: Sender<Event>,
}

/// What can be behind a number.
enum Known {
    Database(Rc<Store>),
    /// It keeps the database open.
    Transaction(State, Rc<Store>),
}

enum State {
    Open(Sender<Step>),
    /// There was an error. It was undone, and only gives this error now.
    Failed(SqlError),
}

/// A call that the program waits for.
struct Waiting {
    call: Arc<Call>,
    store: Rc<Store>,
    /// The transaction to which it belongs.
    transaction: Option<u64>,
}

impl RealDatabases {
    /// `events` gets something each time that `poll` has something.
    pub fn new(files: Rc<OpenFiles>, events: Sender<Event>) -> Self {
        let (to_program, answers) = mpsc::channel();
        RealDatabases {
            folder: TemporaryFolder::new(false),
            files,
            open: RefCell::default(),
            calls: RefCell::default(),
            count: Cell::new(0),
            answers,
            to_program,
            events,
        }
    }

    fn new_number(&self) -> u64 {
        let id = self.count.get();
        self.count.set(id + 1);
        id
    }

    /// Notes that the program waits for a call, and gives it to `order`.
    fn later<T>(
        &self,
        store: &Rc<Store>,
        transaction: Option<u64>,
        order: impl FnOnce(Arc<Call>) -> Result<(), SqlError>,
    ) -> Result<T, Refused> {
        let id = self.new_number();
        // Nobody else can be in the way of what happens in a transaction.
        let state = if transaction.is_some() { RUNS } else { WAITS };
        let call = Call::new(id, state);
        order(Arc::clone(&call))?;
        let waiting = Waiting {
            call,
            store: Rc::clone(store),
            transaction,
        };
        self.calls.borrow_mut().insert(id, waiting);
        Err(Refused::Later(id))
    }

    fn store(&self, path: PathBuf, own: Option<OwnFiles>) -> Result<Rc<Store>, SqlError> {
        let file = fs::metadata(&path).ok().and_then(|about| file_id(&about));
        let (to_program, events) = (self.to_program.clone(), self.events.clone());
        let shared = Arc::new(Shared::new(path, own.is_none(), to_program, events));
        let for_thread = Arc::clone(&shared);
        let thread = start("database", move || Changer::run(&for_thread));
        let store = Rc::new(Store {
            shared,
            file,
            thread: Some(thread.map_err(|error| no_thread(&error))?),
            files: Rc::clone(&self.files),
            own,
        });
        self.files.open.borrow_mut().push(Rc::downgrade(&store));
        Ok(store)
    }

    /// What stands for this file. The program can have it open already.
    fn store_for(&self, path: &str) -> Result<Rc<Store>, SqlError> {
        self.files.tidy();
        if let Some(place) = Place::new(path) {
            let is_it = |closing: &Closing| place.is_same(&closing.path, closing.file);
            self.files.finish(is_it);
            if let Some(store) = self.files.find(&place) {
                return Ok(store);
            }
            // It would destroy what belongs to another one.
            if self.files.has(path) {
                return Err(cannot_open(path, &why_not(is_database())));
            }
        }
        let at = database_file(path);
        let at = at.map_err(|error| cannot_open(path, &why_not(error)))?;
        self.store(at, None)
    }

    fn known(&self, id: u64, known: Known) -> u64 {
        self.open.borrow_mut().insert(id, known);
        id
    }

    /// What the program gets to know of a reply.
    fn done(&self, reply: Reply, store: &Rc<Store>) -> Done {
        let new = |known| self.known(self.new_number(), known);
        let begun = |steps| new(Known::Transaction(State::Open(steps), Rc::clone(store)));
        match reply {
            Reply::Open => Done::Opened(new(Known::Database(Rc::clone(store)))),
            Reply::Begun(steps) => Done::Opened(begun(steps)),
            Reply::Committed(changed) => Done::Committed(changed),
            Reply::Answered(mut answer, steps) => {
                answer.open = steps.map(begun);
                Done::Answered(answer)
            }
        }
    }

    /// Does something in a transaction.
    fn step<T>(
        &self,
        id: u64,
        steps: &Sender<Step>,
        store: &Rc<Store>,
        what: Option<Question>,
    ) -> Result<T, Refused> {
        self.later(store, Some(id), |call| {
            let sent = steps.send(Step { call, what });
            // The thread has ended it if a query was stopped.
            sent.map_err(|_| failed("this transaction is over"))
        })
    }
}

fn closed() -> Refused {
    failed("this database is closed").into()
}

impl Databases for RealDatabases {
    fn open(&self, path: Option<&str>, steps: &[&str], _: i64) -> Result<u64, Refused> {
        let store = match path {
            Some(path) => self.store_for(path)?,
            None => {
                self.files.tidy();
                let path = self
                    .folder
                    .new_path()
                    .map_err(crate::databases::no_folder)?;
                self.store(path.clone(), Some(OwnFiles(path)))?
            }
        };
        let steps = steps.iter().map(|step| step.to_string()).collect();
        let what = What::Open(path.map(str::to_string), steps);
        self.later(&store, None, |call| {
            store.shared.changes.push(Job { call, what });
            Ok(())
        })
    }

    fn ask(&self, id: u64, query: &Query, _: i64) -> Result<Answer, Refused> {
        let question = Question::new(query);
        match self.open.borrow().get(&id) {
            None => Err(closed()),
            Some(Known::Transaction(State::Failed(error), _)) => Err(error.clone().into()),
            Some(Known::Transaction(State::Open(steps), store)) => {
                self.step(id, steps, store, Some(question))
            }
            Some(Known::Database(store)) => self.later(store, None, |call| {
                let job = Job {
                    call,
                    what: What::Ask(question),
                };
                if query.wants == Wants::Nothing {
                    store.shared.changes.push(job);
                    return Ok(());
                }
                store.read(job)
            }),
        }
    }

    fn begin(&self, id: u64) -> Result<u64, Refused> {
        match self.open.borrow().get(&id) {
            None => Err(closed()),
            Some(Known::Transaction(..)) => {
                Err(failed("a transaction cannot start another one").into())
            }
            Some(Known::Database(store)) => self.later(store, None, |call| {
                let what = What::Begin;
                store.shared.changes.push(Job { call, what });
                Ok(())
            }),
        }
    }

    fn commit(&self, id: u64) -> Result<u64, Refused> {
        match self.open.borrow().get(&id) {
            None => Err(closed()),
            Some(Known::Database(_)) => Err(failed("this is no transaction").into()),
            Some(Known::Transaction(State::Failed(error), _)) => Err(error.clone().into()),
            Some(Known::Transaction(State::Open(steps), store)) => {
                self.step(id, steps, store, None)
            }
        }
    }

    fn fail(&self, id: u64, why: SqlError) {
        if let Some(Known::Transaction(state @ State::Open(_), _)) =
            self.open.borrow_mut().get_mut(&id)
        {
            *state = State::Failed(why);
        }
    }

    fn close(&self, id: u64) {
        let closed = self.open.borrow_mut().remove(&id);
        drop(closed);
    }

    fn poll(&self) -> Option<(u64, Result<Done, Refused>)> {
        loop {
            let (id, result) = self.answers.try_recv().ok()?;
            let Some(waiting) = self.calls.borrow_mut().remove(&id) else {
                continue;
            };
            if let (Some(transaction), Err(Refused::Error(error))) = (waiting.transaction, &result)
            {
                self.fail(transaction, error.clone());
            }
            return Some((id, result.map(|reply| self.done(reply, &waiting.store))));
        }
    }

    fn give_up(&self, id: u64) -> bool {
        let mut calls = self.calls.borrow_mut();
        let has_given_up = calls.get(&id).is_some_and(|waiting| waiting.call.give_up());
        if has_given_up {
            calls.remove(&id);
        }
        has_given_up
    }

    fn forget(&self, id: u64) {
        let forgotten = self.calls.borrow_mut().remove(&id);
        if let Some(waiting) = forgotten {
            waiting.call.forget();
        }
    }
}

/// Stops whatever still runs, and waits until all databases are closed.
impl Drop for RealDatabases {
    fn drop(&mut self) {
        for waiting in self.calls.take().into_values() {
            waiting.call.forget();
        }
        self.open.take();
        self.files.finish(|_| true);
    }
}

/// What a file is for that is open as a database.
pub fn is_database() -> FileError {
    FileError::Failed("the program has this file open as a database".to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// What a call does. Some of them only count the rows.
    enum Doing {
        Opening,
        Adding(i64),
        Counting,
        Beginning(Option<i64>),
        Changing(Option<i64>, Sender<Step>),
        CommittingRow(i64),
        CommittingCount(usize),
    }

    fn question(wants: Wants, text: &str) -> Question {
        Question {
            wants,
            texts: vec![text.to_string()],
            values: Vec::new(),
            room: 1 << 20,
            max_text: 1_000,
            steps: u64::MAX,
        }
    }

    /// Ends the threads, also if something is wrong.
    struct Closes<'a>(&'a Shared);

    impl Drop for Closes<'_> {
        fn drop(&mut self) {
            self.0.close();
        }
    }

    const CALLS: u64 = 400;

    /// Makes many calls at once. The disk is slow, and only has what there was at the last sync,
    /// as if the power failed after each of them. It breaks after `most_syncs`. Gives how many
    /// calls worked, the errors of the others, and how many syncs there were.
    fn play(most_syncs: usize) -> (u64, Vec<SqlError>, usize) {
        let folder = TemporaryFolder::new(false);
        let (path, copy) = (folder.new_path().unwrap(), folder.new_path().unwrap());
        let ((to_program, told), (events, _events)) = (mpsc::channel(), mpsc::channel());
        let shared = Arc::new(Shared::new(path.clone(), true, to_program, events));
        let database = shared.connect(|| false).unwrap();
        let (on_disk, syncs) = (Mutex::new(None), AtomicUsize::new(0));
        let sync = |_: &File| {
            // What is written before or after the middle of it can be there or not.
            std::thread::sleep(Duration::from_millis(2));
            if syncs.load(Ordering::SeqCst) == most_syncs {
                return Err(io::Error::other("it is broken"));
            }
            syncs.fetch_add(1, Ordering::SeqCst);
            for end in ["", "-wal"] {
                fs::copy(with_end(&path, end), with_end(&copy, end)).unwrap();
            }
            let copy = rusqlite::Connection::open(&copy).unwrap();
            // Without this, there is not even the table yet.
            if let Ok(mut all) = copy.prepare("select n from t") {
                let all = all.query_map((), |row| row.get(0)).unwrap();
                let all: BTreeSet<i64> = all.map(|row| row.unwrap()).collect();
                *on_disk.lock().unwrap() = Some(all);
            }
            std::thread::sleep(Duration::from_millis(2));
            Ok(())
        };
        let log = File::open(with_end(&path, "-wal")).unwrap();
        let changer = Changer::new(&shared, database);
        let syncer = Syncer {
            shared: Arc::clone(&shared),
            log,
        };

        let (mut worked, mut errors) = (0, Vec::new());
        std::thread::scope(|scope| {
            let _closes = Closes(&shared);
            scope.spawn(move || changer.work());
            scope.spawn(|| syncer.run(sync));
            for _ in 0..2 {
                scope.spawn(|| read(&shared));
            }
            let add = |row: i64| format!("insert into t values ({row})");
            let count = "select count(*) from t";
            let is_true = |what: &dyn Fn(&BTreeSet<i64>) -> bool| {
                let on_disk = on_disk.lock().unwrap();
                on_disk.as_ref().is_some_and(what)
            };
            let is_there = |row: i64| is_true(&|all| all.contains(&row));
            let has = |count: usize| is_true(&|all| all.len() >= count);
            let counted = |answer: &Answer| match answer.values[..] {
                [Value::Int(count)] => count as usize,
                _ => panic!("{answer:?}"),
            };
            let (mut id, mut doing) = (0, HashMap::new());
            while id < CALLS || !doing.is_empty() {
                if id < CALLS && doing.len() < 12 && (id != 1 || doing.is_empty()) {
                    let row = id as i64;
                    let ask = |wants, text: &str| What::Ask(question(wants, text));
                    let (line, what, how) = match id % 5 {
                        // The others wait for it, as in a program.
                        0 if id == 0 => {
                            let make = "create table t (n int not null) strict".to_string();
                            (
                                &shared.changes,
                                What::Open(None, vec![make]),
                                Doing::Opening,
                            )
                        }
                        0 | 1 => {
                            let what = ask(Wants::Nothing, &add(row));
                            (&shared.changes, what, Doing::Adding(row))
                        }
                        2 => {
                            let what = ask(Wants::AllRows, &(add(row) + " returning n"));
                            (&shared.reads, what, Doing::Adding(row))
                        }
                        3 => (&shared.reads, ask(Wants::AllRows, count), Doing::Counting),
                        _ => {
                            let row = (row % 2 == 0).then_some(row);
                            (&shared.changes, What::Begin, Doing::Beginning(row))
                        }
                    };
                    let call = Call::new(id, WAITS);
                    line.push(Job { call, what });
                    doing.insert(id, how);
                    id += 1;
                    continue;
                }
                let (which, result) = told.recv_timeout(Duration::from_secs(20)).unwrap();
                let how = doing.remove(&which).unwrap();
                let reply = match result {
                    Ok(reply) => reply,
                    Err(Refused::Error(error)) => {
                        errors.push(error);
                        continue;
                    }
                    Err(other) => panic!("{other:?}"),
                };
                let go_on = |steps: &Sender<Step>, what| {
                    let call = Call::new(which, RUNS);
                    steps.send(Step { call, what }).unwrap();
                };
                let next = match (how, reply) {
                    (Doing::Adding(row), Reply::Answered(_, Some(steps))) => {
                        go_on(&steps, None);
                        Doing::CommittingRow(row)
                    }
                    (Doing::Beginning(row), Reply::Begun(steps)) => {
                        go_on(
                            &steps,
                            Some(match row {
                                Some(row) => question(Wants::Nothing, &add(row)),
                                None => question(Wants::AllRows, count),
                            }),
                        );
                        Doing::Changing(row, steps)
                    }
                    (Doing::Changing(row, steps), Reply::Answered(answer, None)) => {
                        go_on(&steps, None);
                        match row {
                            Some(row) => Doing::CommittingRow(row),
                            None => Doing::CommittingCount(counted(&answer)),
                        }
                    }
                    (how, reply) => {
                        // The program only gets to know what stays.
                        assert!(match (how, reply) {
                            (Doing::Opening, Reply::Open) => has(0),
                            (Doing::Adding(row), Reply::Answered(_, None))
                            | (Doing::CommittingRow(row), Reply::Committed(1)) => is_there(row),
                            (Doing::Counting, Reply::Answered(answer, None)) => {
                                has(counted(&answer))
                            }
                            (Doing::CommittingCount(count), Reply::Committed(0)) => has(count),
                            _ => false,
                        });
                        worked += 1;
                        continue;
                    }
                };
                doing.insert(which, next);
            }
        });
        (worked, errors, syncs.into_inner())
    }

    #[test]
    fn the_program_only_knows_what_is_on_the_disk() {
        let (worked, errors, syncs) = play(usize::MAX);
        assert_eq!((worked, errors), (CALLS, Vec::new()));
        // Many share the same one.
        assert!((10..CALLS as usize / 2).contains(&syncs), "{syncs}");
    }

    #[test]
    fn nothing_works_after_an_error_of_the_disk() {
        let (worked, errors, _) = play(20);
        assert!(worked >= 20 && worked + errors.len() as u64 == CALLS);
        let first = "the disk had an error: it is broken".to_string();
        let last = format!("this database cannot be used any more, as {first}");
        assert_eq!(errors.first(), Some(&SqlError::NoAnswer(first)));
        assert_eq!(errors.last(), Some(&SqlError::Failed(last)));
    }
}
