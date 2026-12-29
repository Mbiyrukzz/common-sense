//! What a program sees of databases.
//!
//! As with files and the network, whoever runs the program decides what is behind them. A program
//! only hands over queries and takes the rows.

use std::borrow::Cow;
use std::fmt;
use std::rc::Rc;

use crate::heap::{Meter, OBJECT, SLOT};
use crate::requests::Memory;
use crate::schedule::TaskId;
use crate::{TrapKind, calendar};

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

    /// The same for a database on a server, which has a URL. Text about an error never has any part
    /// of that in it, except for the name of the server.
    fn connect(&self, url: &str, steps: &[&str], now: i64) -> std::result::Result<u64, Refused>;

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

    /// When something happens next that no call waits for, or that one waits for only until then, such
    /// as a change that arrives late. This is a time by `Clock::elapsed`.
    fn next_event(&self) -> Option<i64> {
        None
    }

    /// Lets all of that happen that is due by now.
    fn go_on(&self, _: i64) {}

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
    pub fn opened(&self) -> Option<u64> {
        match self {
            Done::Opened(id) => Some(*id),
            Done::Committed(_) => None,
            Done::Answered(answer) => answer.open,
        }
    }
}

/// What came of a call that took a while, until the task looks at it. If it never does, a
/// database or transaction in it is closed.
pub struct Kept<C> {
    result: std::result::Result<Done, Refused>,
    databases: Rc<dyn Databases>,
    /// For the rows in it.
    _charge: Option<C>,
}

/// A call that takes a while.
pub struct Asked<C> {
    pub task: TaskId,
    pub answer: Option<Kept<C>>,
}

impl<C> Kept<C> {
    pub fn new(
        result: std::result::Result<Done, Refused>,
        memory: &impl Memory<Charge = C>,
        databases: &Rc<dyn Databases>,
    ) -> Self {
        let size = match &result {
            Ok(Done::Answered(answer)) => answer.values.iter().map(Value::size).sum(),
            _ => 0,
        };
        let kept = |result, charge| Kept {
            result,
            databases: Rc::clone(databases),
            _charge: charge,
        };
        match memory.hold(size) {
            Ok(charge) => kept(result, Some(charge)),
            Err(_) => {
                drop(kept(result, None));
                kept(Err(Refused::NoRoom), None)
            }
        }
    }

    /// For the task, which now has to close what is in it.
    pub fn take(mut self) -> std::result::Result<Done, Refused> {
        std::mem::replace(&mut self.result, Err(Refused::Busy))
    }
}

impl<C> Drop for Kept<C> {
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

impl From<i64> for Wants {
    fn from(wants: i64) -> Self {
        match wants {
            0 => Wants::Nothing,
            1 => Wants::AllRows,
            _ => Wants::FirstRow,
        }
    }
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
    Bytes(Vec<u8>),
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
    pub fn parts(&self) -> (i64, &str) {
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

/// What a program has of the outcome of a call: what it wanted, or what went wrong. Some things
/// that go wrong stop it.
pub fn outcome(
    result: std::result::Result<Done, Refused>,
) -> Result<std::result::Result<Done, SqlError>> {
    match result {
        Ok(done) => Ok(Ok(done)),
        Err(Refused::Error(error)) => Ok(Err(error)),
        Err(Refused::NoRoom) => Err(TrapKind::OutOfMemory),
        Err(Refused::NoSteps) => Err(TrapKind::BudgetSpent),
        Err(Refused::Busy | Refused::Later(_)) => {
            let why = "the database was busy with something else for 10 seconds";
            Ok(Err(SqlError::Again(why.to_string())))
        }
    }
}

/// A value as a program has it, see `Cell` in `std/sql.cns`: its kind, and then the parts that a
/// value of any kind could have.
#[derive(Clone, Copy, Debug)]
pub struct Cell<T, B> {
    pub kind: i64,
    pub int: i64,
    pub float: f64,
    pub text: T,
    pub bytes: B,
}

impl Value {
    /// About how many bytes this takes up in an answer.
    pub fn size(&self) -> usize {
        let text = match self {
            Value::Decimal(text) | Value::Text(text) | Value::Date(text) | Value::Json(text) => {
                OBJECT + text.len()
            }
            Value::Bytes(bytes) => OBJECT + bytes.len(),
            Value::Time(_) => OBJECT + calendar::time_text(0).len(),
            _ => 0,
        };
        // Three words and two objects.
        5 * SLOT + text
    }

    /// From the parts that a program has. These can be anything if it was not made by the
    /// compiler.
    pub fn from_cell(cell: Cell<&str, &[u8]>) -> Value {
        let text = || cell.text.to_string();
        match cell.kind {
            1 => Value::Int(cell.int),
            2 => Value::Float(cell.float),
            3 => Value::Bool(cell.int != 0),
            4 => Value::Decimal(text()),
            5 => Value::Text(text()),
            6 => Value::Date(text()),
            7 => Value::Time(calendar::parse_time(cell.text).unwrap_or(0)),
            8 => Value::Json(text()),
            // One in another is not worth a thought.
            9 => Value::Empty(Box::new(Value::from_cell(Cell {
                kind: if cell.int == 9 { 0 } else { cell.int },
                int: 0,
                float: 0.0,
                text: "",
                bytes: &[],
            }))),
            10 => Value::Bytes(cell.bytes.to_vec()),
            _ => Value::Null,
        }
    }

    /// The other way round. Has no text and no bytes if a program should have empty ones there.
    pub fn cell(&self) -> Cell<Option<Cow<'_, str>>, Option<&[u8]>> {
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
            Value::Bytes(_) => (10, 0, 0.0),
        };
        let text = match self {
            Value::Decimal(text) | Value::Text(text) | Value::Date(text) | Value::Json(text) => {
                Some(Cow::Borrowed(&**text))
            }
            Value::Time(time) => Some(Cow::Owned(calendar::time_text(*time))),
            _ => None,
        };
        let bytes = match self {
            Value::Bytes(bytes) => Some(&**bytes),
            _ => None,
        };
        Cell {
            kind,
            int,
            float,
            text,
            bytes,
        }
    }
}

/// What a program has of a database. With the last reference to it, the program can no longer
/// use it.
pub struct Link {
    /// Missing if there is no such database, and never was.
    pub to: Option<(u64, Rc<dyn Databases>)>,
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

/// For programs that may not use any databases.
pub struct NoDatabases;

/// For a link that does not lead anywhere.
pub fn no_such_database() -> SqlError {
    SqlError::Failed("there is no such database".to_string())
}

const NONE_HERE: &str = "there are no databases here";

impl Databases for NoDatabases {
    fn open(&self, _: Option<&str>, _: &[&str], _: i64) -> std::result::Result<u64, Refused> {
        Err(SqlError::Failed(NONE_HERE.to_string()).into())
    }

    fn connect(&self, _: &str, _: &[&str], _: i64) -> std::result::Result<u64, Refused> {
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
