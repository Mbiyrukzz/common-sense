//! What a server with MySQL wants to hear, and what it says.
//!
//! This is version 10 of its protocol. Each command gets its own answer, whatever became of the
//! one before. Several can go out at once, so one trip to the server and back is enough for a query
//! and its `commit`. If the query does not work, there is nothing to commit.
//!
//! MySQL cannot undo a query that changes a table, and not only its rows. Such a query is always
//! alone, and changes something for good without a `commit`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::digest;
use aws_lc_rs::rsa::{OAEP_SHA1_MGF1SHA1, OaepPublicEncryptingKey, PublicEncryptingKey};
use cns_vm::{Answer, Query, Refused, SqlError, Value, Wants};
use rustls::pki_types::SubjectPublicKeyInfoDer;
use rustls::pki_types::pem::PemObject;

use crate::servers::{
    Connection, Described, Description, Gives, Place, Prepared, Target, Wrong, WrongKind,
    check_wants, dial, not_sent, our_query, why,
};
use crate::sql::{Dialect, TEXT_TOO_LONG, TOO_MANY_BYTES, failed, in_step, new_steps, time_text};
use crate::wire::{Broken, PIECE, Parts, Watch, Wire};

/// A packet starts with three bytes that say how long it is, and one with its number.
const HEAD: usize = 4;

/// How long a packet can be. If it is as long as this, the next one belongs to it as well.
const FULL: usize = (1 << 24) - 1;

/// What both sides can do, see `CLIENT_...` in the source of MySQL.
mod can {
    /// `update` counts all rows that it finds, and not only those that are different afterwards.
    pub const FOUND_ROWS: u32 = 1 << 1;
    pub const LONG_FLAG: u32 = 1 << 2;
    pub const START_WITH_DATABASE: u32 = 1 << 3;
    pub const PROTOCOL_41: u32 = 1 << 9;
    pub const TLS: u32 = 1 << 11;
    pub const SAY_STATUS: u32 = 1 << 13;
    pub const SECURE_PASSWORDS: u32 = 1 << 15;
    pub const CHOOSE_PASSWORD_CHECK: u32 = 1 << 19;
    pub const LONG_PASSWORD_ANSWER: u32 = 1 << 21;
    /// After the columns and the rows, there is no packet that only says that this is the end.
    pub const NO_EOF: u32 = 1 << 24;

    pub const ALL: u32 = FOUND_ROWS
        | LONG_FLAG
        | START_WITH_DATABASE
        | PROTOCOL_41
        | SAY_STATUS
        | SECURE_PASSWORDS
        | CHOOSE_PASSWORD_CHECK
        | LONG_PASSWORD_ANSWER
        | NO_EOF;
}

/// `utf8mb4_0900_ai_ci`, so that all texts are UTF-8.
const UTF8: u8 = 255;

/// What the server says about the connection after each command.
const IN_TRANSACTION: u16 = 1;
const HAS_MORE_ANSWERS: u16 = 8;

/// The kinds of commands.
const QUIT: u8 = 1;
const TEXT: u8 = 3;
const PING: u8 = 14;
const PREPARE: u8 = 22;
const EXECUTE: u8 = 23;
const CLOSE: u8 = 25;

/// How a client shows that it knows the password. This is what MySQL uses since version 8.
const SHA2: &str = "caching_sha2_password";

/// The same, but the server always wants the password itself. Some accounts from version 5 still have
/// this. It can also be for one that does not exist, as MySQL does not say so.
const ALWAYS_WHOLE: &str = "sha256_password";

/// How long an idle connection is trusted. After that, it costs one more trip to be sure that the
/// server is still there.
const TRUSTED: Duration = Duration::from_secs(10);

/// How long it can take to stop a query. After that, the connection is not used any more.
const TO_STOP: Duration = Duration::from_secs(5);

/// How many queries a connection keeps prepared, and how long these can be.
const KEPT: usize = 50;
const LONGEST_KEPT: usize = 64 << 10;

/// How many bytes of rows that nobody wants to read before a new connection is better.
const MOST_SKIPPED: usize = 1 << 20;

/// The rules for each connection. A server can be set up in other ways, and then a query would do
/// something else.
const SETTINGS: &str = "\
    set names utf8mb4, \
    autocommit = 1, \
    completion_type = 'NO_CHAIN', \
    transaction_isolation = 'SERIALIZABLE', \
    transaction_read_only = 1, \
    time_zone = '+00:00', \
    sql_mode = 'ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,STRICT_ALL_TABLES,NO_ZERO_IN_DATE,\
        NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION', \
    innodb_lock_wait_timeout = 10, \
    lock_wait_timeout = 10, \
    max_execution_time = 0, \
    foreign_key_checks = 1, \
    unique_checks = 1, \
    sql_safe_updates = 0, \
    sql_select_limit = default, \
    group_concat_max_len = 4294967295, \
    default_storage_engine = 'InnoDB', \
    lc_messages = 'en_US', \
    lc_time_names = 'en_US'";

const BEGIN: &str = "start transaction read write";

/// Outside of a transaction, nothing can change. These are for a query that has to be alone.
const CAN_CHANGE: &str = "set session transaction read write";
const CANNOT_CHANGE: &str = "set session transaction read only";

const TABLE: &str = "create table if not exists cns_steps (\
    position int primary key, step longtext not null, is_done boolean not null\
    ) engine = InnoDB character set utf8mb4";

/// Only one program at a time can change the tables of a database. All databases of a server have
/// the same names for locks, and these can only have 64 characters.
const LOCK: &str = "select get_lock(concat('cns.', sha1(lower(database()))), 10)";
const UNLOCK: &str = "select release_lock(concat('cns.', sha1(lower(database()))))";

pub struct Mysql {
    wire: Wire,
    target: Arc<Target>,
    /// What the server calls this connection.
    id: u32,
    /// Which server it is, as there can be several at the same address.
    server: String,
    /// The number of the next packet, whoever sends it.
    number: u8,
    /// What is in the last packet that came.
    packet: Vec<u8>,
    /// How long a command can be.
    longest: usize,
    statements: HashMap<String, Statement>,
    /// Counts up, to know which statement was not used for the longest time.
    uses: u64,
    /// The server can forget these.
    unused: Vec<u32>,
    in_transaction: bool,
    /// A transaction starts with the next query.
    will_begin: bool,
    is_ready: bool,
    is_broken: bool,
    idle_since: Instant,
    /// The columns of the next query that the server reads, if somebody wants to know them.
    described: Option<Vec<Described>>,
    last_wrong: Option<Wrong>,
}

/// A query that the server has read already.
#[derive(Clone, Copy)]
struct Statement {
    id: u32,
    places: u16,
    gives_rows: bool,
    /// It has turned out that it changes something.
    changes: bool,
    used: u64,
}

/// What a command in a batch is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    /// Something that we need, and that changes nothing.
    Ours,
    /// A query that can only read.
    Read,
    /// A query in a transaction.
    Change,
    /// A query that changes something for good.
    Alone,
    Commit,
}

impl Purpose {
    fn is_for_good(self) -> bool {
        matches!(self, Purpose::Alone | Purpose::Commit)
    }
}

/// Commands on their way to the server. Only the last one can change something for good.
#[derive(Default)]
struct Batch {
    bytes: Vec<u8>,
    /// What each is for, and the number of the first packet of its answer.
    commands: Vec<(Purpose, u8)>,
    /// How long the longest is.
    longest: usize,
}

/// Adds packets with these bytes, and counts them.
fn add_packets(bytes: &mut Vec<u8>, number: &mut u8, body: &[u8]) {
    let mut rest = body;
    loop {
        let (part, after) = rest.split_at(rest.len().min(FULL));
        bytes.extend(&(part.len() as u32).to_le_bytes()[..3]);
        bytes.push(*number);
        bytes.extend(part);
        *number = number.wrapping_add(1);
        rest = after;
        if part.len() < FULL {
            break;
        }
    }
}

/// Adds a number that takes up more bytes if it is large.
fn add_size(bytes: &mut Vec<u8>, size: usize) {
    let all = (size as u64).to_le_bytes();
    match size {
        0..=250 => bytes.push(size as u8),
        251..=0xffff => {
            bytes.push(0xfc);
            bytes.extend(&all[..2]);
        }
        0x1_0000..=0xff_ffff => {
            bytes.push(0xfd);
            bytes.extend(&all[..3]);
        }
        _ => {
            bytes.push(0xfe);
            bytes.extend(all);
        }
    }
}

fn add_sized(bytes: &mut Vec<u8>, content: &[u8]) {
    add_size(bytes, content.len());
    bytes.extend(content);
}

impl Batch {
    /// Adds a command, which has to be shorter than what a server could ever take.
    fn add(&mut self, purpose: Option<Purpose>, body: &[u8]) {
        let mut number = 0;
        add_packets(&mut self.bytes, &mut number, body);
        self.longest = self.longest.max(body.len());
        // Some have no answer.
        self.commands
            .extend(purpose.map(|purpose| (purpose, number)));
    }

    /// Adds a query without values.
    fn text(&mut self, purpose: Purpose, text: &str) {
        self.add(Some(purpose), &[&[TEXT], text.as_bytes()].concat());
    }

    fn execute(&mut self, purpose: Purpose, statement: &Statement, values: &[Cow<Value>]) {
        let mut body = vec![EXECUTE];
        body.extend(statement.id.to_le_bytes());
        // Gives all rows at once.
        body.push(0);
        body.extend(1_u32.to_le_bytes());
        if !values.is_empty() {
            // Which of them are null. Those are in the query itself.
            body.extend(vec![0; values.len().div_ceil(8)]);
            // Their types follow. These can be others than the last time.
            body.push(1);
            for value in values {
                body.extend([type_of(value), 0]);
            }
            for value in values {
                add_value(&mut body, value);
            }
        }
        self.add(Some(purpose), &body);
    }
}

