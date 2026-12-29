//! What a server with PostgreSQL wants to hear, and what it says.
//!
//! This is version 3 of its protocol. A batch of messages goes out at once, and ends with a `Sync`.
//! After an error, the server ignores the rest of the batch. So a `commit` in the same batch as a
//! query only happens if the query works, and one trip to the server and back is enough for both.
//!
//! A `commit` is the only message that can change something for good. If the connection breaks
//! before all of it has gone out, nothing has happened.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::{digest, hmac, pbkdf2, rand};
use cns_vm::{Answer, Query, Refused, SqlError, Value, Wants};

use crate::servers::{
    Connection, Described, Description, Gives, Place, Prepared, Target, Wrong, WrongKind,
    check_wants, dial, not_sent, our_query, why,
};
use crate::sql::{Dialect, TEXT_TOO_LONG, TOO_MANY_BYTES, failed, in_step, new_steps};
use crate::wire::{Broken, PIECE, Parts, Watch, Wire};

const VERSION: i32 = 3 << 16;
const WANTS_TLS: i32 = 80_877_103;
const WANTS_STOP: i32 = 80_877_102;

/// A message starts with one letter, and four bytes that say how long it is.
const HEAD: usize = 5;

/// How long a message can be that is not a row.
const LONGEST: usize = 16 << 20;

/// How long a batch can be. The server has the same limit for each message.
const LONGEST_BATCH: usize = (1 << 30) - 2;

/// How long an idle connection is trusted. After that, it costs one more trip to be sure that the
/// server is still there.
const TRUSTED: Duration = Duration::from_secs(10);

/// How long it can take to stop a query. After that, the connection is not used any more.
const TO_STOP: Duration = Duration::from_secs(5);

/// When to ask for that once more. Each time, it takes twice as long.
const STOP_AGAIN: Duration = Duration::from_millis(50);

/// The rules for each connection. A server can be set up in other ways, and then a query would do
/// something else.
const SETTINGS: &str = "\
    set client_encoding = 'UTF8'; \
    set standard_conforming_strings = on; \
    set datestyle = 'ISO, YMD'; \
    set intervalstyle = 'postgres'; \
    set bytea_output = 'hex'; \
    set timezone = 'UTC'; \
    set extra_float_digits = 3; \
    set client_min_messages = 'warning'; \
    set lock_timeout = '10s'; \
    set default_transaction_isolation = 'serializable'; \
    set default_transaction_read_only = on; \
    select set_config('synchronous_commit', 'on', false) \
    where current_setting('synchronous_commit') = 'off'";

const BEGIN: &str = "begin isolation level serializable read write";

const TABLE: &str =
    "create table if not exists cns_steps (position int primary key, step text not null)";

/// Only one program at a time can change the tables. The number says `cnssteps`.
const LOCK: &str = "select pg_advisory_lock(7163386643391144051)";
const UNLOCK: &str = "select pg_advisory_unlock(7163386643391144051)";

/// How many queries to know something about.
const KNOWN: usize = 1_000;

pub struct Postgres {
    wire: Wire,
    target: Arc<Target>,
    known: Arc<Known>,
    /// What somebody has to say to stop a query of this connection.
    key: Vec<u8>,
    /// What the server has said last: `I` if there is no transaction, `T` in one, and `E` in one
    /// that has failed.
    status: u8,
    /// A transaction starts with the next query.
    will_begin: bool,
    is_broken: bool,
    idle_since: Instant,
    last_wrong: Option<Wrong>,
}

/// Which queries gave rows when they ran in a transaction. That never changes, and all connections to
/// a database share it.
#[derive(Default)]
pub struct Known(Mutex<HashMap<String, bool>>);

impl Known {
    fn queries(&self) -> MutexGuard<'_, HashMap<String, bool>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn gives_rows(&self, query: &Prepared) -> Option<bool> {
        self.queries().get(&query.text).copied()
    }

    fn learn(&self, query: &Prepared, gives_rows: bool) {
        let mut queries = self.queries();
        // A program can put a new query together each time.
        if queries.len() >= KNOWN {
            queries.clear();
        }
        queries.insert(query.text.clone(), gives_rows);
    }
}

/// What a query gives that may only read.
enum Asked {
    Answer(Answer),
    /// It changes something, so nothing has happened yet.
    NeedsTransaction,
}

/// Messages on their way to the server.
#[derive(Default)]
struct Batch {
    bytes: Vec<u8>,
    commits: bool,
}

fn add_text(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend(text.as_bytes());
    bytes.push(0);
}

/// Adds how long something is, and then the thing itself.
fn add_sized(bytes: &mut Vec<u8>, counts_itself: bool, fill: impl FnOnce(&mut Vec<u8>)) {
    let at = bytes.len();
    bytes.extend([0; 4]);
    fill(bytes);
    let size = bytes.len() - at - if counts_itself { 0 } else { 4 };
    // A batch that is too long never goes out.
    bytes[at..at + 4].copy_from_slice(&(size as u32).to_be_bytes());
}

impl Batch {
    fn add(&mut self, kind: u8, fill: impl FnOnce(&mut Vec<u8>)) {
        self.bytes.push(kind);
        add_sized(&mut self.bytes, true, fill);
    }

    /// Lets the server read a query.
    fn parse(&mut self, text: &str, values: &[Cow<Value>]) {
        self.add(b'P', |bytes| {
            add_text(bytes, "");
            add_text(bytes, text);
            bytes.extend((values.len() as u16).to_be_bytes());
            for value in values {
                bytes.extend(type_of(value).to_be_bytes());
            }
        });
    }

    /// Adds a query that gives at most this many rows, or all of them with 0.
    fn query(&mut self, text: &str, values: &[Cow<Value>], most: i32) {
        self.parse(text, values);
        self.add(b'B', |bytes| {
            // No names.
            bytes.extend([0, 0]);
            // Everything as text, except Bytes.
            let count = (values.len() as u16).to_be_bytes();
            let is_bytes = |value: &Cow<Value>| matches!(**value, Value::Bytes(_));
            match values.iter().any(is_bytes) {
                true => {
                    bytes.extend(count);
                    bytes.extend(values.iter().flat_map(|value| [0, is_bytes(value).into()]));
                }
                false => bytes.extend([0, 0]),
            }
            bytes.extend(count);
            for value in values {
                add_sized(bytes, false, |bytes| match &**value {
                    Value::Bytes(value) => bytes.extend(value),
                    value => bytes.extend(in_text(value).bytes()),
                });
            }
            bytes.extend([0, 0]);
        });
        self.add(b'D', |bytes| bytes.extend(b"P\0"));
        self.execute(most);
    }

