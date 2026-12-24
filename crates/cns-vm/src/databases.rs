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
    ) -> std::result::Result<u64, SqlError>;

    /// Carries out a query in the database with this number.
    fn ask(&self, id: u64, query: &Query, now: i64) -> std::result::Result<Answer, Refused>;

    /// The program can no longer use this database.
    fn close(&self, id: u64);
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

impl<'m> Vm<'m, '_> {
    /// Runs one of the native functions that use a database.
    pub fn databases(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: &mut At<'m>,
    ) -> Result<()> {
        if !self.tasks.time_is_up(TIME, self.host.clock.elapsed()) {
            return self.wait(Waits::ForTime, at);
        }
        let databases = Rc::clone(&self.host.databases);
        let now = self.host.clock.now();
        let left = self.steps_left();
        let room = Room::new(&self.meter, self.limits, &self.host);
        let (words, objects) = self.stack.window(*at);
        let mut regs = Registers::new(func, args, results, at.func, words, objects);
        let texts = |slot| {
            let texts = object(slot).objects().iter();
            texts.map(|text| object(text).str()).collect::<Vec<_>>()
        };
        if func != Native::AskDatabase {
            let (path, steps) = match func {
                Native::OpenDatabase => (Some(regs.str(0)), texts(regs.slot(1))),
                _ => (None, texts(regs.slot(0))),
            };
            let opened = databases.open(path, &steps, now);
            let to = opened.as_ref().ok().map(|&id| (id, databases));
            let link = Object::Link(Link::new(to, room.meter)?);
            let (variant, why) = opened.as_ref().err().map_or((0, ""), SqlError::parts);
            let failed = i64::from(opened.is_err());
            regs.give_all([failed, variant], [link.into(), room.copy(why)?]);
            return Ok(());
        }

        let values = object(regs.slot(3));
        let (words, _) = values.words().as_chunks();
        let values = words.iter().zip(values.objects());
        let values = values.map(|(&words, text)| Value::from_cell(words, object(text).str()));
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
        let result = match &object(regs.slot(1)).link().to {
            Some((id, databases)) => databases.ask(*id, &query, now),
            None => Err(SqlError::Failed("there is no such database".to_string()).into()),
        };
        let (answer, error) = match result {
            Ok(answer) => (answer, None),
            Err(Refused::Error(error)) => (Answer::default(), Some(error)),
            Err(Refused::NoRoom) => return Err(TrapKind::OutOfMemory),
            Err(Refused::NoSteps) => return Err(TrapKind::BudgetSpent),
        };
        let nothing = room.copy("")?;
        let mut cells = List::new(CELL, room.meter)?;
        for value in &answer.values {
            let (words, text) = value.cell(&nothing, &room)?;
            cells.push_parts(words, [text])?;
        }
        let columns = room.list(answer.columns.iter())?;
        let (variant, why) = error.as_ref().map_or((0, ""), SqlError::parts);
        let changed = i64::try_from(answer.changed).unwrap_or(i64::MAX);
        regs.give_all(
            [i64::from(error.is_some()), changed, variant],
            [columns, Object::List(cells).into(), room.copy(why)?],
        );
        self.pay(answer.steps);
        Ok(())
    }
}

/// For programs that may not use any databases.
pub struct NoDatabases;

impl Databases for NoDatabases {
    fn open(&self, _: Option<&str>, _: &[&str], _: i64) -> std::result::Result<u64, SqlError> {
        let why = "there are no databases here";
        Err(SqlError::Failed(why.to_string()))
    }

    fn ask(&self, _: u64, _: &Query, _: i64) -> std::result::Result<Answer, Refused> {
        let why = "there are no databases here";
        Err(SqlError::Failed(why.to_string()).into())
    }

    fn close(&self, _: u64) {}
}