mod kind {
    pub const TINY: u8 = 1;
    pub const SHORT: u8 = 2;
    pub const LONG: u8 = 3;
    pub const FLOAT: u8 = 4;
    pub const DOUBLE: u8 = 5;
    pub const NULL: u8 = 6;
    pub const TIMESTAMP: u8 = 7;
    pub const LONGLONG: u8 = 8;
    pub const INT24: u8 = 9;
    pub const DATE: u8 = 10;
    pub const TIME: u8 = 11;
    pub const DATETIME: u8 = 12;
    pub const YEAR: u8 = 13;
    pub const BIT: u8 = 16;
    pub const VECTOR: u8 = 242;
    pub const JSON: u8 = 245;
    pub const DECIMAL: u8 = 246;
    pub const BLOB: u8 = 252;
    pub const VAR_STRING: u8 = 253;
    pub const GEOMETRY: u8 = 255;
}

fn type_of(value: &Value) -> u8 {
    match value {
        Value::Int(_) | Value::Bool(_) => kind::LONGLONG,
        Value::Float(_) => kind::DOUBLE,
        Value::Date(_) => kind::DATE,
        Value::Time(_) => kind::DATETIME,
        Value::Decimal(_) => kind::DECIMAL,
        // The query says what it is.
        Value::Json(_) | Value::Text(_) => kind::VAR_STRING,
        Value::Bytes(_) => kind::BLOB,
        Value::Null | Value::Empty(_) => kind::NULL,
    }
}

fn add_value(bytes: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Bool(value) => bytes.extend(i64::from(*value).to_le_bytes()),
        Value::Int(int) => bytes.extend(int.to_le_bytes()),
        Value::Float(float) => bytes.extend(float.to_le_bytes()),
        Value::Decimal(text) | Value::Text(text) | Value::Json(text) => {
            add_sized(bytes, text.as_bytes());
        }
        Value::Bytes(all) => add_sized(bytes, all),
        Value::Date(text) => add_moment(bytes, text),
        Value::Time(time) => add_moment(bytes, &time_text(*time)),
        Value::Null | Value::Empty(_) => unreachable!("these are in the query itself"),
    }
}

/// Adds the numbers in a text such as `2026-12-24` or `2026-12-24T09:30:00.000000Z`.
fn add_moment(bytes: &mut Vec<u8>, text: &str) {
    let numbers = text.split(|c: char| !c.is_ascii_digit());
    let numbers: Vec<u32> = numbers.filter_map(|number| number.parse().ok()).collect();
    let start = bytes.len();
    bytes.push(0);
    for (i, number) in numbers.iter().enumerate() {
        match i {
            0 => bytes.extend((*number as u16).to_le_bytes()),
            1..=5 => bytes.push(*number as u8),
            _ => bytes.extend(number.to_le_bytes()),
        }
    }
    bytes[start] = (bytes.len() - start - 1) as u8;
}

/// What the server says about the values in a column.
#[derive(Clone, Copy)]
struct Column {
    kind: u8,
    is_unsigned: bool,
    /// The texts in it are bytes.
    is_binary: bool,
}

/// Reads a number of which the first byte says how long it is.
fn read_size(parts: &mut Parts) -> Option<u64> {
    let [first] = parts.number()?;
    let count = match first {
        0..=250 => return Some(u64::from(first)),
        0xfc => 2,
        0xfd => 3,
        0xfe => 8,
        _ => return None,
    };
    let mut all = [0; 8];
    all[..count].copy_from_slice(parts.take(count)?);
    Some(u64::from_le_bytes(all))
}

fn read_sized<'a>(parts: &mut Parts<'a>) -> Option<&'a [u8]> {
    let size = read_size(parts)?;
    parts.take(usize::try_from(size).ok()?)
}

impl Column {
    /// Reads the name and the type.
    fn read(mut parts: Parts) -> Option<(String, Column)> {
        // The catalog, the database, and two names of the table.
        for _ in 0..4 {
            read_sized(&mut parts)?;
        }
        let name = String::from_utf8_lossy(read_sized(&mut parts)?).into_owned();
        read_sized(&mut parts)?;
        // How long the rest is.
        read_size(&mut parts)?;
        let characters = u16::from_le_bytes(parts.number()?);
        // How long the values can be.
        parts.take(4)?;
        let [kind] = parts.number()?;
        let flags = u16::from_le_bytes(parts.number()?);
        let column = Column {
            kind,
            is_unsigned: flags & 32 != 0,
            is_binary: characters == 63,
        };
        Some((name, column))
    }

    /// What the program gets for its values.
    fn gives(self) -> Option<Gives> {
        Some(match self.kind {
            kind::NULL => return None,
            kind::TINY
            | kind::SHORT
            | kind::LONG
            | kind::LONGLONG
            | kind::INT24
            | kind::YEAR
            | kind::BIT => Gives::Int,
            kind::FLOAT | kind::DOUBLE => Gives::Float,
            kind::DATE => Gives::Date,
            kind::DATETIME | kind::TIMESTAMP => Gives::Time,
            kind::TIME => Gives::OtherText,
            kind::JSON => Gives::Json,
            kind::DECIMAL => Gives::Decimal,
            kind::GEOMETRY | kind::VECTOR => Gives::Bytes,
            _ if self.is_binary => Gives::Bytes,
            _ => Gives::Text,
        })
    }

    /// Reads a value that is not null. Gives nothing if the server has written something else than
    /// it says.
    fn value(self, parts: &mut Parts, max_text: usize) -> Option<Result<Value, &'static str>> {
        let whole = |signed: i64, unsigned: u64| {
            Some(Ok(match self.is_unsigned {
                true => from_unsigned(unsigned),
                false => Value::Int(signed),
            }))
        };
        match self.kind {
            kind::NULL => return Some(Ok(Value::Null)),
            kind::TINY => {
                let bytes = parts.number()?;
                return whole(
                    i8::from_le_bytes(bytes).into(),
                    u8::from_le_bytes(bytes).into(),
                );
            }
            kind::SHORT | kind::YEAR => {
                let bytes = parts.number()?;
                return whole(
                    i16::from_le_bytes(bytes).into(),
                    u16::from_le_bytes(bytes).into(),
                );
            }
            kind::LONG | kind::INT24 => {
                let bytes = parts.number()?;
                return whole(
                    i32::from_le_bytes(bytes).into(),
                    u32::from_le_bytes(bytes).into(),
                );
            }
            kind::LONGLONG => {
                let bytes = parts.number()?;
                return whole(i64::from_le_bytes(bytes), u64::from_le_bytes(bytes));
            }
            // As a Float, `0.1` should not be 0.10000000149011612.
            kind::FLOAT => {
                let float = f32::from_le_bytes(parts.number()?);
                return Some(Ok(Value::Float(float.to_string().parse().ok()?)));
            }
            kind::DOUBLE => {
                return Some(Ok(Value::Float(f64::from_le_bytes(parts.number()?))));
            }
            kind::DATE | kind::DATETIME | kind::TIMESTAMP => {
                let [size] = parts.number()?;
                let moment = Moment::read(Parts(parts.take(size.into())?))?;
                return Some(Ok(moment.value(self.kind == kind::DATE)));
            }
            kind::TIME => {
                let [size] = parts.number()?;
                let text = read_duration(Parts(parts.take(size.into())?))?;
                return Some(Ok(Value::Text(text)));
            }
            _ => {}
        }
        let bytes = read_sized(parts)?;
        if self.kind == kind::BIT {
            let mut all = [0; 8];
            all[8_usize.checked_sub(bytes.len())?..].copy_from_slice(bytes);
            return Some(Ok(from_unsigned(u64::from_be_bytes(all))));
        }
        let is_text = !self.is_binary || matches!(self.kind, kind::JSON | kind::DECIMAL);
        if !is_text || matches!(self.kind, kind::GEOMETRY | kind::VECTOR) {
            return Some(match bytes.len() > max_text {
                true => Err(TOO_MANY_BYTES),
                false => Ok(Value::Bytes(bytes.to_vec())),
            });
        }
        if bytes.len() > max_text {
            return Some(Err(TEXT_TOO_LONG));
        }
        let Ok(text) = String::from_utf8(bytes.to_vec()) else {
            return Some(Err("this text is not UTF-8"));
        };
        Some(Ok(match self.kind {
            kind::JSON => Value::Json(text),
            kind::DECIMAL => Value::Decimal(without_zeros(text)),
            _ => Value::Text(text),
        }))
    }
}

/// Reads all that a server says about a column.
fn describe(packet: &[u8]) -> Option<Described> {
    let (name, column) = Column::read(Parts(packet))?;
    let mut parts = Parts(packet);
    let mut names = Vec::new();
    // The catalog, the database, the table, its real name, the column, and its real name.
    for _ in 0..6 {
        names.push(String::from_utf8_lossy(read_sized(&mut parts)?).into_owned());
    }
    // How long the rest is, the characters, how long the values can be, and the type.
    read_size(&mut parts)?;
    parts.take(7)?;
    let flags = u16::from_le_bytes(parts.number()?);
    let (real, table) = (names.pop()?, names.swap_remove(3));
    Some(Described {
        name,
        gives: column.gives(),
        from: (!table.is_empty() && !real.is_empty()).then_some((table, real)),
        can_be_null: flags & 1 == 0,
    })
}

