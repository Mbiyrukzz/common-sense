//! How a program hands calls over to threads that use a database, and what they say.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use cns_vm::{Answer, Event, Query, Refused, SqlError, Value, Wants};

use crate::events::ToProgram;
use crate::sql::failed;

/// A call that a thread carries out. Either it starts, or the program gives up before that.
/// Whoever comes first decides, so both sides know which it was.
pub struct Call {
    id: u64,
    state: AtomicU8,
}

pub const WAITS: u8 = 0;
pub const RUNS: u8 = 1;
const GONE: u8 = 2;

impl Call {
    pub fn new(id: u64, state: u8) -> Arc<Self> {
        let state = AtomicU8::new(state);
        Arc::new(Call { id, state })
    }

    fn change(&self, from: u8, to: u8) -> bool {
        let changed = self
            .state
            .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire);
        changed.is_ok()
    }

    pub fn start(&self) -> bool {
        self.change(WAITS, RUNS)
    }

    /// Another thread has to do it.
    pub fn wait_again(&self) -> bool {
        self.change(RUNS, WAITS)
    }

    pub fn give_up(&self) -> bool {
        self.change(WAITS, GONE)
    }

    pub fn forget(&self) {
        self.state.store(GONE, Ordering::Release);
    }

    /// Whether nobody wants to know what comes of it.
    pub fn is_gone(&self) -> bool {
        self.state.load(Ordering::Acquire) == GONE
    }
}

/// Things for threads that wait for them.
pub struct Line<T> {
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
    pub fn new() -> Self {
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
    pub fn push(&self, value: T) -> bool {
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

    pub fn next(&self) -> Option<T> {
        self.wait(VecDeque::pop_front)
    }

    pub fn take_all(&self) -> Option<VecDeque<T>> {
        self.wait(|all| (!all.is_empty()).then(|| std::mem::take(all)))
    }

    pub fn close(&self) {
        self.state().is_closed = true;
        self.changed.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        self.state().is_closed
    }
}

/// Something to do for the threads.
pub struct Job {
    pub call: Arc<Call>,
    pub what: What,
}

pub enum What {
    /// The program opens the database, which it calls like this. These steps lead to its tables.
    Open(Option<String>, Vec<String>),
    Ask(Question),
    Begin,
}

/// Something to do in a transaction.
pub struct Step {
    pub call: Arc<Call>,
    /// Without a query, it is the `commit`.
    pub what: Option<Question>,
}

/// A query on its way to a thread.
pub struct Question {
    pub wants: Wants,
    pub texts: Vec<String>,
    pub values: Vec<Value>,
    pub room: usize,
    pub max_text: usize,
    pub steps: u64,
}

impl Question {
    pub fn new(query: &Query) -> Self {
        Question {
            wants: query.wants,
            texts: query.texts.iter().map(|text| text.to_string()).collect(),
            values: query.values.to_vec(),
            room: query.room,
            max_text: query.max_text,
            steps: query.steps,
        }
    }

    pub fn query(&self) -> Query<'_> {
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
pub enum Reply {
    Open,
    Begun(Sender<Step>),
    Committed(u64),
    /// With a transaction if the query has changed something.
    Answered(Answer, Option<Sender<Step>>),
}

pub type Told = (u64, Result<Reply, Refused>);

/// How threads tell the program something.
#[derive(Clone)]
pub struct Teller {
    pub to_program: Sender<Told>,
    /// The program waits for this, whatever it is about.
    pub events: ToProgram,
}

impl Teller {
    pub fn tell(&self, call: &Call, result: Result<Reply, Refused>) {
        if !call.is_gone() {
            // The program can be about to end.
            let _ = self.to_program.send((call.id, result));
            self.events.tell(Event::Elsewhere);
        }
    }
}

/// Starts a thread. If it fails, so does the program, which could wait for it forever.
pub fn start(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    let named = std::thread::Builder::new().name(name.to_string());
    named.spawn(move || {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err() {
            std::process::abort();
        }
    })
}

pub fn no_thread(error: &io::Error) -> SqlError {
    failed(format!("cannot start a thread for the database: {error}"))
}