    fn execute(&mut self, most: i32) {
        self.add(b'E', |bytes| {
            bytes.push(0);
            bytes.extend(most.to_be_bytes());
        });
    }

    /// Adds one of our own, which gives nothing.
    fn ours(&mut self, text: &str) {
        self.add(b'P', |bytes| {
            add_text(bytes, "");
            add_text(bytes, text);
            bytes.extend([0, 0]);
        });
        self.add(b'B', |bytes| bytes.extend([0; 8]));
        self.execute(0);
    }

    fn commit(&mut self) {
        self.ours("commit");
        self.commits = true;
    }

    fn sync(mut self) -> Self {
        self.add(b'S', |_| {});
        self
    }
}

/// The number of the type `bytea`.
const BYTES: u32 = 17;

/// The number of a type. For a text, there is none: the server then does the same as if it was
/// in the query in quotes. So it also fits for a `uuid` or an enum.
fn type_of(value: &Value) -> u32 {
    match value {
        Value::Bool(_) => 16,
        Value::Bytes(_) => BYTES,
        Value::Int(_) => 20,
        Value::Float(_) => 701,
        Value::Date(_) => 1082,
        Value::Time(_) => 1184,
        Value::Decimal(_) => 1700,
        Value::Json(_) => 3802,
        Value::Text(_) | Value::Null | Value::Empty(_) => 0,
    }
}

fn in_text(value: &Value) -> Cow<'_, str> {
    match value {
        Value::Bool(value) => Cow::Borrowed(if *value { "t" } else { "f" }),
        Value::Int(int) => Cow::Owned(int.to_string()),
        Value::Float(float) => Cow::Owned(format!("{float:?}")),
        Value::Time(time) => Cow::Owned(cns_vm::time_text(*time)),
        Value::Decimal(text) | Value::Text(text) | Value::Date(text) | Value::Json(text) => {
            Cow::Borrowed(text)
        }
        Value::Null | Value::Empty(_) => unreachable!("these are in the query itself"),
        Value::Bytes(_) => unreachable!("these are never sent as text"),
    }
}

/// Reads bytes as in `\x00ff`.
fn from_hex(text: &[u8]) -> Option<Vec<u8>> {
    let digit = |digit: u8| char::from(digit).to_digit(16);
    let (pairs, rest) = text.strip_prefix(b"\\x")?.as_chunks();
    let bytes = pairs.iter().map(|&[first, second]| {
        // Two digits always fit.
        Some((digit(first)? << 4 | digit(second)?) as u8)
    });
    bytes.collect::<Option<_>>().filter(|_| rest.is_empty())
}

/// What a value is, as the server has written it.
fn read_value(kind: u32, bytes: &[u8], max: usize) -> Result<Value, &'static str> {
    if kind == BYTES {
        // Each of them has two digits, after the `\x`.
        return match bytes.len() / 2 > max.saturating_add(1) {
            true => Err(TOO_MANY_BYTES),
            false => from_hex(bytes)
                .map(Value::Bytes)
                .ok_or("these bytes are written in an unknown way"),
        };
    }
    if bytes.len() > max {
        return Err(TEXT_TOO_LONG);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "this text is not UTF-8")?;
    let owned = || text.to_string();
    let found = match kind {
        16 => Some(Value::Bool(text == "t")),
        20 | 21 | 23 | 26 => text.parse().ok().map(Value::Int),
        700 | 701 => text.parse().ok().map(Value::Float),
        1082 => cns_vm::parse_date(text).map(|_| Value::Date(owned())),
        1184 => read_time(text).map(Value::Time),
        1700 if !text.ends_with(char::is_alphabetic) => Some(Value::Decimal(owned())),
        114 | 3802 => Some(Value::Json(owned())),
        _ => None,
    };
    // Such as a time with a year that has five digits, or a number that is `NaN`.
    Ok(found.unwrap_or_else(|| Value::Text(owned())))
}

/// The same for all values of a type.
fn gives(kind: u32) -> Gives {
    match kind {
        16 => Gives::Bool,
        BYTES => Gives::Bytes,
        20 | 21 | 23 | 26 => Gives::Int,
        700 | 701 => Gives::Float,
        1082 => Gives::Date,
        1184 => Gives::Time,
        1700 => Gives::Decimal,
        114 | 3802 => Gives::Json,
        // `time`, `timestamp`, `interval`, `time with time zone` and `uuid`.
        1083 | 1114 | 1186 | 1266 | 2950 => Gives::OtherText,
        _ => Gives::Text,
    }
}

/// The name of a type for numbers or booleans. A text does not fit for these, unless it is written like one.
pub fn number_type(kind: u32) -> Option<&'static str> {
    Some(match kind {
        16 => "boolean",
        20 => "bigint",
        21 => "smallint",
        23 => "integer",
        26 => "oid",
        700 => "real",
        701 => "double precision",
        1700 => "numeric",
        _ => return None,
    })
}

/// Reads a time such as `2026-12-24 09:30:00.5+00`.
fn read_time(text: &str) -> Option<i64> {
    let (date, time) = text.strip_suffix("+00")?.split_once(' ')?;
    cns_vm::parse_time(&format!("{date}T{time}Z"))
}

/// An error, as the server describes it.
#[derive(Debug, Default)]
struct ServerError {
    /// The connection ends with it.
    is_fatal: bool,
    code: String,
    message: String,
    detail: String,
    table: String,
    constraint: String,
    /// Which character of the query it is about, from 1.
    position: String,
}

impl ServerError {
    fn read(mut parts: Parts) -> Self {
        let mut error = ServerError::default();
        // A 0 is the end.
        while let Some([kind]) = parts.number()
            && kind != 0
            && let Some(text) = parts.text()
        {
            let place = match kind {
                // In English, whatever the language of the server is.
                b'V' => {
                    error.is_fatal = text != "ERROR";
                    continue;
                }
                b'C' => &mut error.code,
                b'M' => &mut error.message,
                b'D' => &mut error.detail,
                b't' => &mut error.table,
                b'n' => &mut error.constraint,
                b'P' => &mut error.position,
                _ => continue,
            };
            *place = text.into_owned();
        }
        error
    }