/// In a column, all numbers have the same count of digits after the point. If a number only has too
/// many for a Decimal because of zeros at the end, some of these are left out.
fn without_zeros(mut text: String) -> String {
    if text.contains('.') {
        let most = MOST_DIGITS + usize::from(text.starts_with('-')) + 1;
        while text.len() > most && text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    text
}

/// An Int does not go as far as a number without a sign.
fn from_unsigned(number: u64) -> Value {
    match i64::try_from(number) {
        Ok(int) => Value::Int(int),
        Err(_) => Value::Decimal(number.to_string()),
    }
}

/// A date or a time. What is 0 at the end is not in the packet.
struct Moment {
    date: String,
    time: String,
}

impl Moment {
    fn read(mut parts: Parts) -> Option<Self> {
        let ([mut year, mut micros], mut rest) = ([0; 2], [0; 5]);
        if !parts.0.is_empty() {
            year = u16::from_le_bytes(parts.number()?).into();
            [rest[0], rest[1]] = parts.number()?;
        }
        if !parts.0.is_empty() {
            [rest[2], rest[3], rest[4]] = parts.number()?;
        }
        if !parts.0.is_empty() {
            micros = u32::from_le_bytes(parts.number()?);
        }
        let [month, day, hour, minute, second] = rest;
        let is_all = parts.0.is_empty();
        is_all.then(|| Moment {
            date: format!("{year:04}-{month:02}-{day:02}"),
            time: format!("{hour:02}:{minute:02}:{second:02}.{micros:06}"),
        })
    }

    /// Some tables have dates such as `0000-00-00`. These are texts.
    fn value(self, is_date: bool) -> Value {
        let Moment { date, time } = self;
        if is_date {
            return match cns_vm::parse_date(&date) {
                Some(_) => Value::Date(date),
                None => Value::Text(date),
            };
        }
        match cns_vm::parse_time(&format!("{date}T{time}Z")) {
            Some(time) => Value::Time(time),
            None => Value::Text(format!("{date} {time}")),
        }
    }
}

/// Reads a `time`, which can be negative and longer than a day.
fn read_duration(mut parts: Parts) -> Option<String> {
    if parts.0.is_empty() {
        return Some("00:00:00".to_string());
    }
    let [is_negative] = parts.number()?;
    let days = u32::from_le_bytes(parts.number()?);
    let [hours, minutes, seconds] = parts.number()?;
    let sign = if is_negative == 0 { "" } else { "-" };
    let hours = u64::from(days) * 24 + u64::from(hours);
    let mut text = format!("{sign}{hours:02}:{minutes:02}:{seconds:02}");
    if !parts.0.is_empty() {
        let micros = u32::from_le_bytes(parts.number()?);
        text += &format!(".{micros:06}");
    }
    parts.0.is_empty().then_some(text)
}

/// How many digits a Decimal can have.
const MOST_DIGITS: usize = 34;

/// An error, as the server describes it.
#[derive(Debug, Default)]
struct ServerError {
    number: u16,
    /// The same as in other databases.
    state: String,
    message: String,
}

impl ServerError {
    fn read(mut parts: Parts) -> Option<Self> {
        // This says that it is an error.
        parts.take(1)?;
        let number = u16::from_le_bytes(parts.number()?);
        // It is missing before both sides know what the other can do.
        let state = match parts.0.first() {
            Some(b'#') => parts.take(6)?,
            _ => b" ",
        };
        Some(ServerError {
            number,
            state: String::from_utf8_lossy(&state[1..]).into_owned(),
            message: String::from_utf8_lossy(parts.0).into_owned(),
        })
    }

    /// Whether the connection ends with it, although nobody has done anything wrong: the server
    /// stops, somebody has ended the connection, or it has waited for too long.
    fn is_end(&self) -> bool {
        matches!(self.number, 1053 | 1152..=1161 | 1184 | 3169 | 4031)
            || self.state.starts_with("08")
    }

    fn wrong(&self) -> Wrong {
        let kind = match self.number {
            1146 => WrongKind::NoTable,
            1054 => WrongKind::NoColumn,
            1305 => WrongKind::NoFunction,
            1064 => WrongKind::Grammar,
            // It could be one of two columns, or belongs to no group.
            1052 | 1055 | 1056 | 1111 | 1140 => WrongKind::Words,
            1295 => WrongKind::CannotRead,
            _ => WrongKind::Other,
        };
        // The messages are always in English, see `SETTINGS`.
        let between = |start: &str, end: &str| {
            let (_, rest) = self.message.split_once(start)?;
            Some(rest.rsplit_once(end)?.0.to_string())
        };
        Wrong {
            kind,
            name: match kind {
                WrongKind::NoTable => between("Table '", "' doesn't exist"),
                WrongKind::NoColumn => between("Unknown column '", "' in '"),
                WrongKind::NoFunction => between("FUNCTION ", " does not exist"),
                _ => None,
            },
            place: match (kind, between("to use near '", "' at line ")) {
                (WrongKind::Grammar, Some(rest)) => Place::Rest(rest),
                _ => Place::Unknown,
            },
        }
    }

    /// The table and the index of which each row has to be different.
    fn index(&self) -> Option<&str> {
        if !matches!(self.number, 1062 | 1586 | 1859) {
            return None;
        }
        // The value comes before it, and can have the same words in it.
        let (_, index) = self.message.rsplit_once("for key '")?;
        index.strip_suffix('\'')
    }

    /// The column that this is about. The value comes before it, or there is no column.
    fn column(&self) -> Option<&str> {
        let (before, row) = self.message.rsplit_once("' at row ")?;
        let (_, column) = before.rsplit_once(" for column '")?;
        row.bytes().all(|c| c.is_ascii_digit()).then_some(column)
    }
}

/// Values are only in the messages of some errors. These are said in other words.
impl From<ServerError> for SqlError {
    fn from(error: ServerError) -> Self {
        if let Some(index) = error.index() {
            return SqlError::Exists(index.to_string());
        }
        let ServerError { number, state, .. } = &error;
        match number {
            // A trigger of the database can say this in its own words.
            _ if state == "45000" => SqlError::NotAllowed(error.message),
            1048 | 1169 | 1216 | 1217 | 1364 | 1369 | 1451 | 1452 | 1644 | 3819 => {
                SqlError::NotAllowed(error.message)
            }
            1557 | 1761 | 1762 => {
                let why = "this would lead to rows that have to be different, but are the same";
                SqlError::NotAllowed(why.to_string())
            }
            1205 => SqlError::Again("something was locked for 10 seconds".to_string()),
            1213 | 1412 | 1615 | 1637 | 3572 => SqlError::Again(error.message),
            _ if state.starts_with("40") => SqlError::Again(error.message),
            // These have no value in them, but the column, or where something is wrong in JSON.
            1264 | 1265 | 1365 | 1406 | 3140..=3158 => failed(error.message),
            1292 | 1300 | 1366 | 1367 | 1411 | 1525 | 1526 | 1690 | 3854 => {
                failed(match (error.column(), number) {
                    (Some(column), _) => format!("a value does not fit for the column `{column}`"),
                    (None, 1690) => "a number is out of range".to_string(),
                    (None, 1526) => "a value does not belong to any partition".to_string(),
                    (None, _) => "a value does not fit for its type".to_string(),
                })
            }
            _ if state.starts_with("22") => failed(format!(
                "a value cannot be used like this (error {number} of MySQL)"
            )),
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

impl From<SqlError> for Trouble {
    fn from(error: SqlError) -> Self {
        Trouble::Other(error.into())
    }
}

/// What came of a batch.
#[derive(Default)]
struct Outcome {
    /// Missing if the query gives no rows.
    columns: Option<Vec<String>>,
    kinds: Vec<Column>,
    values: Vec<Value>,
    /// How many bytes these take up.
    size: usize,
    changed: u64,
    is_committed: bool,
    /// The query has ended the transaction that it was in.
    has_ended: bool,
    error: Option<Trouble>,
}

impl Outcome {
    /// Nothing if the row is not what the server says.
    fn read_row(&mut self, mut parts: Parts, query: &Query) -> Option<()> {
        parts.take(1)?;
        // Which values are null. The first two bits are for something else.
        let nulls = parts.take((self.kinds.len() + 2).div_ceil(8))?;
        for (i, column) in self.kinds.iter().enumerate() {
            let is_null = nulls[(i + 2) / 8] >> ((i + 2) % 8) & 1 == 1;
            let value = match is_null {
                true => Ok(Value::Null),
                false => column.value(&mut parts, query.max_text)?,
            };
            match value {
                Ok(value) => {
                    self.size += value.size();
                    self.values.push(value);
                }
                Err(why) => {
                    let columns = self.columns.as_deref().unwrap_or_default();
                    let why = format!("{}: {why}", columns[i]);
                    self.error = Some(failed(why).into());
                    return Some(());
                }
            }
        }
        parts.0.is_empty().then_some(())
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

fn not_mysql() -> Broken {
    Broken::Lost("it does not speak the language of MySQL".to_string())
}

/// For something that has to happen even if nobody waits for it any more.
fn at_most(time: Duration) -> Watch<'static> {
    Watch {
        is_gone: &|| false,
        until: Some(Instant::now() + time),
    }
}

/// What the server says first.
struct Hello {
    version: String,
    id: u32,
    /// Something that is different each time, for the password.
    nonce: Vec<u8>,
    can: u32,
}

impl Hello {
    fn read(mut parts: Parts) -> Option<Self> {
        if parts.number()? != [10] {
            return None;
        }
        let version = parts.text()?.into_owned();
        let id = u32::from_le_bytes(parts.number()?);
        let mut nonce = parts.take(8)?.to_vec();
        parts.take(1)?;
        let [a, b] = parts.number()?;
        // How it writes texts, and the status.
        parts.take(3)?;
        let [c, d] = parts.number()?;
        // How long the nonce is, and room for later.
        parts.take(11)?;
        nonce.extend(parts.take(12)?);
        Some(Hello {
            version,
            id,
            nonce,
            can: u32::from_le_bytes([a, b, c, d]),
        })
    }

    /// Why this server cannot be used.
    fn problem(&self) -> Option<&'static str> {
        if self.version.to_ascii_lowercase().contains("mariadb") {
            return Some("this is MariaDB, which does not work like MySQL any more");
        }
        let numbers = self.version.split(|c: char| !c.is_ascii_digit());
        let numbers: Vec<u32> = numbers.map_while(|number| number.parse().ok()).collect();
        if numbers < vec![8, 0, 19] {
            return Some("this version of MySQL is too old; it has to be 8.0.19 or newer");
        }
        let needed = can::ALL & !can::FOUND_ROWS & !can::LONG_FLAG;
        (self.can & needed != needed).then_some("this server cannot do what a program needs")
    }
}

fn sha256(parts: &[&[u8]]) -> digest::Digest {
    let mut context = digest::Context::new(&digest::SHA256);
    for part in parts {
        context.update(part);
    }
    context.finish()
}

/// Shows that this knows the password, to a server that knows it as well.
fn prove(password: &str, nonce: &[u8]) -> Vec<u8> {
    if password.is_empty() {
        return Vec::new();
    }
    let once = sha256(&[password.as_bytes()]);
    let twice = sha256(&[once.as_ref()]);
    let mask = sha256(&[twice.as_ref(), nonce]);
    let bytes = once.as_ref().iter().zip(mask.as_ref());
    bytes.map(|(a, b)| a ^ b).collect()
}

/// The password, so that only who has made this key can read it.
fn lock_up(password: &str, nonce: &[u8], key: &[u8]) -> Option<Vec<u8>> {
    let key = SubjectPublicKeyInfoDer::from_pem_slice(key).ok()?;
    let key = OaepPublicEncryptingKey::new(PublicEncryptingKey::from_der(&key).ok()?).ok()?;
    let password = password.bytes().chain([0]).zip(nonce.iter().cycle());
    let password: Vec<u8> = password.map(|(a, b)| a ^ b).collect();
    let mut locked = vec![0; key.ciphertext_size()];
    let size = key.encrypt(&OAEP_SHA1_MGF1SHA1, &password, &mut locked, None);
    let size = size.ok()?.len();
    locked.truncate(size);
    Some(locked)
}

impl Mysql {
    /// Connects to the server, and signs in.
    pub fn connect(target: &Arc<Target>, watch: Watch) -> Result<Self, SqlError> {
        Self::start(dial(target, watch)?, target, watch)
    }

    fn start(wire: Wire, target: &Arc<Target>, watch: Watch) -> Result<Self, SqlError> {
        let mut mysql = Mysql {
            wire,
            target: Arc::clone(target),
            id: 0,
            server: String::new(),
            number: 0,
            packet: Vec::new(),
            // Until the server has said more.
            longest: FULL,
            statements: HashMap::new(),
            uses: 0,
            unused: Vec::new(),
            in_transaction: false,
            will_begin: false,
            is_ready: false,
            is_broken: false,
            idle_since: Instant::now(),
            described: None,
            last_wrong: None,
        };
        let wrong = |why: &str| failed(target.cannot_connect(why));
        let later = |why: &str| SqlError::NotSent(target.cannot_connect(why));
        match mysql.sign_in(watch) {
            Ok(()) => {
                mysql.is_ready = true;
                Ok(mysql)
            }
            Err(Trouble::Server(error)) => Err(match error.number {
                // Another time, there can be room again.
                1040 | 1203 | 1226 => later(&error.message),
                _ if error.is_end() => later(&error.message),
                3159 => wrong("it wants a secure connection; add `?ssl-mode=required` to the URL"),
                // The name, the password or the database is wrong, so trying again is of no use.
                _ => wrong(&error.message),
            }),
            Err(Trouble::Other(Refused::Error(SqlError::NotSent(why)))) => Err(later(&why)),
            Err(Trouble::Other(Refused::Error(SqlError::Failed(why)))) => Err(wrong(&why)),
            Err(Trouble::Other(Refused::Error(error))) => Err(error),
            Err(Trouble::Other(_)) => Err(later("no room")),
        }
    }

    fn sign_in(&mut self, watch: Watch) -> Result<(), Trouble> {
        self.introduce(watch)?;
        self.idle_since = Instant::now();
        let mut settings = Batch::default();
        settings.text(Purpose::Ours, SETTINGS);
        self.run_batch(settings, None, watch)?;
        let ask = "select @@max_allowed_packet, @@server_uuid";
        let about = self.ours(&[ask], &[], watch).map_err(Trouble::Other)?;
        let [Value::Int(longest), Value::Text(server)] = &about[..] else {
            return Err(not_sent(not_mysql()).into());
        };
        // All that comes with a packet has to fit in as well.
        self.longest = usize::try_from(*longest).unwrap_or(0).saturating_sub(HEAD);
        self.server.clone_from(server);
        Ok(())
    }

    /// Says who this is, and shows that it knows the password.
    fn introduce(&mut self, watch: Watch) -> Result<(), Trouble> {
        let broken = |broken| Trouble::from(not_sent(broken));
        self.next(FULL, false, watch).map_err(broken)?;
        if let Some(0xff) = self.packet.first() {
            return Err(self
                .error()
                .map_or_else(|| broken(not_mysql()), Trouble::Server));
        }
        let hello = Hello::read(Parts(&self.packet)).ok_or_else(|| broken(not_mysql()))?;
        if let Some(problem) = hello.problem() {
            return Err(failed(problem).into());
        }
        self.id = hello.id;
        let target = Arc::clone(&self.target);
        let mut can = can::ALL;
        if target.database.is_empty() {
            can &= !can::START_WITH_DATABASE;
        }
        // This is the start of every answer.
        let start = |can: u32| {
            let mut answer = can.to_le_bytes().to_vec();
            answer.extend((1_u32 << 30).to_le_bytes());
            answer.push(UTF8);
            answer.extend([0; 23]);
            answer
        };
        if target.needs_tls(&self.wire) {
            if hello.can & can::TLS == 0 {
                return Err(broken(Broken::Lost("it has no TLS".to_string())));
            }
            can |= can::TLS;
            self.say(&start(can), watch).map_err(broken)?;
            let tls = target.tls().map_err(|why| broken(Broken::Lost(why)))?;
            self.wire.secure(tls, watch).map_err(broken)?;
        }
        let password = target.password.as_deref().unwrap_or_default();
        let mut nonce = hello.nonce;
        let mut answer = start(can);
        answer.extend(target.user.bytes().chain([0]));
        add_sized(&mut answer, &prove(password, &nonce));
        if can & can::START_WITH_DATABASE != 0 {
            answer.extend(target.database.bytes().chain([0]));
        }
        answer.extend(SHA2.bytes().chain([0]));
        self.say(&answer, watch).map_err(broken)?;

        let mut has_asked = false;
        loop {
            self.next(FULL, false, watch).map_err(broken)?;
            let answer = match &self.packet[..] {
                [0x00, ..] => return Ok(()),
                [0xff, ..] => {
                    return Err(self
                        .error()
                        .map_or_else(|| broken(not_mysql()), Trouble::Server));
                }
                [0xfe, rest @ ..] => {
                    let is_whole;
                    (nonce, is_whole) = self.other_check(rest)?;
                    match is_whole {
                        false => prove(password, &nonce),
                        true if password.is_empty() => vec![0],
                        true if self.wire.is_secure() => password.bytes().chain([0]).collect(),
                        true => {
                            has_asked = true;
                            vec![1]
                        }
                    }
                }
                // The proof was right, and it says so in the next packet.
                [1, 3] => continue,
                // Now and then, the server wants the password itself.
                [1, 4] if password.is_empty() => {
                    return Err(failed("it wants a password").into());
                }
                [1, 4] if self.wire.is_secure() => password.bytes().chain([0]).collect(),
                // Its key, to lock up the password.
                [1, 4] if !has_asked => {
                    has_asked = true;
                    vec![2]
                }
                [1, key @ ..] if has_asked => lock_up(password, &nonce, key)
                    .ok_or_else(|| failed("it has no good key for the password"))?,
                _ => return Err(broken(not_mysql())),
            };
            self.say(&answer, watch).map_err(broken)?;
        }
    }

    /// The server wants to check the password in another way than it has said first. Gives the
    /// new nonce, and whether it wants the password itself.
    fn other_check(&self, wanted: &[u8]) -> Result<(Vec<u8>, bool), Trouble> {
        let mut parts = Parts(wanted);
        let name = parts.text().unwrap_or_default();
        if name != SHA2 && name != ALWAYS_WHOLE {
            let old = "it keeps the password in an old way that is not safe any more";
            return Err(failed(match &*name {
                "mysql_native_password" | "mysql_old_password" | "" => {
                    format!("{old}; set it again there, with `identified with {SHA2} by '...'`")
                }
                _ => format!("it wants to check the password in an unknown way: `{name}`"),
            })
            .into());
        }
        let nonce = parts.0.strip_suffix(&[0]).unwrap_or(parts.0);
        match nonce.len() {
            20 => Ok((nonce.to_vec(), name == ALWAYS_WHOLE)),
            _ => Err(not_sent(not_mysql()).into()),
        }
    }

    /// Sends a packet that is not a command.
    fn say(&mut self, body: &[u8], watch: Watch) -> Result<(), Broken> {
        let mut bytes = Vec::new();
        add_packets(&mut bytes, &mut self.number, body);
        self.wire.send(&bytes, watch).map_err(|(broken, _)| broken)
    }

    /// Reads the next packet, and gives how many bytes it has. If there are more than `most`, only
    /// the start stays, and with `stops`, the rest was not read.
    fn next(&mut self, most: usize, stops: bool, watch: Watch) -> Result<usize, Broken> {
        self.packet.clear();
        // It should not stay as large as the largest value that ever came.
        self.packet.shrink_to(MOST_SKIPPED);
        let mut size = 0;
        loop {
            let head = self.wire.take(HEAD, watch)?;
            let mut left = usize::from(head[0]) | usize::from(head[1]) << 8;
            left |= usize::from(head[2]) << 16;
            if head[3] != self.number {
                return Err(not_mysql());
            }
            self.number = self.number.wrapping_add(1);
            let is_last = left < FULL;
            while left > 0 {
                let piece = self.wire.take(left.min(PIECE), watch)?;
                left -= piece.len();
                size += piece.len();
                if self.packet.len() < most {
                    self.packet.extend(piece);
                } else if stops {
                    return Ok(size);
                }
            }
            if is_last {
                return Ok(size);
            }
        }
    }

    /// Reads the error that is in the last packet.
    fn error(&self) -> Option<Box<ServerError>> {
        ServerError::read(Parts(&self.packet)).map(Box::new)
    }

    /// A new batch. It starts with what the server can forget, apart from the statement that this
    /// batch needs.
    fn batch(&mut self, needed: Option<&Statement>) -> Batch {
        let mut batch = Batch::default();
        let needed = needed.map(|statement| statement.id);
        for id in self.unused.extract_if(.., |id| Some(*id) != needed) {
            batch.add(None, &[&[CLOSE], &id.to_le_bytes()[..]].concat());
        }
        batch
    }

    /// If the server has ended the connection, it is better to know that before something goes out
    /// that can change something.
    fn look_for_news(&mut self) -> Result<(), Broken> {
        if !self.wire.has_news() {
            return Ok(());
        }
        // It can also be something that is only for TLS, and then nothing comes.
        let soon = at_most(Duration::from_millis(100));
        let head = match self.wire.see(HEAD, soon) {
            Err(Broken::Late) => return Ok(()),
            other => other?,
        };
        // Nobody has asked for it, so it can have any number.
        self.number = head[3];
        self.next(FULL, false, soon)?;
        let said = self.error().map(|error| error.message);
        Err(said.map_or_else(not_mysql, Broken::Lost))
    }

    /// Sends a batch, and reads all that comes of it. `query` is for the rows.
    fn run_batch(
        &mut self,
        batch: Batch,
        query: Option<&Query>,
        watch: Watch,
    ) -> Result<Outcome, Trouble> {
        self.send(&batch, watch)?;
        let mut outcome = Outcome::default();
        for &(purpose, number) in &batch.commands {
            self.number = number;
            let Err(broken) = self.read_answer(purpose, &mut outcome, query, watch) else {
                continue;
            };
            self.give_up(&broken);
            // If the query did not work, there was nothing to commit.
            return Err(match outcome.error {
                // Somebody has ended the connection, and not only this query.
                Some(Trouble::Server(error)) if error.number != 1317 => Trouble::Server(error),
                Some(Trouble::Other(refused)) => Trouble::Other(refused),
                None if batch.changes_for_good() => SqlError::NoAnswer(why(broken)).into(),
                _ => not_sent(broken).into(),
            });
        }
        self.idle_since = Instant::now();
        match outcome.error.take() {
            Some(error) => Err(error),
            None => Ok(outcome),
        }
    }

    fn send(&mut self, batch: &Batch, watch: Watch) -> Result<(), Trouble> {
        if batch.longest > self.longest {
            let longest = self.longest;
            return Err(failed(format!(
                "this query is longer than the {longest} bytes that the server takes; its \
                 `max_allowed_packet` says so"
            ))
            .into());
        }
        let is_for_good = batch.changes_for_good();
        if is_for_good && let Err(broken) = self.look_for_news() {
            self.is_broken = true;
            return Err(not_sent(broken).into());
        }
        let sent = self.wire.send(&batch.bytes, watch);
        sent.map_err(|(broken, has_arrived)| {
            self.is_broken = true;
            // If this is true, it can have happened, and nobody knows.
            match is_for_good && has_arrived {
                true => SqlError::NoAnswer(why(broken)).into(),
                false => not_sent(broken).into(),
            }
        })
    }

    /// The connection cannot go on, as nobody has read all that the server says.
    fn give_up(&mut self, broken: &Broken) {
        match broken {
            Broken::Gone if self.is_ready => self.stop(),
            _ => self.is_broken = true,
        }
    }

    /// Reads all that the server says about one command.
    fn read_answer(
        &mut self,
        purpose: Purpose,
        outcome: &mut Outcome,
        query: Option<&Query>,
        watch: Watch,
    ) -> Result<(), Broken> {
        let is_query = matches!(purpose, Purpose::Read | Purpose::Change | Purpose::Alone);
        self.next(FULL, false, watch)?;
        match self.packet.first() {
            Some(0x00) => {
                let changed = self.read_end()?;
                match purpose {
                    Purpose::Change => outcome.has_ended = !self.in_transaction,
                    Purpose::Commit => outcome.is_committed = !self.in_transaction,
                    _ => {}
                }
                if is_query {
                    outcome.changed += changed;
                }
                return Ok(());
            }
            Some(0xff) => return self.read_error(purpose, outcome),
            // It wants a file.
            None | Some(0xfb) => return Err(not_mysql()),
            Some(_) => {}
        }
        let count = {
            let mut parts = Parts(&self.packet);
            let count = read_size(&mut parts).filter(|_| parts.0.is_empty());
            count.ok_or_else(not_mysql)?
        };
        let mut columns = Vec::new();
        for _ in 0..count {
            self.next(FULL, false, watch)?;
            let (name, column) = Column::read(Parts(&self.packet)).ok_or_else(not_mysql)?;
            columns.push(name);
            outcome.kinds.push(column);
        }
        outcome.columns = Some(columns);
        let Some(query) = query else {
            return Err(not_mysql());
        };
        self.read_rows(purpose, outcome, query, watch)
    }

    fn read_rows(
        &mut self,
        purpose: Purpose,
        outcome: &mut Outcome,
        query: &Query,
        watch: Watch,
    ) -> Result<(), Broken> {
        // Each value takes up more in the program than here. This is the rest of a row.
        let around = 1 + (outcome.kinds.len() + 2).div_ceil(8);
        let mut skipped = 0;
        loop {
            let has_enough = outcome.error.is_some()
                || query.wants == Wants::Nothing
                || query.wants == Wants::FirstRow && !outcome.values.is_empty();
            let most = match has_enough {
                true => PIECE,
                false => (query.room - outcome.size).saturating_add(around),
            };
            let size = self.next(most, !has_enough, watch)?;
            match self.packet.first() {
                // A row can start with the same byte, but only if it is very long.
                Some(0xfe) if size < FULL => {
                    self.read_end()?;
                    outcome.has_ended = purpose == Purpose::Change && !self.in_transaction;
                    return Ok(());
                }
                // The program has got what it wanted before this.
                Some(0xff) if purpose == Purpose::Read && has_enough && outcome.error.is_none() => {
                    return Ok(());
                }
                Some(0xff) => return self.read_error(purpose, outcome),
                _ if has_enough => {
                    skipped += size;
                    // Nobody knows how many there are. Outside of a transaction, nobody needs to.
                    if purpose == Purpose::Read && skipped > MOST_SKIPPED {
                        self.is_broken = true;
                        return Ok(());
                    }
                }
                _ if size > most => outcome.error = Some(Trouble::Other(Refused::NoRoom)),
                Some(0x00) => {
                    let row = Parts(&self.packet);
                    outcome.read_row(row, query).ok_or_else(not_mysql)?;
                    if outcome.size > query.room {
                        outcome.error = Some(Trouble::Other(Refused::NoRoom));
                    }
                }
                // As text, which is only for queries that cannot be prepared.
                _ => {
                    let why = "MySQL cannot give the rows of a query like this one";
                    outcome.error = Some(failed(why).into());
                }
            }
            // The program ends, so there is no need to read the rest.
            if let Some(Trouble::Other(Refused::NoRoom)) = outcome.error {
                return Err(Broken::Lost(String::new()));
            }
        }
    }

    /// Reads that a command has worked. Gives how many rows have changed.
    fn read_end(&mut self) -> Result<u64, Broken> {
        let mut parts = Parts(&self.packet);
        let mut read = || {
            parts.take(1)?;
            let changed = read_size(&mut parts)?;
            // The number that a new row has got.
            read_size(&mut parts)?;
            Some((changed, u16::from_le_bytes(parts.number()?)))
        };
        let (changed, status) = read().ok_or_else(not_mysql)?;
        if status & HAS_MORE_ANSWERS != 0 {
            return Err(not_mysql());
        }
        self.in_transaction = status & IN_TRANSACTION != 0;
        Ok(changed)
    }

    fn read_error(&mut self, purpose: Purpose, outcome: &mut Outcome) -> Result<(), Broken> {
        let error = self.error().ok_or_else(not_mysql)?;
        if error.is_end() {
            // Only for these, it can have happened anyway.
            if !purpose.is_for_good() && outcome.error.is_none() {
                outcome.error = Some(SqlError::NotSent(error.message.clone()).into());
            }
            return Err(Broken::Lost(error.message));
        }
        // What went wrong first is the reason for the others.
        outcome.error.get_or_insert(Trouble::Server(error));
        Ok(())
    }

    /// Lets the server read a query, if it does not know it yet.
    fn prepare(&mut self, query: &Prepared, watch: Watch) -> Result<Statement, Trouble> {
        self.uses += 1;
        let used = self.uses;
        if let Some(statement) = self.statements.get_mut(&query.text) {
            statement.used = used;
            return Ok(*statement);
        }
        // This does not change anything yet, but MySQL already says no if it could not do so.
        let is_outside = !self.in_transaction;
        let mut batch = self.batch(None);
        if is_outside {
            batch.text(Purpose::Ours, CAN_CHANGE);
        }
        let body = [&[PREPARE], query.text.as_bytes()].concat();
        batch.add(Some(Purpose::Ours), &body);
        if is_outside {
            batch.text(Purpose::Ours, CANNOT_CHANGE);
        }
        self.send(&batch, watch)?;
        let mut outcome = Outcome::default();
        let mut read = || {
            if is_outside {
                self.number = 1;
                self.read_answer(Purpose::Ours, &mut outcome, None, watch)?;
            }
            // The query can be so long that it takes several packets.
            self.number = batch.commands[usize::from(is_outside)].1;
            let statement = self.read_statement(used, watch)?;
            if is_outside {
                self.number = 1;
                self.read_answer(Purpose::Ours, &mut outcome, None, watch)?;
            }
            Ok(statement)
        };
        let statement = match read() {
            Ok(statement) => statement?,
            Err(broken) => {
                self.give_up(&broken);
                return Err(not_sent(broken).into());
            }
        };
        if let Some(error) = outcome.error {
            // It could still be able to change something.
            self.is_broken = true;
            return Err(error);
        }
        if usize::from(statement.places) != query.values.len() {
            self.unused.push(statement.id);
            return Err(failed("a value in a query is written as `${...}`").into());
        }
        if query.is_about_rows && query.text.len() <= LONGEST_KEPT {
            self.keep(&query.text, statement);
        } else {
            self.unused.push(statement.id);
        }
        Ok(statement)
    }

    fn read_statement(
        &mut self,
        used: u64,
        watch: Watch,
    ) -> Result<Result<Statement, Trouble>, Broken> {
        self.next(FULL, false, watch)?;
        if let Some(0xff) = self.packet.first() {
            let error = self.error().ok_or_else(not_mysql)?;
            return match error.is_end() {
                true => Err(Broken::Lost(error.message)),
                false => Ok(Err(Trouble::Server(error))),
            };
        }
        let mut parts = Parts(&self.packet);
        let mut read = || {
            let [0] = parts.number()? else { return None };
            Some(Statement {
                id: u32::from_le_bytes(parts.number()?),
                gives_rows: parts.number()? != [0, 0],
                places: u16::from_le_bytes(parts.number()?),
                changes: false,
                used,
            })
        };
        let statement = read().ok_or_else(not_mysql)?;
        let columns = u16::from_le_bytes([self.packet[5], self.packet[6]]);
        // It describes all of them, but the answer does that again.
        for i in 0..usize::from(statement.places) + usize::from(columns) {
            self.next(FULL, false, watch)?;
            if let Some(all) = &mut self.described
                && i >= usize::from(statement.places)
            {
                all.push(describe(&self.packet).ok_or_else(not_mysql)?);
            }
        }
        Ok(Ok(statement))
    }

    /// Keeps a query for the next time, instead of the one that was not used for the longest time.
    fn keep(&mut self, text: &str, statement: Statement) {
        if self.statements.len() >= KEPT {
            let oldest = self.statements.iter().min_by_key(|(_, one)| one.used);
            let oldest = oldest.map(|(text, _)| text.clone());
            let oldest = oldest.and_then(|text| self.statements.remove(&text));
            self.unused.extend(oldest.map(|one| one.id));
        }
        self.statements.insert(text.to_string(), statement);
    }

    /// Finds out more about an error, for the program.
    fn explain(&mut self, trouble: Trouble, watch: Watch) -> Refused {
        match trouble {
            Trouble::Other(refused) => refused,
            Trouble::Server(error) => {
                self.last_wrong = Some(error.wrong());
                let columns = error.index().map(str::to_string);
                let columns = columns.and_then(|index| self.columns(&index, watch));
                match columns {
                    Some(columns) => SqlError::Exists(columns).into(),
                    None => SqlError::from(*error).into(),
                }
            }
        }
    }

    /// The columns of an index, such as `users.email`. MySQL only gives the name of the index.
    fn columns(&mut self, index: &str, watch: Watch) -> Option<String> {
        let (table, index) = index.split_once('.')?;
        if self.is_broken {
            return None;
        }
        let ask = [
            "select column_name from information_schema.statistics where table_schema = database() \
             and table_name = ",
            " and index_name = ",
            " order by seq_in_index",
        ];
        let values = [Value::Text(table.into()), Value::Text(index.into())];
        let columns = self.ours(&ask, &values, watch).ok()?;
        let columns = columns.iter().map(|column| match column {
            Value::Text(column) => Some(format!("{table}.{column}")),
            // It is about something that comes out of the columns.
            _ => None,
        });
        let columns: Vec<String> = columns.collect::<Option<_>>()?;
        (!columns.is_empty()).then(|| columns.join(", "))
    }

    /// Asks for something that changes nothing.
    fn ours(
        &mut self,
        texts: &[&str],
        values: &[Value],
        watch: Watch,
    ) -> Result<Vec<Value>, Refused> {
        let query = our_query(Wants::AllRows, texts, values);
        let query = Prepared::unchecked(Dialect::Mysql, &query)?;
        let asked = self.only_read(&query, watch);
        let outcome = asked.map_err(|trouble| match trouble {
            Trouble::Server(error) => SqlError::from(*error).into(),
            Trouble::Other(refused) => refused,
        })?;
        Ok(outcome.values)
    }

    fn only_read(&mut self, query: &Prepared, watch: Watch) -> Result<Outcome, Trouble> {
        let statement = self.prepare(query, watch)?;
        let mut batch = self.batch(Some(&statement));
        batch.execute(Purpose::Read, &statement, &query.values);
        self.run_batch(batch, Some(query.query), watch)
    }

    /// Carries out a query that MySQL cannot undo.
    fn alone(&mut self, query: &Prepared, watch: Watch) -> Result<Answer, Refused> {
        let statement = match self.prepare(query, watch) {
            Ok(statement) => Some(statement),
            // Some can only be sent as they are, such as those for triggers.
            Err(Trouble::Server(error)) if error.number == 1295 => {
                if !query.values.is_empty() {
                    return Err(failed("MySQL takes no values in a query like this one").into());
                }
                None
            }
            Err(trouble) => return Err(self.explain(trouble, watch)),
        };
        if let Some(statement) = statement {
            let wants = query.query.wants;
            check_wants(wants, statement.gives_rows || wants != Wants::Nothing)?;
        }
        let mut batch = self.batch(statement.as_ref());
        batch.text(Purpose::Ours, CAN_CHANGE);
        match statement {
            Some(statement) => batch.execute(Purpose::Alone, &statement, &query.values),
            None => batch.text(Purpose::Alone, &query.text),
        }
        let result = self.run_batch(batch, Some(query.query), watch);
        let result = result.map_err(|trouble| self.explain(trouble, watch));
        if !self.is_broken {
            let mut batch = self.batch(None);
            batch.text(Purpose::Ours, CANNOT_CHANGE);
            let is_back = self.run_batch(batch, None, at_most(TO_STOP));
            self.is_broken |= is_back.is_err();
        }
        Ok(result?.answer(query.query.wants)?)
    }

    /// Stops the query that runs now. For that, one has to connect once more, and end the first
    /// connection. The new one takes its place.
    fn stop(&mut self) {
        self.is_broken = true;
        let watch = at_most(TO_STOP);
        let Ok(to) = self.wire.to() else { return };
        let Ok(wire) = Wire::connect(to, TO_STOP) else {
            return;
        };
        let Ok(mut other) = Self::start(wire, &self.target, watch) else {
            return;
        };
        // On another server, this would be the number of somebody else.
        if other.server != self.server {
            return other.say_goodbye();
        }
        let mut batch = Batch::default();
        batch.text(Purpose::Ours, &format!("kill {}", self.id));
        // It can also be gone already.
        let _ = other.run_batch(batch, None, watch);
        *self = other;
    }

    fn say_goodbye(self) {
        if !self.is_broken {
            let mut last = Batch::default();
            last.add(None, &[QUIT]);
            self.wire.close(&last.bytes);
        }
    }

    /// The steps that this database has had, and whether they are done. It cannot undo a part of
    /// them, so a program can end in the middle of one.
    fn steps_had(&mut self, watch: Watch) -> Result<(Vec<String>, Vec<bool>), Refused> {
        let is_there = "select count(*) from information_schema.tables \
                        where table_schema = database() and table_name = 'cns_steps'";
        if self.ours(&[is_there], &[], watch)? != [Value::Int(1)] {
            return Ok(Default::default());
        }
        let steps = "select step, is_done from cns_steps order by position";
        let steps = self.ours(&[steps], &[], watch)?;
        let steps = steps.chunks(2).map(|step| match step {
            [Value::Text(step), is_done] => (step.clone(), *is_done == Value::Int(1)),
            _ => (String::new(), true),
        });
        Ok(steps.unzip())
    }

    fn carry_out(&mut self, steps: &[&str], watch: Watch) -> Result<(), Refused> {
        let (had, are_done) = self.steps_had(watch)?;
        // Nobody works on it now, as this has the lock.
        if let Some(i) = are_done.iter().position(|is_done| !is_done) {
            let position = i + 1;
            return Err(failed(format!(
                "a program has ended in the middle of step {position}, and MySQL cannot undo it, so \
                 nobody knows whether it is done. Have a look at the database. If it is done: \
                 `update cns_steps set is_done = true where position = {position}`. If not: \
                 `delete from cns_steps where position = {position}`"
            ))
            .into());
        }
        let new = new_steps(&had, steps)?;
        self.our_change(&[TABLE], &[], false, watch)?;
        for (step, position) in new.iter().zip(had.len() + 1..) {
            self.step(step, position, watch)
                .map_err(|error| in_step(position, error))?;
        }
        Ok(())
    }

    fn step(&mut self, step: &str, position: usize, watch: Watch) -> Result<(), Refused> {
        let texts = [step];
        let query = our_query(Wants::Nothing, &texts, &[]);
        let query = Prepared::new(Dialect::Mysql, &query, false)?;
        let position = Value::Int(position as i64);
        let row = [
            position.clone(),
            Value::Text(step.to_string()),
            Value::Bool(query.is_about_rows),
        ];
        let insert = ["insert into cns_steps values (", ", ", ", ", ")"];
        // It can be undone, so both or none of them happen.
        if query.is_about_rows {
            self.begin();
            self.change(&query, watch)?;
            self.our_change(&insert, &row, true, watch)?;
            return self.commit(watch);
        }
        self.our_change(&insert, &row, false, watch)?;
        let position = [position];
        let (text, result) = match self.alone(&query, watch) {
            Ok(_) => (
                "update cns_steps set is_done = true where position = ",
                Ok(()),
            ),
            // Nobody knows what has happened. Or nothing has, but there is no way to say so.
            Err(error @ Refused::Error(SqlError::NoAnswer(_) | SqlError::NotSent(_))) => {
                return Err(error);
            }
            Err(error) => ("delete from cns_steps where position = ", Err(error)),
        };
        self.our_change(&[text, ""], &position, false, watch)?;
        result
    }

    /// Changes something for ourselves.
    fn our_change(
        &mut self,
        texts: &[&str],
        values: &[Value],
        in_transaction: bool,
        watch: Watch,
    ) -> Result<(), Refused> {
        let query = our_query(Wants::Nothing, texts, values);
        let query = Prepared::new(Dialect::Mysql, &query, in_transaction)?;
        let result = match in_transaction {
            true => self.change(&query, watch),
            false => self.run(&query, watch),
        };
        result.map(|_| ())
    }
}

impl Batch {
    fn changes_for_good(&self) -> bool {
        let last = self.commands.last();
        last.is_some_and(|(purpose, _)| purpose.is_for_good())
    }
}

impl Connection for Mysql {
    fn is_usable(&mut self) -> bool {
        if self.is_broken || self.in_transaction || self.wire.has_news() {
            return false;
        }
        if self.idle_since.elapsed() < TRUSTED {
            return true;
        }
        let mut batch = Batch::default();
        batch.add(Some(Purpose::Ours), &[PING]);
        self.run_batch(batch, None, at_most(TO_STOP)).is_ok()
    }

    fn read(&mut self, query: &Prepared, watch: Watch) -> Result<(Answer, bool), Refused> {
        let wants = query.query.wants;
        if !query.is_about_rows {
            return Ok((self.alone(query, watch)?, false));
        }
        let known = self.statements.get(&query.text);
        if !known.is_some_and(|statement| statement.changes) {
            match self.only_read(query, watch) {
                Ok(outcome) => return Ok((outcome.answer(wants)?, false)),
                // It wants to change something, and nothing has happened yet.
                Err(Trouble::Server(error)) if error.number == 1792 => {}
                Err(trouble) => return Err(self.explain(trouble, watch)),
            }
            if let Some(statement) = self.statements.get_mut(&query.text) {
                statement.changes = true;
                check_wants(wants, statement.gives_rows)?;
            }
        }
        self.begin();
        Ok((self.change(query, watch)?, true))
    }

    fn run(&mut self, query: &Prepared, watch: Watch) -> Result<Answer, Refused> {
        if !query.is_about_rows {
            return self.alone(query, watch);
        }
        let statement = self.prepare(query, watch);
        let statement = statement.map_err(|trouble| self.explain(trouble, watch))?;
        // Otherwise, it could change something first.
        check_wants(query.query.wants, statement.gives_rows)?;
        let mut batch = self.batch(Some(&statement));
        batch.text(Purpose::Ours, BEGIN);
        batch.execute(Purpose::Change, &statement, &query.values);
        batch.text(Purpose::Commit, "commit");
        let result = self.run_batch(batch, Some(query.query), watch);
        let outcome = result.map_err(|trouble| self.explain(trouble, watch))?;
        Ok(outcome.answer(query.query.wants)?)
    }

    fn begin(&mut self) {
        self.will_begin = true;
    }

    fn change(&mut self, query: &Prepared, watch: Watch) -> Result<Answer, Refused> {
        let statement = self.prepare(query, watch);
        let statement = statement.map_err(|trouble| self.explain(trouble, watch))?;
        let mut batch = self.batch(Some(&statement));
        if std::mem::take(&mut self.will_begin) {
            batch.text(Purpose::Ours, BEGIN);
        }
        batch.execute(Purpose::Change, &statement, &query.values);
        let result = self.run_batch(batch, Some(query.query), watch);
        let outcome = result.map_err(|trouble| self.explain(trouble, watch))?;
        if outcome.has_ended {
            let why = "this query has ended the transaction, so a part of it can stay";
            return Err(failed(why).into());
        }
        Ok(outcome.answer(query.query.wants)?)
    }

    fn commit(&mut self, watch: Watch) -> Result<(), Refused> {
        // There was no query in it.
        if std::mem::take(&mut self.will_begin) {
            return Ok(());
        }
        let mut batch = Batch::default();
        batch.text(Purpose::Commit, "commit");
        let result = self.run_batch(batch, None, watch);
        let outcome = result.map_err(|trouble| self.explain(trouble, watch))?;
        match outcome.is_committed {
            true => Ok(()),
            false => Err(failed("the server has not ended this transaction").into()),
        }
    }

    fn roll_back(&mut self) {
        self.will_begin = false;
        if self.is_broken || !self.in_transaction {
            return;
        }
        let mut batch = Batch::default();
        batch.text(Purpose::Ours, "rollback");
        let is_back = self.run_batch(batch, None, at_most(TO_STOP));
        self.is_broken |= is_back.is_err() || self.in_transaction;
    }

    fn catch_up(&mut self, steps: &[&str], watch: Watch) -> Result<(), Refused> {
        let (had, are_done) = self.steps_had(watch)?;
        // If one is not done, another program can be in the middle of it.
        if are_done.iter().all(|is_done| *is_done) && new_steps(&had, steps)?.is_empty() {
            return Ok(());
        }
        // Other programs can start at the same time, and only one of them can do it.
        if self.ours(&[LOCK], &[], watch)? != [Value::Int(1)] {
            let why = "another program has worked on the tables for 10 seconds";
            return Err(SqlError::Again(why.to_string()).into());
        }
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
        self.id
    }

    fn set_look(&mut self, look: Duration) {
        self.wire.set_look(look);
    }

    fn order(&mut self, texts: &[&str], watch: Watch) -> Result<(), Refused> {
        let mut batch = self.batch(None);
        if std::mem::take(&mut self.will_begin) {
            batch.text(Purpose::Ours, BEGIN);
        }
        for text in texts {
            batch.text(Purpose::Ours, text);
        }
        let result = self.run_batch(batch, None, watch);
        result.map_err(|trouble| self.explain(trouble, watch))?;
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
        // If the server knows it already, it would not describe it again.
        if let Some(statement) = self.statements.remove(&query.text) {
            self.unused.push(statement.id);
        }
        self.described = Some(Vec::new());
        let statement = self.prepare(query, watch);
        let columns = self.described.take();
        let statement = statement.map_err(|trouble| self.explain(trouble, watch))?;
        Ok(Description {
            columns: columns.filter(|_| statement.gives_rows),
            places: Vec::new(),
        })
    }

    fn last_wrong(&mut self) -> Option<Wrong> {
        self.last_wrong.take()
    }

    fn close(self: Box<Self>) {
        self.say_goodbye();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_shown_by_its_hash() {
        // Calculated with Python.
        let nonce: Vec<u8> = (1..=20).collect();
        let proof = prove("secret", &nonce);
        let proof: String = proof.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(
            proof,
            "746ebe205d56a0707acb3e796e834e0dd7b1d61743b26bd5202c7a623230c7c9"
        );
        assert_eq!(prove("", &nonce), []);
        // Nobody else could read the password if this went wrong.
        assert_eq!(lock_up("secret", &nonce, b"no key"), None);
    }

    #[test]
    fn long_content_takes_several_packets() {
        for (size, sizes) in [
            (0, vec![0]),
            (5, vec![5]),
            (FULL - 1, vec![FULL - 1]),
            // The end is only clear with a packet that is not full.
            (FULL, vec![FULL, 0]),
            (FULL + 1, vec![FULL, 1]),
            (2 * FULL, vec![FULL, FULL, 0]),
        ] {
            let (mut bytes, mut number) = (Vec::new(), 254);
            add_packets(&mut bytes, &mut number, &vec![7; size]);
            let mut parts = Parts(&bytes);
            for (i, &size) in sizes.iter().enumerate() {
                let [a, b, c, count] = parts.number().unwrap();
                assert_eq!(u32::from_le_bytes([a, b, c, 0]) as usize, size);
                assert_eq!(count, 254_u8.wrapping_add(i as u8));
                assert!(parts.take(size).unwrap().iter().all(|&byte| byte == 7));
            }
            assert!(parts.0.is_empty());
            assert_eq!(number, 254_u8.wrapping_add(sizes.len() as u8));
        }
    }

    #[test]
    fn sizes_go_both_ways() {
        for (size, count) in [
            (0, 1),
            (250, 1),
            (251, 3),
            (0xffff, 3),
            (0x1_0000, 4),
            (0xff_ffff, 4),
            (0x100_0000, 9),
            (usize::MAX, 9),
        ] {
            let mut bytes = Vec::new();
            add_size(&mut bytes, size);
            assert_eq!(bytes.len(), count, "{size}");
            assert_eq!(read_size(&mut Parts(&bytes)), Some(size as u64));
            // The end is missing.
            assert_eq!(read_size(&mut Parts(&bytes[..count - 1])), None);
        }
        // These are not sizes.
        assert_eq!(read_size(&mut Parts(&[0xfb])), None);
        assert_eq!(read_size(&mut Parts(&[0xff, 1, 2])), None);
    }

    fn column(kind: u8) -> Column {
        Column {
            kind,
            is_unsigned: false,
            is_binary: false,
        }
    }

    /// Reads one value, which has to use up all bytes.
    fn value(column: Column, bytes: &[u8]) -> Option<Result<Value, &'static str>> {
        let mut parts = Parts(bytes);
        let value = column.value(&mut parts, 5)?;
        assert!(parts.0.is_empty(), "{bytes:?}");
        Some(value)
    }

    #[test]
    fn numbers_keep_their_sign() {
        let unsigned = |kind| Column {
            is_unsigned: true,
            ..column(kind)
        };
        for (kind, count) in [
            (kind::TINY, 1),
            (kind::SHORT, 2),
            (kind::INT24, 4),
            (kind::LONG, 4),
            (kind::LONGLONG, 8),
        ] {
            let bytes = vec![0xff; count];
            assert_eq!(value(column(kind), &bytes), Some(Ok(Value::Int(-1))));
            let most = u64::MAX >> (64 - 8 * count);
            let most = match i64::try_from(most) {
                Ok(most) => Value::Int(most),
                Err(_) => Value::Decimal("18446744073709551615".to_string()),
            };
            assert_eq!(value(unsigned(kind), &bytes), Some(Ok(most)));
            assert_eq!(value(column(kind), &bytes[1..]), None);
        }
        let bytes = 0.1_f32.to_le_bytes();
        assert_eq!(
            value(column(kind::FLOAT), &bytes),
            Some(Ok(Value::Float(0.1)))
        );
        let bits = value(column(kind::BIT), &[2, 1, 2]);
        assert_eq!(bits, Some(Ok(Value::Int(258))));
        assert_eq!(
            value(column(kind::BIT), &[9, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
            None
        );
    }

    #[test]
    fn texts_are_not_bytes() {
        let bytes = Column {
            is_binary: true,
            ..column(kind::VAR_STRING)
        };
        let text = |column, text: &[u8]| {
            let mut bytes = Vec::new();
            add_sized(&mut bytes, text);
            value(column, &bytes).unwrap()
        };
        let varchar = column(kind::VAR_STRING);
        assert_eq!(text(varchar, b"hello"), Ok(Value::Text("hello".into())));
        assert!(text(varchar, b"longer").is_err_and(|why| why.contains("longer")));
        assert!(text(varchar, &[0xff]).is_err_and(|why| why.contains("UTF-8")));
        for column in [bytes, column(kind::GEOMETRY), column(kind::VECTOR)] {
            assert_eq!(text(column, &[0, 0xff]), Ok(Value::Bytes(vec![0, 0xff])));
            assert!(text(column, b"longer").is_err_and(|why| why.contains("more bytes")));
        }
        // The server says that these are bytes as well.
        let json = Column {
            kind: kind::JSON,
            ..bytes
        };
        assert_eq!(text(json, b"[1]"), Ok(Value::Json("[1]".into())));
        let decimal = Column {
            kind: kind::DECIMAL,
            ..bytes
        };
        assert_eq!(text(decimal, b"1.50"), Ok(Value::Decimal("1.50".into())));
        // More is said than there is.
        assert_eq!(value(varchar, &[3, b'a']), None);
    }

    #[test]
    fn decimals_lose_only_zeros() {
        for (long, short) in [
            ("1.500", "1.500".to_string()),
            ("100", "100".to_string()),
            (
                &format!("1.5{}", "0".repeat(40)),
                format!("1.5{}", "0".repeat(32)),
            ),
            (
                &format!("-1.5{}", "0".repeat(40)),
                format!("-1.5{}", "0".repeat(32)),
            ),
            (&format!("{}.00", "1".repeat(34)), "1".repeat(34)),
            // This is too long, and it is not for us to round it.
            (&"1".repeat(40), "1".repeat(40)),
            (
                &format!("0.{}", "3".repeat(40)),
                format!("0.{}", "3".repeat(40)),
            ),
        ] {
            assert_eq!(without_zeros(long.to_string()), short);
        }
    }

    #[test]
    fn times_go_both_ways() {
        let date = Value::Date("2026-12-24".to_string());
        let mut bytes = Vec::new();
        add_value(&mut bytes, &date);
        assert_eq!(bytes, [4, 0xea, 7, 12, 24]);
        assert_eq!(value(column(kind::DATE), &bytes), Some(Ok(date)));

        let time = cns_vm::parse_time("2026-12-24T09:30:05.000007Z").unwrap();
        let mut bytes = Vec::new();
        add_value(&mut bytes, &Value::Time(time));
        assert_eq!(bytes, [11, 0xea, 7, 12, 24, 9, 30, 5, 7, 0, 0, 0]);
        let read = value(column(kind::DATETIME), &bytes);
        assert_eq!(read, Some(Ok(Value::Time(time))));

        // What is 0 at the end can be missing.
        for (bytes, text) in [
            (&[4, 0xea, 7, 12, 24][..], "2026-12-24T00:00:00Z"),
            (&[7, 0xea, 7, 12, 24, 9, 30, 0], "2026-12-24T09:30:00Z"),
        ] {
            let time = cns_vm::parse_time(text).unwrap();
            let read = value(column(kind::TIMESTAMP), bytes);
            assert_eq!(read, Some(Ok(Value::Time(time))));
        }
        let text = |text: &str| Some(Ok(Value::Text(text.to_string())));
        assert_eq!(value(column(kind::DATE), &[0]), text("0000-00-00"));
        assert_eq!(value(column(kind::DATE), &[3, 0xea, 7, 12]), None);
        for (bytes, duration) in [
            (&[0][..], "00:00:00"),
            (&[8, 0, 0, 0, 0, 0, 9, 30, 5], "09:30:05"),
            (&[8, 1, 1, 0, 0, 0, 1, 0, 0], "-25:00:00"),
            (&[12, 0, 0, 0, 0, 0, 0, 0, 1, 7, 0, 0, 0], "00:00:01.000007"),
        ] {
            assert_eq!(value(column(kind::TIME), bytes), text(duration));
        }
    }

    fn error(number: u16, state: &str, message: &str) -> ServerError {
        let mut bytes = vec![0xff];
        bytes.extend(number.to_le_bytes());
        bytes.extend(format!("#{state}{message}").bytes());
        ServerError::read(Parts(&bytes)).unwrap()
    }

    #[test]
    fn errors_say_which_columns_but_no_values() {
        let same = |message| SqlError::from(error(1062, "23000", message));
        for (message, index) in [
            ("Duplicate entry 'a' for key 'users.name'", "users.name"),
            // The value looks like the rest.
            (
                "Duplicate entry 'x' for key 'y.z'' for key 'users.name'",
                "users.name",
            ),
            ("Duplicate entry 'a' for key 'it's'", "it's"),
        ] {
            assert_eq!(same(message), SqlError::Exists(index.to_string()));
        }
        let failed = |why: &str| SqlError::Failed(why.to_string());
        for (number, state, message, wanted) in [
            (
                1366,
                "HY000",
                "Incorrect integer value: 'secret' for column 'n' at row 1",
                failed("a value does not fit for the column `n`"),
            ),
            (
                1366,
                "HY000",
                "Incorrect integer value: 'secret' for column 'x' at row 9' for column 'n' at row 1",
                failed("a value does not fit for the column `n`"),
            ),
            (
                1292,
                "22007",
                "Truncated incorrect DOUBLE value: 'secret'",
                failed("a value does not fit for its type"),
            ),
            (
                1690,
                "22003",
                "BIGINT value is out of range in '(5 + 9223372036854775807)'",
                failed("a number is out of range"),
            ),
            (
                1205,
                "HY000",
                "Lock wait timeout exceeded; try restarting transaction",
                SqlError::Again("something was locked for 10 seconds".to_string()),
            ),
            (1213, "40001", "a", SqlError::Again("a".to_string())),
            (3101, "40000", "a", SqlError::Again("a".to_string())),
            (3819, "HY000", "a", SqlError::NotAllowed("a".to_string())),
            (1644, "45000", "a", SqlError::NotAllowed("a".to_string())),
            (1146, "42S02", "a", failed("a")),
        ] {
            assert_eq!(SqlError::from(error(number, state, message)), wanted);
        }
        let SqlError::Failed(why) = error(1210, "22999", "secret").into() else {
            panic!()
        };
        assert!(why.contains("1210") && !why.contains("secret"), "{why}");
    }

    #[test]
    fn some_errors_are_the_end() {
        for number in [1053, 1158, 1161, 1184, 3169, 4031] {
            assert!(error(number, "HY000", "a").is_end(), "{number}");
        }
        assert!(error(1, "08S01", "a").is_end());
        for number in [1062, 1205, 1213, 1317, 1792] {
            assert!(!error(number, "HY000", "a").is_end(), "{number}");
        }
        // Before the server knows who this is, there is no state.
        let early = ServerError::read(Parts(b"\xff\x10\x04Too many connections")).unwrap();
        assert_eq!((early.number, &*early.state), (1040, ""));
        assert_eq!(early.message, "Too many connections");
        assert!(ServerError::read(Parts(&[0xff, 1])).is_none());
    }

    fn hello(version: &str, can: u32) -> Vec<u8> {
        let [a, b, c, d] = can.to_le_bytes();
        let mut bytes = vec![10];
        bytes.extend(version.bytes().chain([0]));
        bytes.extend(7_u32.to_le_bytes());
        bytes.extend(b"12345678\0");
        bytes.extend([a, b, UTF8, 2, 0, c, d, 21]);
        bytes.extend([0; 10]);
        bytes.extend(b"123456789012\0");
        bytes.extend(SHA2.bytes().chain([0]));
        bytes
    }

    #[test]
    fn only_some_servers_can_be_used() {
        let all = can::ALL | can::TLS;
        let bytes = hello("8.4.7", all);
        let read = Hello::read(Parts(&bytes)).unwrap();
        assert_eq!((read.id, read.can), (7, all));
        assert_eq!(read.nonce, b"12345678123456789012");
        for (version, can, problem) in [
            ("8.4.7", all, None),
            ("8.0.19", all, None),
            ("8.0.36-0ubuntu0.22.04.1", all, None),
            ("9.0.0", all, None),
            ("8.0.18", all, Some("too old")),
            ("5.7.44-log", all, Some("too old")),
            ("11.4.2-MariaDB-ubu2404", all, Some("MariaDB")),
            ("5.5.5-10.11.2-MariaDB", all, Some("MariaDB")),
            ("8.4.7", all & !can::NO_EOF, Some("cannot do")),
        ] {
            let hello = Hello::read(Parts(&hello(version, can))).unwrap();
            let is_right = match (hello.problem(), problem) {
                (Some(said), Some(wanted)) => said.contains(wanted),
                (said, wanted) => said == wanted,
            };
            assert!(is_right, "{version}: {:?}", hello.problem());
        }
        // Too short, or an older version of the protocol.
        for size in 0..40 {
            assert!(Hello::read(Parts(&bytes[..size])).is_none(), "{size}");
        }
        assert!(Hello::read(Parts(&[&[9], &bytes[1..]].concat())).is_none());
    }
}
