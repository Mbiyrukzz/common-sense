//! SQLite, as programs use it.

use std::cell::Cell;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cns_vm::{Answer, Query, Random, Refused, SqlError, Value, Wants};
use rusqlite::config::DbConfig;
use rusqlite::functions::{Context, FunctionFlags};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::types::{Value as Stored, ValueRef};
use rusqlite::{Connection, Error, ErrorCode, Statement, params_from_iter};

use crate::calls::Call;
use crate::sql::{
    Dialect, PREFIX, TEXT_TOO_LONG, TOO_MANY_BYTES, failed, in_step, new_steps, render, time_text,
};

/// How many instructions of SQLite there are between two looks at the budget.
const LOOK_AFTER: u16 = 1_000;

/// How many bytes a database can grow in a simulated run.
const ROOM: i64 = 1 << 30;

/// The same while compiling.
const LITTLE_ROOM: i64 = 64 << 20;

/// The longest text that SQLite can have, unless it is built differently.
const LONGEST: usize = 1_000_000_000;

/// What a query gives that is not in a transaction.
pub enum Asked {
    Answer(Answer),
    /// It changes something and gives rows. So it needs a transaction, which only stays if the
    /// program can read the rows. Nothing has happened yet.
    NeedsTransaction,
}

/// What a connection is for.
#[derive(Clone, Copy)]
pub enum Kind<'a> {
    /// A simulated run, where random numbers and times have to be the same each time.
    Simulated(&'a Simulated),
    /// To find mistakes while compiling, without a file. Otherwise the same as in a simulated run.
    Check(&'a Simulated),
    /// A real run, with a file that nobody needs afterwards.
    Memory,
    /// A real run. What is on the disk after a sync of the log is safe. SQLite itself only does
    /// this before it copies the log into the database, so whoever writes has to do it as well.
    File,
}

/// What can be seen of a query without carrying it out.
pub struct Look {
    /// The names of the columns that it gives. One that comes from a table as it is also has the type that it
    /// has there, in capital letters.
    pub columns: Vec<(String, Option<String>)>,
    /// All columns that it needs, with their tables in front. See `State::uses`.
    pub uses: Vec<(String, String)>,
    /// The table that it writes to.
    pub changes: Option<String>,
}

/// A connection to a database.
pub struct Sqlite {
    connection: Connection,
    state: Shared,
    /// Changes with each change of a table, index and so on.
    version: Cell<i64>,
    /// Whether there was a query since `begin` that can change something.
    has_written: Cell<bool>,
}

/// What the functions need that SQLite calls while a query runs. All of that happens in the
/// same thread, but the crate cannot know this.
type Shared = Arc<Mutex<State>>;

struct State {
    /// The query is one of ours, which can do everything.
    is_ours: bool,
    /// What the clock shows.
    now: i64,
    /// How many instructions there can be, and were.
    steps: u64,
    used: u64,
    /// The call that it is for. If that is gone, it stops.
    call: Option<Arc<Call>>,
    /// Why the query cannot be used.
    denied: Option<&'static str>,
    /// Where in its text the mistake is, if SQLite says so.
    wrong_at: Option<usize>,
    /// The tables that the query makes.
    new_tables: Vec<String>,
    /// Which columns the query looks at or changes, with their tables. Only if somebody wants to know. If it
    /// is only about the table, the column has no name.
    uses: Option<Vec<(String, String)>>,
    /// The first table that the query writes to.
    changes: Option<String>,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What all databases of a run have in common.
pub struct Simulated {
    /// Another database, only for its functions. They do what ours do for any other time.
    dates: Arc<Mutex<Connection>>,
    random: Arc<Mutex<Numbers>>,
}

/// Random numbers, and whether anything was done with them.
struct Numbers {
    random: Random,
    used: bool,
}

impl Numbers {
    fn next(&mut self) -> u64 {
        self.used = true;
        self.random.number()
    }
}

impl Simulated {
    pub fn new(seed: u64) -> Result<Self, SqlError> {
        let dates = Connection::open_in_memory().map_err(|error| failed(error.to_string()))?;
        Ok(Simulated {
            dates: Arc::new(Mutex::new(dates)),
            random: Arc::new(Mutex::new(Numbers {
                random: Random::new(seed),
                used: false,
            })),
        })
    }

    /// True if there was a query that needed the seed.
    pub fn has_used_seed(&self) -> bool {
        lock(&self.random).used
    }
}

impl Sqlite {
    /// Opens a database, or makes a new one.
    pub fn open(path: &Path, kind: Kind) -> Result<Self, SqlError> {
        let state = State {
            is_ours: true,
            now: 0,
            steps: u64::MAX,
            used: 0,
            call: None,
            denied: None,
            wrong_at: None,
            new_tables: Vec::new(),
            uses: None,
            changes: None,
        };
        let state = Arc::new(Mutex::new(state));
        let open = || {
            let mut connection = Connection::open(path)?;
            // In a simulated run, nobody else could go on in the meantime. In a real one, others
            // have to be able to stop the waiting.
            connection.busy_timeout(Duration::ZERO)?;
            // Otherwise, a wrong name in quotes is a text.
            connection.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)?;
            connection.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DDL, false)?;
            connection.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
            // It takes much longer to wait for the disk.
            let sync = match kind {
                Kind::File => "normal; pragma checkpoint_fullfsync = on",
                Kind::Simulated(_) | Kind::Check(_) | Kind::Memory => "off",
            };
            // This is the first that looks into the file.
            connection.execute_batch(&format!(
                "pragma synchronous = {sync}; pragma foreign_keys = on"
            ))?;
            let mode = "pragma journal_mode = wal";
            let mode = connection.query_row(mode, (), |row| row.get::<_, String>(0))?;
            let number = |name| pragma(&connection, name);
            // Also opens the log.
            let pages = number("page_count")?;
            let simulated = match kind {
                Kind::Simulated(simulated) => Some((simulated, ROOM)),
                Kind::Check(simulated) => Some((simulated, LITTLE_ROOM)),
                Kind::Memory | Kind::File => None,
            };
            if let Some((simulated, room)) = simulated {
                let most = pages + room / number("page_size")?.max(1);
                connection.execute_batch(&format!("pragma max_page_count = {most}"))?;
                // Sorting can need a file, however small the database is. With a limit for all memory, it
                // does not need one.
                if number("hard_heap_limit")? > 0 {
                    connection.execute_batch("pragma temp_store = memory")?;
                }
                replace_functions(&connection, &state, simulated)?;
            }
            let shared = Arc::clone(&state);
            connection.authorizer(Some(move |about: AuthContext| allowed(&about, &shared)))?;
            let shared = Arc::clone(&state);
            let look = move || {
                let mut state = lock(&shared);
                if state.is_ours {
                    return false;
                }
                state.used += u64::from(LOOK_AFTER);
                state.used > state.steps || state.call.as_ref().is_some_and(|call| call.is_gone())
            };
            connection.progress_handler(LOOK_AFTER.into(), Some(look))?;
            let version = Cell::new(pragma(&connection, "schema_version")?);
            Ok((connection, version, mode))
        };
        let (connection, version, mode) = open().map_err(|error| what_is_wrong(&error))?;
        // The others would have to wait for each other all the time.
        if mode != "wal" && !matches!(kind, Kind::Check(_)) {
            return Err(failed("SQLite cannot have a log for it where it is"));
        }
        Ok(Sqlite {
            connection,
            state,
            version,
            has_written: Cell::new(false),
        })
    }

    /// From now on, queries are for this call.
    pub fn watch(&self, call: &Arc<Call>) {
        lock(&self.state).call = Some(Arc::clone(call));
    }

    /// Carries out the steps that this database has not had yet, all or none. Tells if there
    /// were any.
    pub fn catch_up(&self, steps: &[&str], now: i64) -> Result<bool, Refused> {
        self.carry_out_steps(steps, now, u64::MAX)
            .map_err(|(position, error)| match position {
                Some(position) => in_step(position, error),
                None => error,
            })
    }

    /// The same, where each step can take only so much work. An error comes with the number of the
    /// step, counted from 1, if it is about one.
    pub fn carry_out_steps(
        &self,
        steps: &[&str],
        now: i64,
        work: u64,
    ) -> Result<bool, (Option<usize>, Refused)> {
        let at = Cell::new(None);
        let result = self.do_steps(steps, now, work, &at);
        result.map_err(|error| (at.get(), error))
    }

    /// `at` is the number of the step that it is at.
    fn do_steps(
        &self,
        steps: &[&str],
        now: i64,
        work: u64,
        at: &Cell<Option<usize>>,
    ) -> Result<bool, Refused> {
        let had = self.steps_had().map_err(|error| what_is_wrong(&error))?;
        let new = new_steps(&had, steps)?;
        if new.is_empty() {
            return Ok(false);
        }
        // To change some things about a table, one has to make a new one and remove the old one.
        // With the keys on, that would remove all rows that refer to it. This does nothing
        // inside of a transaction.
        self.ours("pragma foreign_keys = off")?;
        let result = self.in_transaction(|| {
            self.ours(
                "create table if not exists cns_steps \
                 (position integer primary key, step text not null) strict",
            )?;
            for (step, position) in new.iter().zip(had.len() + 1..) {
                at.set(Some(position));
                self.step(step, now, work)?;
                at.set(None);
                let _ours = self.as_ours();
                let values = (position as i64, step);
                self.connection
                    .execute("insert into cns_steps values (?1, ?2)", values)
                    .map_err(|error| what_is_wrong(&error))?;
            }
            self.check_keys()
        });
        self.ours("pragma foreign_keys = on")?;
        match result {
            Ok(()) => Ok(true),
            Err(Refused::NoRoom | Refused::NoSteps) if at.get().is_none() => {
                Err(failed("the steps take too much memory or time").into())
            }
            Err(other) => Err(other),
        }
    }

    fn steps_had(&self) -> rusqlite::Result<Vec<String>> {
        let _ours = self.as_ours();
        let is_there = self.has_table("cns_steps", false)?;
        if !is_there {
            return Ok(Vec::new());
        }
        let all = "select step from cns_steps order by position";
        let mut statement = self.connection.prepare(all)?;
        let steps = statement.query_map((), |row| row.get(0))?;
        steps.collect()
    }

    fn step(&self, step: &str, now: i64, work: u64) -> Result<(), Refused> {
        let query = Query {
            wants: Wants::Nothing,
            texts: vec![step],
            values: &[],
            room: LONGEST,
            max_text: 0,
            steps: work,
        };
        self.carry_out(&query, now, |run| run()).map(|_| ())
    }

    /// What `foreign_keys` would have done for each change.
    fn check_keys(&self) -> Result<(), Refused> {
        let _ours = self.as_ours();
        let find = "select \"table\", parent from pragma_foreign_key_check limit 1";
        let mut statement = self
            .connection
            .prepare(find)
            .map_err(|error| what_is_wrong(&error))?;
        let first = statement.query_row((), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        });
        match first {
            Err(Error::QueryReturnedNoRows) => Ok(()),
            Err(error) => Err(what_is_wrong(&error).into()),
            Ok((from, to)) => {
                let why = format!(
                    "after the new steps, a row in `{from}` would refer to one in `{to}` that is \
                     not there"
                );
                Err(failed(why).into())
            }
        }
    }

    /// Carries out a query. All of it happens, or nothing.
    pub fn ask(&self, query: &Query, now: i64) -> Result<Asked, Refused> {
        let gives_rows = query.wants != Wants::Nothing;
        let mut needs_transaction = false;
        let answer = self.carry_out(query, now, |run| {
            needs_transaction = gives_rows;
            match gives_rows {
                true => Ok(Answer::default()),
                false => self.in_transaction(run),
            }
        })?;
        Ok(match needs_transaction {
            true => Asked::NeedsTransaction,
            false => Asked::Answer(answer),
        })
    }

    /// Carries out a query after `begin`. If there is an error, a part of it can have happened.
    pub fn ask_within(&self, query: &Query, now: i64) -> Result<Answer, Refused> {
        self.carry_out(query, now, |run| run())
    }

    /// Starts a transaction, unless another connection has one that changes something.
    pub fn begin(&self) -> Result<(), Refused> {
        self.has_written.set(false);
        let _ours = self.as_ours();
        let begun = self.connection.execute_batch("begin immediate");
        begun.map_err(|error| match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy) => Refused::Busy,
            _ => what_is_wrong(&error).into(),
        })
    }

    pub fn commit(&self) -> Result<(), SqlError> {
        self.ours("commit")
    }

    /// Whether anything can have changed since `begin`.
    pub fn has_written(&self) -> bool {
        self.has_written.get()
    }

    /// Undoes everything since `begin`. Some errors have already done this.
    pub fn roll_back(&self) -> Result<(), SqlError> {
        match self.connection.is_autocommit() {
            true => Ok(()),
            false => self.ours("rollback"),
        }
    }

    /// Copies the log into the database and starts with an empty one. Gives false if others still
    /// need the log after `patience`.
    pub fn empty_log(&self, patience: Duration) -> bool {
        let _ours = self.as_ours();
        let _ = self.connection.busy_timeout(patience);
        let empty = "pragma wal_checkpoint(truncate)";
        let is_busy = self.connection.query_row(empty, (), |row| row.get(0));
        let _ = self.connection.busy_timeout(Duration::ZERO);
        is_busy == Ok(false)
    }

    /// Tells whether there are other tables than when this was called the last time.
    pub fn has_new_tables(&self) -> bool {
        let _ours = self.as_ours();
        let version = pragma(&self.connection, "schema_version").unwrap_or(-1);
        self.version.replace(version) != version
    }

    /// `change` gets what changes something, and decides about the transaction.
    fn carry_out(
        &self,
        query: &Query,
        now: i64,
        change: impl FnOnce(&mut dyn FnMut() -> Result<Answer, Refused>) -> Result<Answer, Refused>,
    ) -> Result<Answer, Refused> {
        let (text, values) = render(Dialect::Sqlite, &query.texts, query.values)?;
        let mut statement = self.prepare(query, &text, values.len(), now)?;
        let refused = |error| self.refused(&error);
        match (query.wants, statement.column_count()) {
            (Wants::Nothing, 1..) => {
                let why = "this query gives rows, so it needs `all` or `first`";
                return Err(failed(why).into());
            }
            (Wants::AllRows | Wants::FirstRow, 0) => {
                return Err(failed("this query gives no rows, so it needs `run`").into());
            }
            _ => {}
        }
        for (value, i) in values.iter().zip(1..) {
            bind(&mut statement, i, value).map_err(refused)?;
        }
        let mut answer = if statement.readonly() {
            self.run(&mut statement, query)?
        } else {
            let mut known = Vec::new();
            let new = lock(&self.state).new_tables.clone();
            for name in new {
                let _ours = self.as_ours();
                if self.has_table(&name, false).map_err(refused)? {
                    known.push(name);
                }
            }
            change(&mut || {
                self.has_written.set(true);
                let before = self.connection.total_changes();
                let mut answer = self.run(&mut statement, query)?;
                if self.connection.total_changes() != before {
                    answer.changed = self.connection.changes();
                }
                self.only_strict(&known)?;
                Ok(answer)
            })?
        };
        answer.steps = lock(&self.state).used;
        Ok(answer)
    }

    /// Reads a query without doing anything. This finds most of what can be wrong with it.
    fn prepare(
        &self,
        query: &Query,
        text: &str,
        values: usize,
        now: i64,
    ) -> Result<Statement<'_>, Refused> {
        let mut state = lock(&self.state);
        *state = State {
            is_ours: false,
            now,
            steps: query.steps,
            used: 0,
            call: state.call.take(),
            denied: None,
            wrong_at: None,
            new_tables: Vec::new(),
            uses: state.uses.take(),
            changes: None,
        };
        drop(state);
        // With less, not even a table could be made.
        let longest = query.room.clamp(1 << 20, LONGEST);
        let refused = |error| self.refused(&error);
        self.connection
            .set_limit(Limit::SQLITE_LIMIT_LENGTH, longest as i32)
            .map_err(refused)?;
        let statement = self.connection.prepare(text).map_err(refused)?;
        let names = (1..=statement.parameter_count()).map(|i| statement.parameter_name(i));
        let ours = (1..=values).map(|i| format!("{PREFIX}{i}"));
        let ours: Vec<String> = ours.collect();
        if !names.eq(ours.iter().map(|name| Some(name.as_str()))) {
            return Err(failed("a value in a query is written as `${...}`").into());
        }
        Ok(statement)
    }

    /// Gives what a statement gives. If it changes something, all of that happens.
    fn run(&self, statement: &mut Statement, query: &Query) -> Result<Answer, Refused> {
        let columns = (0..statement.column_count()).map(|i| statement.column_name(i));
        let columns = columns.map(|name| name.map(str::to_string));
        let columns: rusqlite::Result<Vec<String>> = columns.collect();
        let columns = columns.map_err(|error| self.refused(&error))?;
        let only_one = query.wants == Wants::FirstRow;
        let can_stop = only_one && statement.readonly();
        let mut room = query.room;
        let mut values = Vec::new();
        let mut rows = statement.raw_query();
        while let Some(row) = rows.next().map_err(|error| self.refused(&error))? {
            if only_one && !values.is_empty() {
                continue;
            }
            for (i, column) in columns.iter().enumerate() {
                let value = row.get_ref(i).map_err(|error| self.refused(&error))?;
                let value = read(value, query, room).map_err(|error| match error {
                    Refused::Error(SqlError::Failed(why)) => {
                        failed(format!("{column}: {why}")).into()
                    }
                    other => other,
                })?;
                room = room.checked_sub(value.size()).ok_or(Refused::NoRoom)?;
                values.push(value);
            }
            if can_stop {
                break;
            }
        }
        Ok(Answer {
            changed: 0,
            columns,
            values,
            open: None,
            steps: 0,
        })
    }

    /// Fails if the query made a table that is not strict. `known` were there before.
    fn only_strict(&self, known: &[String]) -> Result<(), Refused> {
        let new = lock(&self.state).new_tables.clone();
        let _ours = self.as_ours();
        for name in new.iter().filter(|name| !known.contains(name)) {
            let is_other = self.has_table(name, true);
            if is_other.map_err(|error| what_is_wrong(&error))? {
                let why = format!(
                    "the table `{name}` has to be strict, as in `create table {name} (...) strict`"
                );
                return Err(failed(why).into());
            }
        }
        Ok(())
    }

    /// Whether there is a table with this name, or one that is not strict. Tables that belong
    /// to others, such as those of an index for texts, do not count.
    fn has_table(&self, name: &str, not_strict: bool) -> rusqlite::Result<bool> {
        let find = "select count(*) from pragma_table_list where schema = 'main' \
                    and type = 'table' and name = ?1 collate nocase and strict <= ?2";
        let most = i64::from(!not_strict);
        let found = |row: &rusqlite::Row| row.get::<_, i64>(0);
        let count = self.connection.query_row(find, (name, most), found)?;
        Ok(count > 0)
    }

    fn in_transaction<T>(&self, run: impl FnOnce() -> Result<T, Refused>) -> Result<T, Refused> {
        self.begin()?;
        let result = run().and_then(|value| {
            self.commit()?;
            Ok(value)
        });
        if result.is_err() {
            self.roll_back()?;
        }
        result
    }

    fn ours(&self, query: &str) -> Result<(), SqlError> {
        let _ours = self.as_ours();
        let done = self.connection.execute_batch(query);
        done.map_err(|error| what_is_wrong(&error))
    }

    /// Until this is gone, queries can do everything.
    fn as_ours(&self) -> Ours<'_> {
        let mut state = lock(&self.state);
        let before = std::mem::replace(&mut state.is_ours, true);
        Ours(&self.state, before)
    }

    /// Looks at a query without doing what it says. It does not matter what the query `wants`.
    pub fn look_at(&self, query: &Query, now: i64) -> Result<Look, Refused> {
        let (text, values) = render(Dialect::Sqlite, &query.texts, query.values)?;
        lock(&self.state).uses = Some(Vec::new());
        let statement = self.prepare(query, &text, values.len(), now);
        let uses = lock(&self.state).uses.take().unwrap_or_default();
        let statement = statement?;
        let columns = statement.columns().map(|column| {
            let declared = column.decl_type().map(str::to_ascii_uppercase);
            (column.name().to_string(), declared)
        });
        let columns = columns.collect();
        let changes = lock(&self.state).changes.take();
        Ok(Look {
            columns,
            uses,
            changes,
        })
    }

    /// Lets somebody else use the connection, who can do everything.
    pub fn with<T>(&self, then: impl FnOnce(&Connection) -> T) -> T {
        let _ours = self.as_ours();
        then(&self.connection)
    }

    /// Where the last mistake was in the text of its query, if SQLite has said so.
    pub fn wrong_at(&self) -> Option<usize> {
        lock(&self.state).wrong_at
    }

    /// All tables and views that a program has, each with its columns.
    pub fn tables(&self) -> rusqlite::Result<Vec<(String, Vec<String>)>> {
        let _ours = self.as_ours();
        let all = "select name from pragma_table_list where schema = 'main' and type <> 'shadow' \
                   and name not like 'sqlite\\_%' escape '\\' and name <> 'cns_steps' order by name";
        let mut statement = self.connection.prepare(all)?;
        let names = statement.query_map((), |row| row.get::<_, String>(0))?;
        let names: Vec<String> = names.collect::<Result<_, _>>()?;
        let of = "select name from pragma_table_xinfo(?1) where hidden <> 1 order by cid";
        let mut statement = self.connection.prepare(of)?;
        let mut tables = Vec::new();
        for name in names {
            let columns = statement.query_map([&name], |row| row.get(0))?;
            let columns = columns.collect::<Result<_, _>>()?;
            tables.push((name, columns));
        }
        Ok(tables)
    }

    fn refused(&self, error: &Error) -> Refused {
        let mut state = lock(&self.state);
        if let Error::SqlInputError { offset, .. } = error {
            state.wrong_at = usize::try_from(*offset).ok();
        }
        if state.used > state.steps {
            return Refused::NoSteps;
        }
        match (state.denied, what_is_wrong(error)) {
            (Some(why), _) => failed(why).into(),
            // This is noticed before anybody is asked.
            (None, SqlError::Failed(why)) if why.contains("cannot VACUUM") => {
                failed(OTHER_FILES).into()
            }
            (None, error) => error.into(),
        }
    }
}