    /// The message can be in another language, so only the code says what it is about.
    fn wrong(&self) -> Wrong {
        Wrong {
            kind: match self.code.as_str() {
                "42P01" => WrongKind::NoTable,
                "42703" => WrongKind::NoColumn,
                "42883" => WrongKind::NoFunction,
                // It is the same if there are too many or too few values.
                "42601" if self.message.starts_with("syntax error") => WrongKind::Grammar,
                "42702" | "42803" => WrongKind::Words,
                _ => WrongKind::Other,
            },
            name: None,
            place: match self.position.parse() {
                Ok(position) => Place::Character(position),
                Err(_) => Place::Unknown,
            },
        }
    }

    /// The columns that have to be different, such as `users.email`. The message can be in another
    /// language, but `(columns)=(values)` is always in there. The values come second, so none of
    /// them can be in what this gives.
    fn columns(&self) -> String {
        let columns = self.detail.split_once(")=(").and_then(|(before, _)| {
            let (_, columns) = before.split_once('(')?;
            Some(columns)
        });
        let Some(columns) = columns else {
            return self.constraint.clone();
        };
        let columns = columns.split(", ");
        let columns = columns.map(|column| format!("{}.{column}", self.table));
        columns.collect::<Vec<_>>().join(", ")
    }
}

/// Values are only in the messages of some errors. These are said in other words.
impl From<ServerError> for SqlError {
    fn from(error: ServerError) -> Self {
        let code = error.code.as_str();
        let class = code.get(..2).unwrap_or_default();
        match code {
            "23505" => return SqlError::Exists(error.columns()),
            // Somebody has locked it for longer than we wait. Or the server has no room, or starts.
            "55P03" => return SqlError::Again("something was locked for 10 seconds".to_string()),
            "42P18" => {
                let number = error.message.split_once('$').map(|(_, after)| after);
                let number = number.unwrap_or_default();
                let end = number.find(|c: char| !c.is_ascii_digit());
                let number = &number[..end.unwrap_or(number.len())];
                return failed(format!(
                    "PostgreSQL cannot tell the type of value {number} in this query; for a \
                     String, write `${{...}}::text`"
                ));
            }
            // A function of the database has said this, in its own words.
            "P0001" => return SqlError::NotAllowed(error.message),
            _ => {}
        }
        match class {
            "23" => SqlError::NotAllowed(error.message),
            "40" => SqlError::Again(error.message),
            "22" => failed(match code {
                "22001" => "a text is too long for its column".to_string(),
                "22003" => "a number is out of range".to_string(),
                "22007" | "22008" => "a date or time is not valid".to_string(),
                "22012" => "division by zero".to_string(),
                "22P02" => "a value does not fit for its type".to_string(),
                _ => format!("a value cannot be used like this (error {code} of PostgreSQL)"),
            }),
            _ => failed(error.message),
        }
    }
}

/// Why a batch did not work.
enum Trouble {
    /// The server says no.
    Server(Box<ServerError>),
    /// Something else is wrong.
    Other(Refused),
}

impl From<Trouble> for Refused {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Server(error) => SqlError::from(*error).into(),
            Trouble::Other(refused) => refused,
        }
    }
}

/// What came of a batch.
#[derive(Default)]
struct Outcome {
    /// Missing if the query gives no rows.
    columns: Option<Vec<String>>,
    /// The numbers of their types.
    kinds: Vec<u32>,
    /// The numbers of their tables, and of the columns in there. 0 if it is something else.
    origins: Vec<(u32, u16)>,
    /// The numbers of the types for the values.
    places: Vec<u32>,
    values: Vec<Value>,
    /// How many bytes these take up.
    size: usize,
    changed: u64,
    is_committed: bool,
    error: Option<Trouble>,
}

impl Outcome {
    /// Reads what the columns are.
    fn read_columns(&mut self, mut parts: Parts) -> Option<()> {
        let mut columns = Vec::new();
        for _ in 0..parts.short()? {
            columns.push(parts.text()?.into_owned());
            self.origins.push((parts.long()?, parts.short()?));
            self.kinds.push(parts.long()?);
            // Its size, more about the type, and that it is a text.
            parts.take(8)?;
        }
        self.columns = Some(columns);
        Some(())
    }

    fn read_row(&mut self, mut parts: Parts, query: &Query) -> Option<()> {
        if self.error.is_some() || query.wants == Wants::FirstRow && !self.values.is_empty() {
            return Some(());
        }
        let count = usize::from(parts.short()?);
        for (i, &kind) in self.kinds.iter().take(count).enumerate() {
            let value = match parts.long()? {
                u32::MAX => Ok(Value::Null),
                size => read_value(kind, parts.take(size as usize)?, query.max_text),
            };
            match value {
                Ok(value) => {
                    self.size += value.size();
                    self.values.push(value);
                }
                Err(why) => {
                    let columns = self.columns.as_deref().unwrap_or_default();
                    let why = format!("{}: {why}", columns[i]);
                    self.error = Some(Trouble::Other(failed(why).into()));
                    return Some(());
                }
            }
        }
        Some(())
    }

    /// Reads what the server says after it has done something, such as `UPDATE 3`.
    fn read_tag(&mut self, tag: &str) {
        let mut words = tag.split(' ');
        match words.next() {
            Some("INSERT" | "UPDATE" | "DELETE" | "MERGE") => {
                let count = words.next_back().and_then(|count| count.parse().ok());
                self.changed += count.unwrap_or(0);
            }
            Some("COMMIT") => self.is_committed = true,
            _ => {}
        }
    }

    /// What the program gets, if it is what it wanted.
    fn answer(self, wants: Wants) -> Result<Answer, SqlError> {
        check_wants(wants, self.columns.is_some())?;
        Ok(Answer {
            changed: self.changed,
            columns: self.columns.unwrap_or_default(),
            values: self.values,
            open: None,
            steps: 0,
        })
    }
}

fn not_postgres() -> Broken {
    Broken::Lost("it does not speak the language of PostgreSQL".to_string())
}

