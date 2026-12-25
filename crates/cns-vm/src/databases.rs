//! What a program sees of databases.
//!
//! As with files and the network, whoever runs the program decides what is behind them. The VM
//! only knows how to hand over queries and take the rows.

use std::fmt;
use std::rc::Rc;

use cns_bytecode::{ArgsIdx, Files, Native};

use crate::heap::{Charge, List, Meter, OBJECT, Object, SLOT, Slot, object};
use crate::native::{Registers, Room};
use crate::schedule::{TaskId, Waits};
use crate::tasks::At;
use crate::text::{MakeList, MakeText};
use crate::word::Word;
use crate::{TrapKind, Vm, calendar};

type Result<T> = std::result::Result<T, TrapKind>;

/// The databases that a program can use.
///
/// None of these wait. A call that takes a while gives `Refused::Later`, and `poll` has what came
/// of it.
pub trait Databases {
    /// Opens the one in a file, or makes a new one that only this program has. Carries out the
    /// steps that it has not had before that. Gives a number for it. `now` is what the clock
    /// shows, in microseconds since the start of 1970.
    fn open(
        &self,
        path: Option<&str>,
        steps: &[&str],
        now: i64,
    ) -> std::result::Result<u64, Refused>;

    /// Carries out a query in the database or transaction with this number.
    fn ask(&self, id: u64, query: &Query, now: i64) -> std::result::Result<Answer, Refused>;

    /// Starts a transaction in the database with this number, and gives a number for it.
    fn begin(&self, id: u64) -> std::result::Result<u64, Refused>;

    /// Keeps what a transaction has done. Gives how many rows were added, changed or removed.
    fn commit(&self, id: u64) -> std::result::Result<u64, Refused>;

    /// Undoes a transaction. All that the program still does with it gives this error.
    fn fail(&self, id: u64, why: SqlError);

    /// The program can no longer use this database or transaction. This undoes a transaction
    /// that is not over yet.
    fn close(&self, id: u64);

    /// How many transactions are over. Whoever was told `Busy` can try again when this is
    /// another number.
    fn count_over(&self) -> u64 {
        0
    }

    /// What came of the next call that took a while. If nobody else tells the program that there
    /// is something, `Network::wait` has to return for it.
    fn poll(&self) -> Option<(u64, std::result::Result<Done, Refused>)> {
        None
    }

    /// The program has waited for long enough. Gives true if the call with this number has not
    /// started yet, and never will. Otherwise, it goes on.
    fn give_up(&self, _: u64) -> bool {
        false
    }

    /// Nobody waits for the call with this number any more, so it can stop. `poll` does not give
    /// it any more.
    fn forget(&self, _: u64) {}

    /// How many microseconds each call takes, on top of the time for which the program really
    /// waits. In a simulated run, others can go on in this time, as they do with a real database.
    fn delay(&self) -> i64 {
        0
    }
}

/// What came of a call.
#[derive(Debug)]
pub enum Done {
    /// There is a new database or transaction with this number.
    Opened(u64),
    /// This many rows were changed.
    Committed(u64),
    Answered(Answer),
}

impl Done {
    /// The number that the program needs to close something.
    fn opened(&self) -> Option<u64> {
        match self {
            Done::Opened(id) => Some(*id),
            Done::Committed(_) => None,
            Done::Answered(answer) => answer.open,
        }
    }
}

/// What came of a call that took a while, until the task looks at it. If it never does, a
/// database or transaction in it is closed.
pub struct Kept {
    result: std::result::Result<Done, Refused>,
    databases: Rc<dyn Databases>,
    /// For the rows in it.
    _charge: Option<Charge>,
}

/// A call that takes a while.
pub struct Asked {
    pub task: TaskId,
    pub answer: Option<Kept>,
}

impl Kept {
    pub fn new(
        result: std::result::Result<Done, Refused>,
        meter: &Rc<Meter>,
        databases: &Rc<dyn Databases>,
    ) -> Kept {
        let size = match &result {
            Ok(Done::Answered(answer)) => answer.values.iter().map(Value::size).sum(),
            _ => 0,
        };
        let kept = |result, charge| Kept {
            result,
            databases: Rc::clone(databases),
            _charge: charge,
        };
        match Charge::new(size, meter) {
            Ok(charge) => kept(result, Some(charge)),
            Err(_) => {
                drop(kept(result, None));
                kept(Err(Refused::NoRoom), None)
            }
        }
    }

    /// For the task, which now has to close what is in it.
    fn take(mut self) -> std::result::Result<Done, Refused> {
        std::mem::replace(&mut self.result, Err(Refused::Busy))
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        if let Some(id) = self.result.as_ref().ok().and_then(Done::opened) {
            self.databases.close(id);
        }
    }
}