struct Ours<'a>(&'a Shared, bool);

impl Drop for Ours<'_> {
    fn drop(&mut self) {
        lock(self.0).is_ours = self.1;
    }
}

fn pragma(connection: &Connection, name: &str) -> rusqlite::Result<i64> {
    connection.query_row(&format!("pragma {name}"), (), |row| row.get(0))
}

pub fn bind(statement: &mut Statement, i: usize, value: &Value) -> rusqlite::Result<()> {
    match value {
        Value::Null | Value::Empty(_) => statement.raw_bind_parameter(i, Stored::Null),
        Value::Int(int) => statement.raw_bind_parameter(i, int),
        Value::Float(float) => statement.raw_bind_parameter(i, float),
        Value::Bool(value) => statement.raw_bind_parameter(i, value),
        Value::Time(time) => statement.raw_bind_parameter(i, time_text(*time)),
        Value::Decimal(text) | Value::Text(text) | Value::Date(text) | Value::Json(text) => {
            statement.raw_bind_parameter(i, text)
        }
        Value::Bytes(bytes) => statement.raw_bind_parameter(i, bytes),
    }
}

fn read(value: ValueRef, query: &Query, room: usize) -> Result<Value, Refused> {
    Ok(match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(int) => Value::Int(int),
        ValueRef::Real(float) => Value::Float(float),
        ValueRef::Text(bytes) => {
            if bytes.len() > query.max_text {
                return Err(failed(TEXT_TOO_LONG).into());
            }
            if bytes.len() > room {
                return Err(Refused::NoRoom);
            }
            let text = std::str::from_utf8(bytes);
            Value::Text(
                text.map_err(|_| failed("this text is not UTF-8"))?
                    .to_string(),
            )
        }
        ValueRef::Blob(bytes) if bytes.len() > query.max_text => {
            return Err(failed(TOO_MANY_BYTES).into());
        }
        ValueRef::Blob(bytes) if bytes.len() > room => return Err(Refused::NoRoom),
        ValueRef::Blob(bytes) => Value::Bytes(bytes.to_vec()),
    })
}