impl Postgres {
    /// Connects to the server, and signs in.
    pub fn connect(
        target: &Arc<Target>,
        known: &Arc<Known>,
        watch: Watch,
    ) -> Result<Self, SqlError> {
        let mut postgres = Postgres {
            wire: dial(target, watch)?,
            target: Arc::clone(target),
            known: Arc::clone(known),
            key: Vec::new(),
            status: b'I',
            will_begin: false,
            is_broken: false,
            idle_since: Instant::now(),
            last_wrong: None,
        };
        match postgres.sign_in(watch) {
            Ok(()) => Ok(postgres),
            Err(Trouble::Server(error)) => Err(match error.code.get(..2) {
                // The name, the password or the database is wrong, so trying again is of no use.
                Some("28" | "3D") => failed(target.cannot_connect(&error.message)),
                _ => SqlError::NotSent(target.cannot_connect(&error.message)),
            }),
            Err(Trouble::Other(Refused::Error(SqlError::NotSent(why)))) => {
                Err(SqlError::NotSent(target.cannot_connect(&why)))
            }
            Err(Trouble::Other(Refused::Error(error))) => Err(error),
            Err(Trouble::Other(_)) => Err(SqlError::NotSent(target.cannot_connect("no room"))),
        }
    }

    /// Asks for a secure connection.
    fn secure(&mut self, watch: Watch) -> Result<(), Broken> {
        let mut bytes = Vec::new();
        add_sized(&mut bytes, true, |bytes| {
            bytes.extend(WANTS_TLS.to_be_bytes())
        });
        self.send(&bytes, watch)?;
        match self.wire.take_only_one(watch)? {
            b'S' => {
                let tls = self.target.tls().map_err(Broken::Lost)?;
                self.wire.secure(tls, watch)
            }
            b'N' => Err(Broken::Lost("it has no TLS".to_string())),
            _ => Err(not_postgres()),
        }
    }

    fn send(&mut self, bytes: &[u8], watch: Watch) -> Result<(), Broken> {
        self.wire.send(bytes, watch).map_err(|(broken, _)| broken)
    }

    fn sign_in(&mut self, watch: Watch) -> Result<(), Trouble> {
        let broken = |broken| Trouble::Other(not_sent(broken).into());
        if self.target.needs_tls(&self.wire) {
            self.secure(watch).map_err(broken)?;
        }
        let target = Arc::clone(&self.target);
        let mut start = Vec::new();
        add_sized(&mut start, true, |bytes| {
            bytes.extend(VERSION.to_be_bytes());
            for text in ["user", &target.user, "database", &target.database] {
                add_text(bytes, text);
            }
            bytes.push(0);
        });
        self.send(&start, watch).map_err(broken)?;

        let password = target.password.as_deref();
        let mut scram: Option<Scram> = None;
        loop {
            let (kind, body) = self.next(watch).map_err(broken)?;
            let mut parts = Parts(&body);
            match kind {
                b'E' => return Err(Trouble::Server(ServerError::read(parts).into())),
                b'K' => {
                    self.key = body;
                    continue;
                }
                b'Z' => break,
                b'N' | b'S' => continue,
                b'R' => {}
                _ => return Err(broken(not_postgres())),
            }
            let wrong = |why: &str| Trouble::Other(failed(target.cannot_connect(why)).into());
            let how = parts.long().ok_or_else(|| broken(not_postgres()))?;
            let password = || password.ok_or_else(|| wrong("it wants a password"));
            let mut answer = Batch::default();
            match how {
                // The server has to show that it knows the password as well.
                0 if scram.as_ref().is_some_and(|scram| !scram.is_right) => {
                    return Err(broken(not_postgres()));
                }
                0 => continue,
                3 => {
                    // Without TLS, nobody knows who asks. Another program on this computer could.
                    if !self.wire.is_secure() {
                        return Err(wrong(
                            "it wants the password itself, which only goes over a secure \
                             connection; add `?sslmode=require` to the URL, or set \
                             `scram-sha-256` in its `pg_hba.conf`",
                        ));
                    }
                    let password = password()?;
                    answer.add(b'p', |bytes| add_text(bytes, password));
                }
                5 => {
                    return Err(wrong(
                        "it wants the password in an old way (`md5`) that is not safe any more; \
                         set `password_encryption = 'scram-sha-256'` there, and then the password \
                         again",
                    ));
                }
                10 => {
                    let mut ways = std::iter::from_fn(|| parts.text());
                    if !ways.any(|way| way == SCRAM) {
                        return Err(wrong("it wants to check the password in an unknown way"));
                    }
                    let start = scram.insert(Scram::new(password()?));
                    answer.add(b'p', |bytes| {
                        add_text(bytes, SCRAM);
                        let first = start.first();
                        add_sized(bytes, false, |bytes| bytes.extend(first.bytes()));
                    });
                }
                11 | 12 => {
                    let text = std::str::from_utf8(parts.0).ok();
                    let next = scram
                        .as_mut()
                        .zip(text)
                        .and_then(|(scram, text)| match how {
                            11 => scram.prove(text),
                            _ => scram.check(text).then(String::new),
                        });
                    let next = next.ok_or_else(|| {
                        wrong("it does not know the password, so it can be another server")
                    })?;
                    if how == 12 {
                        continue;
                    }
                    answer.add(b'p', |bytes| bytes.extend(next.bytes()));
                }
                _ => return Err(wrong("it wants to check who this is in an unknown way")),
            }
            self.send(&answer.bytes, watch).map_err(broken)?;
        }
        let mut settings = Batch::default();
        settings.add(b'Q', |bytes| add_text(bytes, SETTINGS));
        self.run(settings, None, watch).map(|_| ())
    }

    /// The next message: what kind it is, and what is in it.
    fn next(&mut self, watch: Watch) -> Result<(u8, Vec<u8>), Broken> {
        let (kind, size) = self.head(watch)?;
        if size > LONGEST {
            return Err(not_postgres());
        }
        Ok((kind, self.body(size, watch)?.to_vec()))
    }

    /// The start of the next message: what kind it is, and how long the rest is. It is still there
    /// until somebody takes the rest. So if this has to stop in between, the next one can go on.
    fn head(&mut self, watch: Watch) -> Result<(u8, usize), Broken> {
        let head = self.wire.see(HEAD, watch)?;
        let size = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
        match (size as usize).checked_sub(4) {
            Some(size) => Ok((head[0], size)),
            None => Err(not_postgres()),
        }
    }