/// A query, as a program puts it together.
pub struct Query<'a> {
    pub wants: Wants,
    /// What is between the values. There is one more of them.
    pub texts: Vec<&'a str>,
    pub values: &'a [Value],
    /// How many bytes the values in the answer can take up, by `Value::size`.
    pub room: usize,
    /// The longest text in the answer, in bytes.
    pub max_text: usize,
    /// How much work this may be: about as many steps as a program can take for the rest of its
    /// time.
    pub steps: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wants {
    /// There should be no rows.
    Nothing,
    AllRows,
    FirstRow,
}

/// What can be in a column.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    Float(f64),
    Bool(bool),
    Decimal(String),
    Text(String),
    /// As in `2026-12-24`.
    Date(String),
    /// In microseconds since the start of 1970, in UTC.
    Time(i64),
    Json(String),
    /// Only in a query: a List with nothing in it. This is one of the values that it could have.
    Empty(Box<Value>),
}

/// What a query gives.
#[derive(Debug, Default)]
pub struct Answer {
    /// How many rows were added, changed or removed.
    pub changed: u64,
    pub columns: Vec<String>,
    /// One row after another.
    pub values: Vec<Value>,
    /// The query has changed something, but this only stays after a `commit` with this number.
    pub open: Option<u64>,
    /// How much work it was, see `Query::steps`.
    pub steps: u64,
}

/// Why there is no answer.
#[derive(Debug)]
pub enum Refused {
    Error(SqlError),
    /// There was more than `Query::room`.
    NoRoom,
    /// It was more work than `Query::steps`.
    NoSteps,
    /// Somebody else is changing this database, so nothing has happened.
    Busy,
    /// It takes a while. `Databases::poll` gives what comes of it, with this number.
    Later(u64),
}

/// Why something did not work. Programs know this as `sql.Error`. The texts never have a value
/// in them, as that could be a password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SqlError {
    /// There is one already. This has the columns that have to be different.
    Exists(String),
    NotAllowed(String),
    Again(String),
    NotSent(String),
    NoAnswer(String),
    Failed(String),
}

impl From<SqlError> for Refused {
    fn from(error: SqlError) -> Self {
        Refused::Error(error)
    }
}

impl SqlError {
    /// Which variant it is, and the String that comes with it.
    fn parts(&self) -> (i64, &str) {
        match self {
            SqlError::Exists(what) => (0, what),
            SqlError::NotAllowed(why) => (1, why),
            SqlError::Again(why) => (2, why),
            SqlError::NotSent(why) => (3, why),
            SqlError::NoAnswer(why) => (4, why),
            SqlError::Failed(why) => (5, why),
        }
    }
}

/// How many words and objects a value consists of for a program. See `Cell` in `std/sql.cns`.
const CELL: Files<usize> = Files {
    words: 3,
    objects: 1,
};

impl Value {
    /// About how many bytes this takes up in an answer.
    pub fn size(&self) -> usize {
        let text = match self {
            Value::Decimal(text) | Value::Text(text) | Value::Date(text) | Value::Json(text) => {
                OBJECT + text.len()
            }
            Value::Time(_) => OBJECT + calendar::time_text(0).len(),
            _ => 0,
        };
        CELL.words * SLOT + CELL.objects * SLOT + text
    }

    /// From the parts that a program has. These can be anything if it was not made by the
    /// compiler.
    fn from_cell(words: [Word; 3], text: &str) -> Value {
        let text = || text.to_string();
        let kind = |kind| Value::from_cell([Word::from(kind), 0.into(), 0.0.into()], "");
        let [number, int, float] = words;
        match number.int() {
            1 => Value::Int(int.int()),
            2 => Value::Float(float.float()),
            3 => Value::Bool(int.int() != 0),
            4 => Value::Decimal(text()),
            5 => Value::Text(text()),
            6 => Value::Date(text()),
            7 => Value::Time(calendar::parse_time(&text()).unwrap_or(0)),
            8 => Value::Json(text()),
            // One in another is not worth a thought.
            9 => Value::Empty(Box::new(kind(int.int().min(8)))),
            _ => Value::Null,
        }
    }