/// The messages of SQLite name tables and columns, but never values.
fn what_is_wrong(error: &Error) -> SqlError {
    let (code, extended, message) = match error {
        Error::SqliteFailure(error, message) => {
            let message = message.clone().unwrap_or_else(|| error.to_string());
            (error.code, error.extended_code, message)
        }
        Error::SqlInputError { error, msg, .. } => (error.code, error.extended_code, msg.clone()),
        Error::MultipleStatement => return failed("this is more than one query"),
        Error::Empty => return failed("there is no query in it"),
        other => return failed(other.to_string()),
    };
    match (code, extended) {
        // A unique column, a primary key, and the number of a row.
        (_, 2067 | 1555 | 2579) => {
            let what = message.split_once("constraint failed: ");
            SqlError::Exists(what.map_or(message.as_str(), |(_, what)| what).to_string())
        }
        (ErrorCode::ConstraintViolation, _) => SqlError::NotAllowed(message),
        (ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked, _) => SqlError::Again(message),
        _ => failed(message),
    }
}

const OTHER_FILES: &str = "`attach`, `detach` and `vacuum` cannot be used here";

/// Called for everything that a query is about to do, before it runs.
fn allowed(about: &AuthContext, state: &Shared) -> Authorization {
    let mut state = lock(state);
    if state.is_ours {
        return Authorization::Allow;
    }
    if let AuthAction::Insert { table_name } | AuthAction::Update { table_name, .. } = about.action
    {
        state.changes.get_or_insert_with(|| table_name.to_string());
    }
    if let Some(uses) = &mut state.uses {
        let (table, column) = match about.action {
            AuthAction::Read {
                table_name,
                column_name,
            }
            | AuthAction::Update {
                table_name,
                column_name,
            } => (table_name, column_name),
            AuthAction::Insert { table_name } | AuthAction::Delete { table_name } => {
                (table_name, "")
            }
            _ => ("", ""),
        };
        let is_known = |(known, name): &(String, String)| known == table && name == column;
        if !table.is_empty() && !uses.iter().any(is_known) {
            uses.push((table.to_string(), column.to_string()));
        }
    }
    let why = match about.action {
        AuthAction::CreateTable { table_name } => {
            // Nobody can use these names, except SQLite itself, such as for `autoincrement`.
            if !table_name.starts_with("sqlite_") {
                state.new_tables.push(table_name.to_string());
            }
            return Authorization::Allow;
        }
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => OTHER_FILES,
        AuthAction::Transaction { .. } | AuthAction::Savepoint { .. } => {
            "`begin`, `commit` and the like cannot be used in a query; for a transaction, there is \
             `db.begin()`"
        }
        AuthAction::CreateTempTable { .. }
        | AuthAction::CreateTempView { .. }
        | AuthAction::CreateTempTrigger { .. }
        | AuthAction::CreateTempIndex { .. } => {
            "nothing can be `temp`, as the next query can have another connection"
        }
        // Inside of a trigger, no other query can come between.
        AuthAction::Function { function_name } if about.accessor.is_none() => match function_name {
            "last_insert_rowid" => {
                "`last_insert_rowid()` could be about the row of another task; use `returning`"
            }
            "changes" | "total_changes" => {
                "`changes()` could be about the query of another task; use what `run` gives"
            }
            _ => return Authorization::Allow,
        },
        AuthAction::Pragma {
            pragma_name,
            pragma_value,
        } => {
            let only_reads = match pragma_name.to_ascii_lowercase().as_str() {
                "table_info" | "table_xinfo" | "table_list" | "index_list" | "index_info"
                | "index_xinfo" | "foreign_key_list" | "foreign_key_check" | "integrity_check"
                | "quick_check" => true,
                "user_version" | "schema_version" | "application_id" | "foreign_keys"
                | "encoding" | "page_count" | "page_size" | "freelist_count" | "journal_mode"
                | "function_list" | "collation_list" | "module_list" | "pragma_list"
                | "compile_options" => pragma_value.is_none(),
                _ => false,
            };
            if only_reads {
                return Authorization::Allow;
            }
            "a `pragma` can only be used to look at something"
        }
        _ => return Authorization::Allow,
    };
    state.denied = Some(why);
    Authorization::Deny
}