    fn body(&mut self, size: usize, watch: Watch) -> Result<&[u8], Broken> {
        Ok(&self.wire.take(HEAD + size, watch)?[HEAD..])
    }

    /// Sends a batch, and reads all that comes of it. `query` is for the rows.
    fn run(
        &mut self,
        batch: Batch,
        query: Option<&Query>,
        watch: Watch,
    ) -> Result<Outcome, Trouble> {
        if batch.bytes.len() > LONGEST_BATCH {
            let why = "this query is longer than PostgreSQL can read";
            return Err(Trouble::Other(failed(why).into()));
        }
        let mut outcome = Outcome::default();
        // If the server has ended the connection before this goes out, nothing has happened.
        while batch.commits && self.wire.has_news() {
            // It can also be something that is only for TLS, and then no message comes.
            let soon = Some(Instant::now() + Duration::from_millis(100));
            match self.read_next(
                &mut outcome,
                None,
                Watch {
                    until: soon,
                    ..watch
                },
            ) {
                Ok(_) => {}
                Err(Broken::Late) => break,
                Err(broken) => {
                    self.is_broken = true;
                    return Err(Trouble::Other(not_sent(broken).into()));
                }
            }
        }
        // If this is true, it can have happened, and nobody knows.
        let lost = |broken, has_arrived| match batch.commits && has_arrived {
            true => Trouble::Other(SqlError::NoAnswer(why(broken)).into()),
            false => Trouble::Other(not_sent(broken).into()),
        };
        if let Err((broken, has_arrived)) = self.wire.send(&batch.bytes, watch) {
            self.is_broken = true;
            return Err(lost(broken, has_arrived));
        }
        loop {
            match self.read_next(&mut outcome, query, watch) {
                Ok(true) => {}
                Ok(false) => break,
                Err(broken) => {
                    match broken {
                        Broken::Gone => self.stop(),
                        _ => self.is_broken = true,
                    }
                    // What the server has said before is still true.
                    if outcome.is_committed || outcome.error.is_some() {
                        break;
                    }
                    return Err(lost(broken, true));
                }
            }
        }
        self.idle_since = Instant::now();
        match outcome.error.take() {
            Some(error) => {
                if let Trouble::Server(error) = &error {
                    self.last_wrong = Some(error.wrong());
                }
                Err(error)
            }
            None => Ok(outcome),
        }
    }

    /// Reads one message. Gives false after the last one.
    fn read_next(
        &mut self,
        outcome: &mut Outcome,
        query: Option<&Query>,
        watch: Watch,
    ) -> Result<bool, Broken> {
        let (kind, size) = self.head(watch)?;
        if kind == b'D' {
            let Some(query) = query else {
                // The settings give one.
                return self.body(size, watch).map(|_| true);
            };
            // Each value takes up more in the program than here, apart from its length.
            let least = size.saturating_sub(2 + 4 * outcome.kinds.len());
            if outcome.size + least > query.room {
                // Whoever says this could be wrong. It is certain once so much has come.
                if size > LONGEST_BATCH {
                    return Err(not_postgres());
                }
                let too_much = size.min(query.room - outcome.size + PIECE);
                self.wire.see(HEAD + too_much, watch)?;
                outcome.error = Some(Trouble::Other(Refused::NoRoom));
                return Err(Broken::Lost(String::new()));
            }
            let row = Parts(self.body(size, watch)?);
            outcome.read_row(row, query).ok_or_else(not_postgres)?;
            if outcome.size > query.room {
                outcome.error = Some(Trouble::Other(Refused::NoRoom));
                return Err(Broken::Lost(String::new()));
            }
            return Ok(true);
        }
        if size > LONGEST {
            return Err(not_postgres());
        }
        let mut parts = Parts(self.body(size, watch)?);
        match kind {
            b'T' => outcome.read_columns(parts).ok_or_else(not_postgres)?,
            b't' => {
                let count = parts.short().ok_or_else(not_postgres)?;
                let places = (0..count).map(|_| parts.long());
                outcome.places = places.collect::<Option<_>>().ok_or_else(not_postgres)?;
            }
            b'C' => outcome.read_tag(&parts.text().ok_or_else(not_postgres)?),
            b'I' => {
                let why = failed("there is no query in it");
                outcome.error.get_or_insert(Trouble::Other(why.into()));
            }
            b'E' => {
                let error = ServerError::read(parts);
                if error.is_fatal {
                    return Err(Broken::Lost(error.message));
                }
                outcome.error = Some(Trouble::Server(error.into()));
            }
            b'Z' => {
                self.status = parts.number().map_or(b'E', |[status]| status);
                return Ok(false);
            }
            // The server would wait for rows, or send some in another way.
            b'G' | b'H' | b'W' => {
                let why = failed("`copy` cannot be used here");
                outcome.error = Some(Trouble::Other(why.into()));
                return Err(Broken::Lost(String::new()));
            }
            // All the others say that something went well, or have some news.
            _ => {}
        }
        Ok(true)
    }

    /// Carries out a query that is not in a transaction, if it changes nothing.
    fn only_read(&mut self, query: &Prepared, watch: Watch) -> Result<Asked, Refused> {
        let wants = query.query.wants;
        let most = i32::from(wants == Wants::FirstRow);
        let mut batch = Batch::default();
        batch.query(&query.text, &query.values, most);
        match self.run(batch.sync(), Some(query.query), watch) {
            Ok(outcome) => Ok(Asked::Answer(outcome.answer(wants)?)),
            Err(Trouble::Server(error)) if error.code == "25006" => Ok(Asked::NeedsTransaction),
            Err(trouble) => Err(trouble.into()),
        }
    }

    /// Carries out a query in a transaction, and ends this if `commits` is true. After an error,
    /// it has to be rolled back.
    fn change_and(
        &mut self,
        query: &Prepared,
        commits: bool,
        watch: Watch,
    ) -> Result<Answer, Refused> {
        let mut batch = self.start_batch();
        // With fewer rows, the server would not say how many it has changed.
        batch.query(&query.text, &query.values, 0);
        if commits {
            batch.commit();
        }
        let outcome = self.run(batch.sync(), Some(query.query), watch)?;
        Ok(outcome.answer(query.query.wants)?)
    }

    fn start_batch(&mut self) -> Batch {
        let mut batch = Batch::default();
        if std::mem::take(&mut self.will_begin) {
            batch.ours(BEGIN);
        }
        batch
    }