    /// The other way round. `nothing` is an empty String.
    fn cell(&self, nothing: &Slot, room: &Room) -> Result<([Word; 3], Slot)> {
        let (kind, int, float) = match self {
            Value::Null | Value::Empty(_) => (0, 0, 0.0),
            Value::Int(int) => (1, *int, 0.0),
            Value::Float(float) => (2, 0, *float),
            Value::Bool(value) => (3, i64::from(*value), 0.0),
            Value::Decimal(_) => (4, 0, 0.0),
            Value::Text(_) => (5, 0, 0.0),
            Value::Date(_) => (6, 0, 0.0),
            Value::Time(_) => (7, 0, 0.0),
            Value::Json(_) => (8, 0, 0.0),
        };
        let text = match self {
            Value::Decimal(text) | Value::Text(text) | Value::Date(text) | Value::Json(text) => {
                room.copy(text)?
            }
            Value::Time(time) => room.copy(&calendar::time_text(*time))?,
            _ => nothing.clone(),
        };
        Ok(([Word::from(kind), int.into(), float.into()], text))
    }
}

/// What a program has of a database. With the last reference to it, the program can no longer
/// use it.
pub struct Link {
    /// Missing if there is no such database, and never was.
    to: Option<(u64, Rc<dyn Databases>)>,
    meter: Rc<Meter>,
}

impl Link {
    pub fn new(to: Option<(u64, Rc<dyn Databases>)>, meter: &Rc<Meter>) -> Result<Link> {
        if let Err(error) = meter.charge(OBJECT) {
            if let Some((id, databases)) = to {
                databases.close(id);
            }
            return Err(error);
        }
        let meter = Rc::clone(meter);
        Ok(Link { to, meter })
    }
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Link({:?})", self.to.as_ref().map(|(id, _)| id))
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.meter.refund(OBJECT);
        if let Some((id, databases)) = &self.to {
            databases.close(*id);
        }
    }
}

/// How long a call waits for the others who change the same database, in microseconds.
const IN_LINE: i64 = 10_000_000;