/// Replaces the functions that would give something else in the next run.
fn replace_functions(
    connection: &Connection,
    state: &Shared,
    simulated: &Simulated,
) -> rusqlite::Result<()> {
    let always = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS;
    let random = Arc::clone(&simulated.random);
    connection.create_scalar_function("random", 0, always, move |_| {
        // As in SQLite, `abs` has to work with it.
        Ok((lock(&random).next() as i64).max(-i64::MAX))
    })?;
    let random = Arc::clone(&simulated.random);
    connection.create_scalar_function("randomblob", 1, always, move |args| {
        let count = args.get::<Option<i64>>(0)?.unwrap_or(0).max(1);
        let count = usize::try_from(count)
            .ok()
            .filter(|&count| count <= LONGEST);
        let Some(count) = count else {
            return Err(Error::UserFunctionError("string or blob too big".into()));
        };
        let mut random = lock(&random);
        let mut bytes = Vec::with_capacity(count + 8);
        while bytes.len() < count {
            bytes.extend(random.next().to_le_bytes());
        }
        bytes.truncate(count);
        Ok(bytes)
    })?;

    // In one query, they always see the same time.
    let same = always | FunctionFlags::SQLITE_DETERMINISTIC;
    // The first argument that is a time, and how many there can be.
    for (name, of, first, count) in [
        ("current_date", "date", 0, 0),
        ("current_time", "time", 0, 0),
        ("current_timestamp", "datetime", 0, 0),
        ("date", "date", 0, -1),
        ("time", "time", 0, -1),
        ("datetime", "datetime", 0, -1),
        ("julianday", "julianday", 0, -1),
        ("unixepoch", "unixepoch", 0, -1),
        ("strftime", "strftime", 1, -1),
        ("timediff", "timediff", 0, 2),
    ] {
        let (state, dates) = (Arc::clone(state), Arc::clone(&simulated.dates));
        connection.create_scalar_function(name, count, same, move |args| {
            let now = lock(&state).now;
            let args = with_time(args, first, of == "timediff", now);
            let places = vec!["?"; args.len()].join(", ");
            let query = format!("select {of}({places})");
            lock(&dates).query_row(&query, params_from_iter(args), |row| {
                row.get::<_, Stored>(0)
            })
        })?;
    }
    Ok(())
}