    /// Stops the query that runs now. The server ignores this if it has not started the query yet, and
    /// says nothing about it. So it hears it again until the query is over.
    fn stop(&mut self) {
        let until = Instant::now() + TO_STOP;
        let mut pause = STOP_AGAIN;
        let is_over = loop {
            let soon = until.min(Instant::now() + pause);
            match self.ask_to_stop(until).and_then(|()| self.skip_rest(soon)) {
                Err(Broken::Late) if soon < until => pause *= 2,
                result => break result.is_ok(),
            }
        };
        self.is_broken = !is_over;
    }

    /// For this, one has to connect once more.
    fn ask_to_stop(&mut self, until: Instant) -> Result<(), Broken> {
        let watch = Watch {
            is_gone: &|| false,
            until: Some(until),
        };
        let to = self.wire.to().map_err(|_| Broken::Gone)?;
        let mut other = Postgres {
            wire: Wire::connect(to, TO_STOP).map_err(|_| Broken::Gone)?,
            target: Arc::clone(&self.target),
            known: Arc::clone(&self.known),
            key: Vec::new(),
            status: b'I',
            will_begin: false,
            is_broken: false,
            idle_since: self.idle_since,
            last_wrong: None,
        };
        if self.wire.is_secure() {
            other.secure(watch)?;
        }
        let mut bytes = Vec::new();
        add_sized(&mut bytes, true, |bytes| {
            bytes.extend(WANTS_STOP.to_be_bytes());
            bytes.extend(&self.key);
        });
        other.send(&bytes, watch)?;
        // After this, the query knows. Before it, a later one could be stopped instead.
        match other.head(watch) {
            Err(Broken::Lost(_)) => Ok(()),
            _ => Err(Broken::Gone),
        }
    }

    /// Reads the rest of what a query gives, if that comes soon enough.
    fn skip_rest(&mut self, until: Instant) -> Result<(), Broken> {
        let watch = Watch {
            is_gone: &|| false,
            until: Some(until),
        };
        let nothing = our_query(Wants::Nothing, &[], &[]);
        let mut outcome = Outcome {
            error: Some(Trouble::Other(Refused::Busy)),
            ..Outcome::default()
        };
        while self.read_next(&mut outcome, Some(&nothing), watch)? {
            // There can be rows all the time.
            watch.look()?;
        }
        Ok(())
    }

    fn carry_out(&mut self, steps: &[&str], watch: Watch) -> Result<(), Refused> {
        let had = self.steps_had(watch)?;
        let new = new_steps(&had, steps)?;
        self.begin();
        self.step(&[TABLE], &[], watch)?;
        for (step, position) in new.iter().zip(had.len() + 1..) {
            self.step(&[step], &[], watch)
                .map_err(|error| in_step(position, error))?;
            let values = [Value::Int(position as i64), Value::Text(step.to_string())];
            let texts = ["insert into cns_steps values (", ", ", ")"];
            self.step(&texts, &values, watch)?;
        }
        self.commit(watch)
    }

    fn steps_had(&mut self, watch: Watch) -> Result<Vec<String>, Refused> {
        let is_there = "select to_regclass('cns_steps') is not null";
        let is_there = self.ours(&[is_there], &[], watch)?;
        if is_there != [Value::Bool(true)] {
            return Ok(Vec::new());
        }
        let steps = "select step from cns_steps order by position";
        let steps = self.ours(&[steps], &[], watch)?;
        let steps = steps.into_iter().map(|step| match step {
            Value::Text(step) => step,
            _ => String::new(),
        });
        Ok(steps.collect())
    }

    /// Asks for something that changes nothing.
    fn ours(
        &mut self,
        texts: &[&str],
        values: &[Value],
        watch: Watch,
    ) -> Result<Vec<Value>, Refused> {
        let query = our_query(Wants::AllRows, texts, values);
        match self.only_read(&Prepared::unchecked(Dialect::Postgres, &query)?, watch)? {
            Asked::Answer(answer) => Ok(answer.values),
            Asked::NeedsTransaction => unreachable!("none of our queries changes anything"),
        }
    }

    fn step(&mut self, texts: &[&str], values: &[Value], watch: Watch) -> Result<(), Refused> {
        let query = our_query(Wants::Nothing, texts, values);
        let query = Prepared::new(Dialect::Postgres, &query, true)?;
        let answer = self.change_and(&query, false, watch);
        answer.map(|_| ())
    }
}

impl Connection for Postgres {
    fn is_usable(&mut self) -> bool {
        if self.is_broken || self.status != b'I' || self.wire.has_news() {
            return false;
        }
        if self.idle_since.elapsed() < TRUSTED {
            return true;
        }
        let watch = Watch {
            is_gone: &|| false,
            until: Some(Instant::now() + TO_STOP),
        };
        self.run(Batch::default().sync(), None, watch).is_ok()
    }

    fn read(&mut self, query: &Prepared, watch: Watch) -> Result<(Answer, bool), Refused> {
        if self.known.gives_rows(query) != Some(true)
            && let Asked::Answer(answer) = self.only_read(query, watch)?
        {
            return Ok((answer, false));
        }
        self.begin();
        let answer = self.change_and(query, false, watch)?;
        self.known.learn(query, true);
        Ok((answer, true))
    }

    fn run(&mut self, query: &Prepared, watch: Watch) -> Result<Answer, Refused> {
        // If it gives rows, that is an error, and must not change anything. The first time, only the
        // server knows.
        let commits = self.known.gives_rows(query) == Some(false);
        self.begin();
        let answer = self.change_and(query, commits, watch)?;
        if !commits {
            self.known.learn(query, false);
            self.commit(watch)?;
        }
        Ok(answer)
    }

    fn begin(&mut self) {
        self.will_begin = true;
    }

    fn change(&mut self, query: &Prepared, watch: Watch) -> Result<Answer, Refused> {
        self.change_and(query, false, watch)
    }

    fn commit(&mut self, watch: Watch) -> Result<(), Refused> {
        // There was no query in it.
        if std::mem::take(&mut self.will_begin) {
            return Ok(());
        }
        let mut batch = Batch::default();
        batch.commit();
        let outcome = self.run(batch.sync(), None, watch)?;
        match outcome.is_committed {
            true => Ok(()),
            false => Err(failed("the server has undone this transaction").into()),
        }
    }

