//! What a program sees of databases.
//!
//! As with files and the network, whoever runs the program decides what is behind them. The VM
//! only knows how to hand over queries and take the rows.

use std::fmt;
use std::rc::Rc;

use cns_bytecode::{ArgsIdx, Files, Native};

use crate::heap::{List, Meter, OBJECT, Object, SLOT, Slot, object};
use crate::native::{Registers, Room};
use crate::tasks::{At, Waits};
use crate::word::Word;
use crate::{TrapKind, Vm, calendar};

type Result<T> = std::result::Result<T, TrapKind>;

/// The databases that a program can use.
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
    fn count_over(&self) -> u64;
}

/// A query, as a program puts it together.
pub struct Query<'a> {
    pub wants: Wants,
    /// What is between the values. There is one more of them.
    pub texts: Vec<&'a str>,
    pub values: Vec<Value>,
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

/// How long each call takes, in microseconds. In a simulated run, others can go on in this time,
/// as they do with a real database.
const TIME: i64 = 1_000;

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
        // Whoever comes back from the line has already taken this time.
        let in_line = self.tasks.is_in_line();
        let now = self.host.clock.elapsed();
        if !in_line && !self.tasks.time_is_up(TIME, now) {
            return self.wait(Waits::ForTime, at);
        }
        let is_late = in_line && self.tasks.time_is_up(IN_LINE, now);
        if self.use_database(func, args, results, *at, is_late)? {
            self.tasks.leave_line();
            return Ok(());
        }
        if !in_line {
            // Sets the alarm.
            self.tasks.time_is_up(IN_LINE, now);
        }
        self.tasks.stand_in_line();
        self.wait(Waits::ForDatabase, at)
    }

    /// Gives false if somebody else is changing the database, and nothing has happened. If the
    /// program has waited long enough for that, it gets an error instead.
    fn use_database(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: At<'m>,
        is_late: bool,
    ) -> Result<bool> {
        let databases = Rc::clone(&self.host.databases);
        let now = self.host.clock.now();
        let left = self.steps_left();
        let room = Room::new(&self.meter, self.limits, &self.host);
        let (words, objects) = self.stack.window(at);
        let mut regs = Registers::new(func, args, results, at.func, words, objects);
        let texts = |slot| {
            let texts = object(slot).objects().iter();
            texts.map(|text| object(text).str()).collect::<Vec<_>>()
        };
        // The number of a database or transaction.
        let find = |slot| match object(slot).link().to {
            Some((id, _)) => Ok(id),
            None => Err(SqlError::Failed("there is no such database".to_string())),
        };
        let result = match func {
            Native::OpenDatabase => databases
                .open(Some(regs.str(0)), &texts(regs.slot(1)), now)
                .map(Done::Opened),
            Native::OpenMemory => databases
                .open(None, &texts(regs.slot(0)), now)
                .map(Done::Opened),
            Native::BeginTransaction => find(regs.slot(0))
                .map_err(Refused::from)
                .and_then(|id| databases.begin(id))
                .map(Done::Opened),
            Native::CommitTransaction => find(regs.slot(0))
                .map_err(Refused::from)
                .and_then(|id| databases.commit(id))
                .map(Done::Committed),
            _ => {
                let values = object(regs.slot(3));
                let (words, _) = values.words().as_chunks();
                let values = words.iter().zip(values.objects());
                let values =
                    values.map(|(&words, text)| Value::from_cell(words, object(text).str()));
                let query = Query {
                    wants: match regs.int(0) {
                        0 => Wants::Nothing,
                        1 => Wants::AllRows,
                        _ => Wants::FirstRow,
                    },
                    texts: texts(regs.slot(2)),
                    values: values.collect(),
                    room: room.meter.left(),
                    max_text: room.max,
                    steps: left,
                };
                find(regs.slot(1))
                    .map_err(Refused::from)
                    .and_then(|id| databases.ask(id, &query, now))
                    .map(Done::Answered)
            }
        };
        let (done, error) = match result {
            Ok(done) => (done, None),
            Err(Refused::Error(error)) => (Done::Nothing, Some(error)),
            Err(Refused::NoRoom) => return Err(TrapKind::OutOfMemory),
            Err(Refused::NoSteps) => return Err(TrapKind::BudgetSpent),
            Err(Refused::Busy) if !is_late => return Ok(false),
            Err(Refused::Busy) => {
                let why = "the database was busy with other transactions for 10 seconds";
                (Done::Nothing, Some(SqlError::Again(why.to_string())))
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
                    Done::Answered(answer) => answer,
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
                    Done::Committed(changed) => i64::try_from(changed).unwrap_or(i64::MAX),
                    _ => 0,
                };
                regs.give_all([failed, changed.max(variant)], [room.copy(why)?]);
            }
            _ => {
                let opened = match done {
                    Done::Opened(id) => Some(id),
                    _ => None,
                };
                let opened = link(opened)?;
                regs.give_all([failed, variant], [opened, room.copy(why)?]);
            }
        }
        Ok(true)
    }
}

/// What came of a call.
enum Done {
    /// There is a new database or transaction with this number.
    Opened(u64),
    Committed(u64),
    Answered(Answer),
    /// There was an error.
    Nothing,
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

    fn count_over(&self) -> u64 {
        0
    }
}