/// The arguments of a function for dates, with the time of the run instead of `'now'`, and
/// without the time zone of this computer.
fn with_time(args: &mut Context, first: usize, all_are_times: bool, now: i64) -> Vec<Stored> {
    // SQLite has milliseconds, and no `T` in its own texts.
    let now = time_text(now);
    let now = || Stored::Text(format!("{} {}", &now[..10], &now[11..23]));
    let mut found = Vec::new();
    for i in 0..args.len() {
        let value = args.get_raw(i);
        let text = value.as_str().unwrap_or_default().to_ascii_lowercase();
        let is_time = i == first || all_are_times;
        match text.as_str() {
            "now" if is_time => found.push(now()),
            "subsec" | "subsecond" if is_time => {
                found.push(now());
                if !all_are_times {
                    found.push(Stored::Text(text));
                }
            }
            "localtime" | "utc" if i > first && !all_are_times => {}
            _ => found.push(value.try_into().unwrap_or(Stored::Null)),
        }
    }
    if args.len() == first {
        found.push(now());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_stay_within_their_room() {
        let simulated = Simulated::new(1).unwrap();
        let folder = crate::databases::TemporaryFolder::new(false);
        let path = folder.new_path().unwrap();
        let database = Sqlite::open(&path, Kind::Simulated(&simulated)).unwrap();
        let steps = ["create table t (n int not null) strict"];
        assert!(matches!(database.catch_up(&steps, 0), Ok(true)));
        let ask = |text, wants, room| {
            let query = Query {
                wants,
                texts: vec![text],
                values: &[],
                room,
                max_text: 100,
                steps: u64::MAX,
            };
            database.ask_within(&query, 0)
        };
        let row = Value::Int(1).size();
        // Only the first row takes up something, but all of them are added.
        let add = "insert into t values (1), (2), (3) returning n";
        let added = ask(add, Wants::FirstRow, row).unwrap();
        assert_eq!((added.values.len(), added.changed), (1, 3));
        let all = "select n from t";
        let found = ask(all, Wants::AllRows, 3 * row).unwrap();
        assert_eq!(found.values, [1, 2, 3].map(Value::Int));
        let too_much = ask(all, Wants::AllRows, 3 * row - 1);
        assert!(matches!(too_much, Err(Refused::NoRoom)), "{too_much:?}");
    }
}