    fn roll_back(&mut self) {
        self.will_begin = false;
        if self.is_broken || self.status == b'I' {
            return;
        }
        let mut batch = Batch::default();
        batch.ours("rollback");
        let watch = Watch {
            is_gone: &|| false,
            until: Some(Instant::now() + TO_STOP),
        };
        if self.run(batch.sync(), None, watch).is_err() {
            self.is_broken = true;
        }
    }

    fn catch_up(&mut self, steps: &[&str], watch: Watch) -> Result<(), Refused> {
        let had = self.steps_had(watch)?;
        if new_steps(&had, steps)?.is_empty() {
            return Ok(());
        }
        // Other programs can start at the same time, and only one of them can do it.
        self.ours(&[LOCK], &[], watch)?;
        let result = self.carry_out(steps, watch);
        if result.is_err() {
            self.roll_back();
        }
        // If it stays locked, this ends with the connection.
        if !self.is_broken && self.ours(&[UNLOCK], &[], watch).is_err() {
            self.is_broken = true;
        }
        result
    }

    fn id(&self) -> u32 {
        // What comes after it is a secret.
        Parts(&self.key).long().unwrap_or(0)
    }

    fn set_look(&mut self, look: Duration) {
        self.wire.set_look(look);
    }

    fn order(&mut self, texts: &[&str], watch: Watch) -> Result<(), Refused> {
        let mut batch = self.start_batch();
        for text in texts {
            batch.ours(text);
        }
        self.run(batch.sync(), None, watch)?;
        Ok(())
    }

    fn look_up(
        &mut self,
        texts: &[&str],
        values: &[Value],
        watch: Watch,
    ) -> Result<Vec<Value>, Refused> {
        self.ours(texts, values, watch)
    }

    fn look_at(&mut self, query: &Prepared, watch: Watch) -> Result<Description, Refused> {
        let mut batch = Batch::default();
        batch.parse(&query.text, &query.values);
        batch.add(b'D', |bytes| bytes.extend(b"S\0"));
        let outcome = self.run(batch.sync(), None, watch)?;
        let (kinds, origins) = (outcome.kinds, outcome.origins);
        let columns = outcome.columns.map(|names| {
            let columns = names.into_iter().zip(kinds).zip(origins);
            let columns = columns.map(|((name, kind), (table, column))| Described {
                name,
                gives: Some(gives(kind)),
                from: (table != 0).then(|| (table.to_string(), column.to_string())),
                can_be_null: true,
            });
            columns.collect()
        });
        Ok(Description {
            columns,
            places: outcome.places,
        })
    }

    fn last_wrong(&mut self) -> Option<Wrong> {
        self.last_wrong.take()
    }

    fn close(self: Box<Self>) {
        if !self.is_broken {
            let mut last = Batch::default();
            last.add(b'X', |_| {});
            self.wire.close(&last.bytes);
        }
    }
}

/// How a client and a server show each other that both know the password, without saying it.
const SCRAM: &str = "SCRAM-SHA-256";

/// How many times the server can want the password to be mixed. Usual are 4,096. With many more,
/// this would take forever.
const MOST_ROUNDS: u32 = 10_000_000;

struct Scram<'a> {
    password: &'a str,
    /// Something that is different each time.
    nonce: String,
    /// What the server has to say at the end.
    wanted: Option<hmac::Tag>,
    is_right: bool,
}

impl<'a> Scram<'a> {
    fn new(password: &'a str) -> Self {
        let mut bytes = [0; 18];
        rand::fill(&mut bytes).expect("the system has random numbers");
        Self::with(password, to_base64(&bytes))
    }

    fn with(password: &'a str, nonce: String) -> Self {
        Scram {
            password,
            nonce,
            wanted: None,
            is_right: false,
        }
    }

    /// PostgreSQL knows the name of the user already.
    fn first(&self) -> String {
        format!("n,,n=,r={}", self.nonce)
    }

    /// Shows that this knows the password. Gives nothing if the server says something strange.
    fn prove(&mut self, theirs: &str) -> Option<String> {
        self.prove_for("", theirs)
    }