impl<'m> Vm<'m, '_> {
    /// Runs one of the native functions that use a database.
    pub fn databases(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: &mut At<'m>,
    ) -> Result<()> {
        if func == Native::FailTransaction {
            let (words, objects) = self.stack.window(*at);
            let regs = Registers::new(func, args, results, at.func, words, objects);
            if let Some((id, databases)) = &object(regs.slot(0)).link().to {
                databases.fail(*id, SqlError::Failed(regs.str(1).to_string()));
            }
            return Ok(());
        }
        let databases = Rc::clone(&self.host.databases);
        let now = self.host.clock.elapsed();
        // Whoever comes back from the line has already taken this time.
        let in_line = self.tasks.is_in_line();
        let asks = self.tasks.links().asks;
        let delay = databases.delay();
        if asks.is_none() && !in_line && delay > 0 && !self.tasks.time_is_up(delay, now) {
            return self.wait(Waits::ForTime, at);
        }
        let is_late = in_line && self.tasks.time_is_up(IN_LINE, now);
        let result = match asks {
            None => self.start_call(func, args, results, *at),
            Some(id) => match self.requests.take_answer(id) {
                Some(kept) => kept.take(),
                None if is_late && databases.give_up(id) => {
                    self.requests.asked.remove(&id);
                    Err(Refused::Busy)
                }
                None => {
                    // It has started, so it is no longer the others that take the time.
                    if is_late {
                        self.tasks.leave_line();
                    }
                    return self.wait(Waits::ForNetwork, at);
                }
            },
        };
        self.tasks.links().asks = None;
        let waits = match result {
            Err(Refused::Busy) if !is_late => {
                self.tasks.stand_in_line();
                Waits::ForDatabase
            }
            Err(Refused::Later(id)) => {
                let (task, answer) = (self.tasks.me(), None);
                self.requests.asked.insert(id, Asked { task, answer });
                self.tasks.links().asks = Some(id);
                self.tasks.has_asked();
                Waits::ForNetwork
            }
            result => {
                self.tasks.leave_line();
                return self.end_call(func, args, results, *at, result);
            }
        };
        if !in_line {
            // Sets the alarm.
            self.tasks.time_is_up(IN_LINE, now);
        }
        self.wait(waits, at)
    }

    /// Starts one of the calls.
    fn start_call(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: At<'m>,
    ) -> std::result::Result<Done, Refused> {
        let databases = &self.host.databases;
        let now = self.host.clock.now();
        let left = self.steps_left();
        let room = Room::new(&self.meter, self.limits, &self.host);
        let (words, objects) = self.stack.window(at);
        let regs = Registers::new(func, args, results, at.func, words, objects);
        let texts = |slot| {
            let texts = object(slot).objects().iter();
            texts.map(|text| object(text).str()).collect::<Vec<_>>()
        };
        // The number of a database or transaction.
        let find = |slot| match object(slot).link().to {
            Some((id, _)) => Ok(id),
            None => Err(SqlError::Failed("there is no such database".to_string())),
        };
        match func {
            Native::OpenDatabase => databases
                .open(Some(regs.str(0)), &texts(regs.slot(1)), now)
                .map(Done::Opened),
            Native::OpenMemory => databases
                .open(None, &texts(regs.slot(0)), now)
                .map(Done::Opened),
            Native::BeginTransaction => databases.begin(find(regs.slot(0))?).map(Done::Opened),
            Native::CommitTransaction => databases.commit(find(regs.slot(0))?).map(Done::Committed),
            _ => {
                let values = object(regs.slot(3));
                let (words, _) = values.words().as_chunks();
                let values = words.iter().zip(values.objects());
                let values =
                    values.map(|(&words, text)| Value::from_cell(words, object(text).str()));
                let values: Vec<Value> = values.collect();
                let query = Query {
                    wants: match regs.int(0) {
                        0 => Wants::Nothing,
                        1 => Wants::AllRows,
                        _ => Wants::FirstRow,
                    },
                    texts: texts(regs.slot(2)),
                    values: &values,
                    room: room.meter.left(),
                    max_text: room.max,
                    steps: left,
                };
                let id = find(regs.slot(1))?;
                databases.ask(id, &query, now).map(Done::Answered)
            }
        }
    }

    /// Gives the program what came of a call.
    fn end_call(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: At<'m>,
        result: std::result::Result<Done, Refused>,
    ) -> Result<()> {
        let databases = Rc::clone(&self.host.databases);
        let room = Room::new(&self.meter, self.limits, &self.host);
        let (words, objects) = self.stack.window(at);
        let mut regs = Registers::new(func, args, results, at.func, words, objects);
        let (done, error) = match result {
            Ok(done) => (Some(done), None),
            Err(Refused::Error(error)) => (None, Some(error)),
            Err(Refused::NoRoom) => return Err(TrapKind::OutOfMemory),
            Err(Refused::NoSteps) => return Err(TrapKind::BudgetSpent),
            Err(Refused::Busy | Refused::Later(_)) => {
                let why = "the database was busy with something else for 10 seconds";
                (None, Some(SqlError::Again(why.to_string())))
            }
        };

        let failed = i64::from(error.is_some());
        let (variant, why) = error.as_ref().map_or((0, ""), SqlError::parts);
        // Comes first, as this closes it if there is not enough memory for the rest.
        let link = |id: Option<u64>| {
            let to = id.map(|id| (id, Rc::clone(&databases)));
            Link::new(to, room.meter).map(|link| Slot::from(Object::Link(link)))
        };
        match func {
            Native::AskDatabase => {
                let answer = match done {
                    Some(Done::Answered(answer)) => answer,
                    _ => Answer::default(),
                };
                let is_open = answer.open.is_some();
                let change = link(answer.open)?;
                let nothing = room.copy("")?;
                let mut cells = List::new(CELL, room.meter)?;
                for value in &answer.values {
                    let (words, text) = value.cell(&nothing, &room)?;
                    cells.push_parts(words, [text])?;
                }
                let columns = room.list(answer.columns.iter())?;
                let changed = i64::try_from(answer.changed).unwrap_or(i64::MAX);
                let words: [Word; 4] = [
                    failed.into(),
                    changed.into(),
                    is_open.into(),
                    variant.into(),
                ];
                let cells = Object::List(cells).into();
                let why = room.copy(why)?;
                regs.give_all(words, [columns, cells, change, why]);
                self.pay(answer.steps);
            }
            Native::CommitTransaction => {
                let changed = match done {
                    Some(Done::Committed(changed)) => i64::try_from(changed).unwrap_or(i64::MAX),
                    _ => 0,
                };
                regs.give_all([failed, changed.max(variant)], [room.copy(why)?]);
            }
            _ => {
                let opened = link(done.and_then(|done| done.opened()))?;
                regs.give_all([failed, variant], [opened, room.copy(why)?]);
            }
        }
        Ok(())
    }
}

/// For programs that may not use any databases.
pub struct NoDatabases;

const NONE_HERE: &str = "there are no databases here";

impl Databases for NoDatabases {
    fn open(&self, _: Option<&str>, _: &[&str], _: i64) -> std::result::Result<u64, Refused> {
        Err(SqlError::Failed(NONE_HERE.to_string()).into())
    }

    fn ask(&self, _: u64, _: &Query, _: i64) -> std::result::Result<Answer, Refused> {
        Err(SqlError::Failed(NONE_HERE.to_string()).into())
    }

    fn begin(&self, _: u64) -> std::result::Result<u64, Refused> {
        Err(SqlError::Failed(NONE_HERE.to_string()).into())
    }

    fn commit(&self, _: u64) -> std::result::Result<u64, Refused> {
        Err(SqlError::Failed(NONE_HERE.to_string()).into())
    }

    fn fail(&self, _: u64, _: SqlError) {}

    fn close(&self, _: u64) {}
}