    fn prove_for(&mut self, user: &str, theirs: &str) -> Option<String> {
        let mut parts = theirs.split(',');
        let nonce = parts.next()?.strip_prefix("r=")?;
        let salt = from_base64(parts.next()?.strip_prefix("s=")?)?;
        let rounds: u32 = parts.next()?.strip_prefix("i=")?.parse().ok()?;
        if !nonce.starts_with(&self.nonce)
            || nonce.len() == self.nonce.len()
            || rounds > MOST_ROUNDS
        {
            return None;
        }
        let mut mixed = [0; digest::SHA256_OUTPUT_LEN];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            rounds.try_into().ok()?,
            &salt,
            self.password.as_bytes(),
            &mut mixed,
        );
        let sign = |key: &[u8], text: &str| {
            hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), text.as_bytes())
        };
        let ours = format!("c=biws,r={nonce}");
        let all = format!("n={user},r={},{theirs},{ours}", self.nonce);
        let key = sign(&mixed, "Client Key");
        let known = digest::digest(&digest::SHA256, key.as_ref());
        let signature = sign(known.as_ref(), &all);
        let proof = key.as_ref().iter().zip(signature.as_ref());
        let proof: Vec<u8> = proof.map(|(a, b)| a ^ b).collect();
        self.wanted = Some(sign(sign(&mixed, "Server Key").as_ref(), &all));
        Some(format!("{ours},p={}", to_base64(&proof)))
    }

    /// Whether the server knows it as well.
    fn check(&mut self, theirs: &str) -> bool {
        let signature = theirs.strip_prefix("v=").and_then(from_base64);
        self.is_right = self
            .wanted
            .as_ref()
            .zip(signature)
            .is_some_and(|(a, b)| verify_slices_are_equal(a.as_ref(), &b).is_ok());
        self.is_right
    }
}

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn to_base64(bytes: &[u8]) -> String {
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let byte = |at: usize| u32::from(three.get(at).copied().unwrap_or(0));
        let all = byte(0) << 16 | byte(1) << 8 | byte(2);
        for at in 0..4 {
            text.push(match at <= three.len() {
                true => DIGITS[(all >> (18 - 6 * at) & 63) as usize] as char,
                false => '=',
            });
        }
    }
    text
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let digits = text.trim_end_matches('=').as_bytes();
    if !text.len().is_multiple_of(4) || text.len() - digits.len() > 2 {
        return None;
    }
    let mut bytes = Vec::new();
    for four in digits.chunks(4) {
        let mut all = 0;
        for digit in four {
            all = all << 6 | DIGITS.iter().position(|known| known == digit)? as u32;
        }
        all <<= 6 * (4 - four.len());
        bytes.extend(&all.to_be_bytes()[1..four.len()]);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_prove_that_they_know_the_password() {
        // The example of RFC 7677.
        let mut scram = Scram::with("pencil", "rOprNGfwEbeRWgbNEkqO".to_string());
        let nonce = "rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0";
        let theirs = format!("r={nonce},s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096");
        let proof = "dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=";
        assert_eq!(
            scram.prove_for("user", &theirs),
            Some(format!("c=biws,r={nonce},p={proof}"))
        );
        assert!(!scram.check("v=7rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4="));
        assert!(!scram.check("v="));
        assert!(!scram.is_right);
        assert!(scram.check("v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4="));
        assert!(scram.is_right);
    }

    #[test]
    fn bytes_are_read_from_their_digits() {
        let every: Vec<u8> = (0..=u8::MAX).collect();
        let digits: String = every.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(from_hex(format!("\\x{digits}").as_bytes()), Some(every));
        assert_eq!(from_hex(b"\\x"), Some(vec![]));
        for wrong in ["", "00", "\\x0", "\\x001", "\\x0g", "\\x+1", "\\000"] {
            assert_eq!(from_hex(wrong.as_bytes()), None, "{wrong}");
        }
    }

    #[test]
    fn base64_goes_both_ways() {
        // The examples of RFC 4648.
        for (bytes, text) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(to_base64(bytes.as_bytes()), text);
            assert_eq!(from_base64(text).as_deref(), Some(bytes.as_bytes()));
        }
        assert_eq!(from_base64("+/+/"), Some(vec![0xfb, 0xff, 0xbf]));
        for wrong in [
            "Z", "Zg", "Zg=", "Z===", "====", "Zm9v=", "Zm9?", "Zm 9v===", "Zg==Zg==",
        ] {
            assert_eq!(from_base64(wrong), None, "{wrong}");
        }
    }

    fn error(parts: &[(u8, &str)]) -> SqlError {
        let mut bytes = Vec::new();
        for (kind, text) in parts {
            bytes.push(*kind);
            add_text(&mut bytes, text);
        }
        bytes.push(0);
        ServerError::read(Parts(&bytes)).into()
    }

    #[test]
    fn errors_say_which_columns_but_no_values() {
        let same = |detail| {
            let table = [(b't', "users"), (b'n', "users_key")];
            error(&[&[(b'C', "23505"), (b'D', detail)], &table[..]].concat())
        };
        for (detail, columns) in [
            ("Key (name)=(a) already exists.", "users.name"),
            (
                "Key (team, place)=(a, 1) already exists.",
                "users.team, users.place",
            ),
            // In another language, and with a value that looks like the rest.
            (
                "Schlüssel »(name)=(x)=(y)« existiert bereits.",
                "users.name",
            ),
            ("Key (lower(name))=(a) already exists.", "users.lower(name)"),
            ("", "users_key"),
        ] {
            assert_eq!(same(detail), SqlError::Exists(columns.to_string()));
        }
        let kind = |code, message| error(&[(b'C', code), (b'M', message)]);
        let failed = |why: &str| SqlError::Failed(why.to_string());
        assert_eq!(kind("23514", "a"), SqlError::NotAllowed("a".to_string()));
        assert_eq!(kind("40001", "a"), SqlError::Again("a".to_string()));
        assert_eq!(kind("42601", "a"), failed("a"));
        assert_eq!(
            kind("22P02", "secret"),
            failed("a value does not fit for its type")
        );
        let SqlError::Failed(why) = kind("22999", "secret") else {
            panic!()
        };
        assert!(why.contains("22999") && !why.contains("secret"), "{why}");
        assert_eq!(kind("", ""), failed(""));
    }

    #[test]
    fn times_are_read_to_the_microsecond() {
        let start = 1_798_104_600_000_000;
        for (text, time) in [
            ("2026-12-24 09:30:00+00", Some(start)),
            ("2026-12-24 09:30:00.5+00", Some(start + 500_000)),
            ("2026-12-24 09:30:00.000001+00", Some(start + 1)),
            ("2026-12-24 09:30:00", None),
            ("2026-12-24 09:30:00+03", None),
            ("infinity", None),
            ("0044-03-15 00:00:00+00 BC", None),
            ("12026-12-24 09:30:00+00", None),
        ] {
            assert_eq!(read_time(text), time, "{text}");
        }
    }

    /// Whatever is in a message, reading it ends well.
    #[test]
    fn broken_messages_do_no_harm() {
        let mut row = vec![0, 2];
        for value in ["7", "a text"] {
            add_sized(&mut row, false, |bytes| bytes.extend(value.bytes()));
        }
        let mut columns = vec![0, 2];
        for (name, kind) in [("n", 20_u32), ("t", 25)] {
            add_text(&mut columns, name);
            columns.extend([0; 6]);
            columns.extend(kind.to_be_bytes());
            columns.extend([0; 8]);
        }
        let query = our_query(Wants::AllRows, &["a"], &[]);
        let mut outcome = Outcome::default();
        assert_eq!(outcome.read_columns(Parts(&columns)), Some(()));
        assert_eq!(outcome.read_row(Parts(&row), &query), Some(()));
        assert_eq!(
            outcome.values,
            [Value::Int(7), Value::Text("a text".to_string())]
        );
        for (message, is_row) in [(&columns, false), (&row, true)] {
            for end in 0..message.len() {
                let mut outcome = Outcome::default();
                if is_row {
                    outcome.read_columns(Parts(&columns));
                }
                let mut read = |bytes: &[u8]| match is_row {
                    true => outcome.read_row(Parts(bytes), &query),
                    false => outcome.read_columns(Parts(bytes)),
                };
                assert_eq!(read(&message[..end]), None, "{end}");
                for change in [1, 0x80, 0xff] {
                    let mut changed = message.clone();
                    changed[end] ^= change;
                    let _ = read(&changed);
                }
            }
        }
    }
}
