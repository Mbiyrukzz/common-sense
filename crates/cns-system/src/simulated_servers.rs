//! Databases on a server in simulated runs.
//!
//! Only one query runs at a time, and the whole program waits for it. So nothing depends on how fast
//! the server is. If a query has to wait for another transaction, it is taken back, and its task
//! gets in line until a transaction is over. In that way, no two queries ever go on at the same
//! moment, and it is always the seed that decides who is next.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cns_vm::{Answer, Query, Refused, SqlError, Value, Wants};

use crate::postgres::Known as KnownQueries;
use crate::servers::{CONNECTIONS, Connection, Prepared, Target};
use crate::sql::{Dialect, failed, time_text};
use crate::test_servers::{LONGEST, Open, SEARCH_PATH, TestServer, at_most, why_not};
use crate::wire::Watch;
use crate::words;

/// How long to wait for an answer before asking why there is none. This is time of the real clock.
const LOOK: Duration = Duration::from_millis(1);

/// How long a transaction waits for others, in microseconds of the simulated clock. For everything
/// that is not in one, the VM looks after that.
const TO_WAIT: i64 = 10_000_000;

/// How often to repeat a query that others were in the way of, and how often if there are others that
/// it can wait for.
const TRIES: usize = 20;
const TRIES_AT_ONCE: usize = 3;

/// The databases of one simulated run that are on a server.
pub struct SimulatedServers {
    server: Option<Rc<TestServer>>,
    seed: u64,
    /// By where the program believes them to be.
    databases: RefCell<HashMap<(String, u16, String), Rc<Database>>>,
    open: RefCell<HashMap<u64, Known>>,
    /// How many transactions are over.
    over: Cell<u64>,
}

/// What can be behind a number.
#[derive(Clone)]
enum Known {
    Database(Rc<Database>),
    Transaction(Rc<Transaction>),
}

struct Database {
    server: Rc<TestServer>,
    /// Where it really is.
    target: Arc<Target>,
    /// What the program calls it.
    name: String,
    known: Arc<KnownQueries>,
    idle: RefCell<Vec<Open>>,
    /// How many of the connections have a transaction.
    in_use: Cell<usize>,
    /// For the random numbers of the next connection.
    seed: Cell<u64>,
}

struct Transaction {
    of: Rc<Database>,
    state: RefCell<State>,
    /// What the server calls its connection.
    connection: u32,
    is_open: Cell<bool>,
    /// Since when its query cannot go on.
    waits_since: Cell<Option<i64>>,
    /// The numbers of the transactions that were in the way.
    waits_for: RefCell<Vec<u64>>,
}

enum State {
    Open {
        connection: Open,
        /// How many rows it has added, changed or removed.
        changed: u64,
        /// There is a point to which it can go back.
        has_mark: bool,
    },
    /// There was an error. It was undone, and only gives this error now.
    Failed(SqlError),
    Over,
}

/// Why there is no result.
enum Stopped {
    Refused(Refused),
    /// Transactions with these numbers are in the way, and nothing has happened.
    Waits(Vec<u64>),
}

impl From<Refused> for Stopped {
    fn from(refused: Refused) -> Self {
        Stopped::Refused(refused)
    }
}

/// Mixes the bits of a number, so that similar ones have nothing in common.
fn mix(number: u64) -> u64 {
    let number = (number ^ (number >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let number = (number ^ (number >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    number ^ (number >> 31)
}

/// PostgreSQL looks after its tables at some time of its own, and could then find another way to
/// carry out a query, with other locks. So it should not do this.
const LEAVE_TABLES: &str = "do $do$ declare name text; begin
for name in select c.oid::regclass::text from pg_catalog.pg_class c
    join pg_catalog.pg_namespace n on n.oid = c.relnamespace
    where c.relkind = 'r' and n.nspname !~ '^pg_' and n.nspname <> 'information_schema'
    and not coalesce('autovacuum_enabled=false' = any(c.reloptions), false)
loop
    execute 'alter table ' || name || ' set (autovacuum_enabled = false)';
end loop;
end $do$";

/// The same for MySQL, which counts the rows of a table again after many changes.
const NEW_TABLES: &str = "select table_name from information_schema.tables \
    where table_schema = database() and table_type = 'BASE TABLE' \
    and coalesce(create_options, '') not like '%stats_auto_recalc=0%' order by table_name";

impl Database {
    fn dialect(&self) -> Dialect {
        self.target.dialect
    }

    /// A connection that nobody uses. If all are in use, somebody has to end a transaction.
    fn take(&self) -> Result<Open, Refused> {
        while let Some(mut connection) = self.idle.borrow_mut().pop() {
            if connection.is_usable() {
                return Ok(connection);
            }
        }
        if self.in_use.get() >= CONNECTIONS {
            return Err(Refused::Busy);
        }
        let connection = Open::to(&self.target, &self.known);
        let mut connection = connection.map_err(|error| self.has_failed(error.into()))?;
        connection.set_look(LOOK);
        let seed = mix(self.seed.get());
        self.seed.set(self.seed.get().wrapping_add(1));
        // Both only take a part of all numbers.
        let [a, b] = [seed as u32 >> 2, (seed >> 32) as u32 >> 2];
        match self.dialect() {
            Dialect::Mysql => {
                let seeds = format!("set rand_seed1 = {a}, rand_seed2 = {b}");
                self.order(&mut *connection, &[&seeds])?;
            }
            _ => {
                let seeds = format!("select setseed({})", f64::from(a) / f64::from(1 << 30));
                let settings = [
                    SEARCH_PATH,
                    // With several at once, the rows would come in any order.
                    "set max_parallel_workers_per_gather = 0",
                    "set synchronize_seqscans = off",
                    // This would take longer than most queries here.
                    "set jit = off",
                    "set lock_timeout = 0",
                    &seeds,
                ];
                self.order(&mut *connection, &settings)?;
            }
        }
        Ok(connection)
    }

    /// Without what the server should always do, no result can be trusted.
    fn has_failed(&self, refused: Refused) -> Refused {
        let error = match refused {
            Refused::Error(error) => error,
            _ => SqlError::NotSent("it does not answer".to_string()),
        };
        self.server.note_problem(error.parts().1);
        error.into()
    }

    /// Something of our own that always works.
    fn order(&self, connection: &mut dyn Connection, texts: &[&str]) -> Result<(), Refused> {
        let result = connection.order(texts, at_most());
        result.map_err(|refused| self.has_failed(refused))
    }

    /// Undoes what was not committed, and keeps the connection for later.
    fn give_back(&self, mut connection: Open) {
        connection.roll_back();
        self.idle.borrow_mut().push(connection);
    }

    /// How to tell a connection the time of the simulated clock.
    fn clock(&self, now: i64, starts: bool) -> Result<String, SqlError> {
        if self.dialect() == Dialect::Mysql {
            let (seconds, micros) = (now.div_euclid(1_000_000), now.rem_euclid(1_000_000));
            // This is as far as its clock goes.
            if !(1..=32_536_771_199).contains(&seconds) {
                return Err(failed("MySQL cannot have the time that the clock shows"));
            }
            return Ok(format!("set timestamp = {seconds}.{micros:06}"));
        }
        let now = time_text(now);
        let clock = format!("select set_config('cns.clock', '{now}', false)");
        Ok(match starts {
            true => format!("{clock}, set_config('cns.now', '{now}', false)"),
            false => clock,
        })
    }

    /// Makes sure that the server does not do anything with new tables by itself.
    fn leave_tables(&self, connection: &mut dyn Connection, in_transaction: bool) {
        let result = match (self.dialect(), in_transaction) {
            (Dialect::Mysql, _) => leave_mysql(connection),
            (_, true) => connection.order(&[LEAVE_TABLES], at_most()),
            (_, false) => {
                connection.begin();
                let result = connection.order(&[LEAVE_TABLES], at_most());
                result.and_then(|()| connection.commit(at_most()))
            }
        };
        if let Err(refused) = result {
            let why = why_not(refused);
            let why = format!("it cannot set up the tables: {why}");
            self.server.note_problem(&why);
        }
    }

    /// The name that the server knows is different each time. The program has to see its own.
    fn rename(&self, text: &mut String) {
        if text.contains(&self.target.database) {
            *text = text.replace(&self.target.database, &self.name);
        }
    }

    fn rename_in(&self, mut answer: Answer) -> Answer {
        for value in &mut answer.values {
            if let Value::Text(text) = value {
                self.rename(text);
            }
        }
        answer
    }

    fn rename_in_error(&self, mut refused: Refused) -> Refused {
        if let Refused::Error(
            SqlError::Exists(text)
            | SqlError::NotAllowed(text)
            | SqlError::Again(text)
            | SqlError::NotSent(text)
            | SqlError::NoAnswer(text)
            | SqlError::Failed(text),
        ) = &mut refused
        {
            self.rename(text);
        }
        refused
    }
}

fn leave_mysql(connection: &mut dyn Connection) -> Result<(), Refused> {
    let new = connection.look_up(&[NEW_TABLES], &[], at_most())?;
    let new = new.into_iter().filter_map(|name| match name {
        Value::Text(name) => Some(name.replace('`', "``")),
        _ => None,
    });
    let changes = new.map(|name| format!("alter table `{name}` stats_auto_recalc = 0"));
    let changes: Vec<String> = changes.collect();
    if changes.is_empty() {
        return Ok(());
    }
    let mut texts = vec!["set session transaction read write"];
    texts.extend(changes.iter().map(String::as_str));
    texts.push("set session transaction read only");
    connection.order(&texts, at_most())
}

/// The texts of a query, but with the time of the simulated run.
fn with_our_time<'a>(dialect: Dialect, texts: &[&'a str]) -> Vec<Cow<'a, str>> {
    let texts = texts.iter();
    texts
        .map(|text| words::with_our_time(dialect, text))
        .collect()
}

fn in_a_circle() -> SqlError {
    let why = "transactions have waited for each other, so one of them had to end";
    SqlError::Again(why.to_string())
}

impl SimulatedServers {
    pub fn new(seed: u64, server: Option<Rc<TestServer>>) -> Self {
        SimulatedServers {
            server,
            seed,
            databases: RefCell::default(),
            open: RefCell::default(),
            over: Cell::new(0),
        }
    }

    /// True if the program has connected to one. The server uses the seed for its random numbers.
    pub fn has_used_seed(&self) -> bool {
        !self.databases.borrow().is_empty()
    }

    pub fn has(&self, id: u64) -> bool {
        self.open.borrow().contains_key(&id)
    }

    pub fn count_over(&self) -> u64 {
        self.over.get()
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

    /// If the server itself is the reason, no result can be trusted, and whoever runs the program has to
    /// know.
    fn note(&self, server: &TestServer, refused: Refused) -> Refused {
        if let Refused::Error(SqlError::NotSent(why) | SqlError::NoAnswer(why)) = &refused {
            server.note_problem(why);
        }
        refused
    }

    /// Finds the database that stands for the one in the URL, or makes it.
    fn database(&self, url: &str) -> Result<Rc<Database>, Refused> {
        let Some(server) = &self.server else {
            let why = "a simulated run needs a server for tests, as `cns run --database` gives it; \
                       `sql.memory` needs none";
            return Err(failed(why).into());
        };
        let wanted = Target::new(url)?;
        if wanted.dialect != server.target.dialect {
            let [wanted, there] = [wanted.dialect, server.target.dialect].map(Dialect::name);
            let why = format!("it has {there}, but the program wants {wanted}");
            server.note_problem(&why);
            return Err(failed(why).into());
        }
        let place = wanted.place();
        if let Some(database) = self.databases.borrow().get(&place) {
            return Ok(Rc::clone(database));
        }
        let count = self.databases.borrow().len() as u64;
        if count == 0 {
            server.keep_deleted().inspect_err(|_| {
                server.note_problem("it does not start a transaction");
            })?;
        }
        let name = server.make().map_err(|refused| {
            let why = format!("it cannot make a database: {}", why_not(refused));
            server.note_problem(&why);
            Refused::from(failed(why))
        })?;
        let database = Rc::new(Database {
            server: Rc::clone(server),
            target: Arc::new(server.target.with_database(&name)),
            name: wanted.database,
            known: Arc::default(),
            idle: RefCell::default(),
            in_use: Cell::new(0),
            seed: Cell::new(mix(self.seed).wrapping_add(count << 32)),
        });
        self.databases
            .borrow_mut()
            .insert(place, Rc::clone(&database));
        Ok(database)
    }

    /// Does something for which the server may want to wait for another transaction. Then it is
    /// stopped. Without that, it would wait forever, as nobody else gets a turn.
    fn guard<T>(
        &self,
        database: &Database,
        connection: &mut dyn Connection,
        run: impl FnOnce(&mut dyn Connection, Watch) -> Result<T, Refused>,
    ) -> Result<T, Stopped> {
        let (id, looks) = (connection.id(), Cell::new(0_u32));
        let in_the_way = RefCell::new(Vec::new());
        let is_gone = || {
            looks.set(looks.get() + 1);
            // A long query does not need so many questions.
            if looks.get().is_power_of_two() && in_the_way.borrow().is_empty() {
                let found = self.who_blocks(&database.server, id);
                if !found.is_empty() {
                    in_the_way.replace(found);
                    if let Err(refused) = database.server.interrupt(id) {
                        database.server.note_problem(&why_not(refused));
                    }
                }
            }
            false
        };
        let watch = Watch {
            is_gone: &is_gone,
            until: Some(Instant::now() + LONGEST),
        };
        let result = run(connection, watch);
        let in_the_way = in_the_way.into_inner();
        match result {
            Ok(result) => Ok(result),
            Err(_) if !in_the_way.is_empty() => Err(Stopped::Waits(in_the_way)),
            Err(refused) => {
                let refused = self.note(&database.server, refused);
                if database.server.problem().is_some() {
                    // It could go on without anybody to wait for it.
                    let _ = database.server.interrupt(id);
                }
                Err(database.rename_in_error(refused).into())
            }
        }
    }

    /// The numbers of the transactions that this connection waits for.
    fn who_blocks(&self, server: &TestServer, id: u32) -> Vec<u64> {
        let found = match server.find_blockers(id) {
            Ok(found) => found,
            Err(refused) => {
                server.note_problem(&why_not(refused));
                return Vec::new();
            }
        };
        if found.is_empty() {
            return Vec::new();
        }
        let open = self.open.borrow();
        let numbers = open.iter().filter_map(|(number, known)| match known {
            Known::Transaction(transaction) if transaction.is_open.get() => {
                let other = transaction.connection;
                let is_one = found.contains(&other) || found.contains(&0) && other != id;
                is_one.then_some(*number)
            }
            _ => None,
        });
        numbers.collect()
    }

    /// Whether there are transactions with these numbers, and none of them is over.
    fn are_all_open(&self, numbers: &[u64]) -> bool {
        let open = self.open.borrow();
        let mut all = numbers.iter().map(|number| open.get(number));
        !numbers.is_empty()
            && all.all(|known| matches!(known, Some(Known::Transaction(it)) if it.is_open.get()))
    }

    /// Whether the transactions with these numbers wait for the first one, or for others that do.
    fn waits_in_a_circle(&self, me: u64, others: &[u64]) -> bool {
        let open = self.open.borrow();
        let (mut seen, mut left) = (Vec::new(), others.to_vec());
        while let Some(number) = left.pop() {
            if number == me {
                return true;
            }
            if seen.contains(&number) {
                continue;
            }
            seen.push(number);
            if let Some(Known::Transaction(other)) = open.get(&number)
                && other.is_open.get()
            {
                left.extend(&*other.waits_for.borrow());
            }
        }
        false
    }

    pub fn connect(&self, id: u64, url: &str, steps: &[&str], now: i64) -> Result<(), Refused> {
        let database = self.database(url).map_err(|refused| match &self.server {
            Some(server) => self.note(server, refused),
            None => refused,
        })?;
        let mut connection = database.take()?;
        database.order(&mut *connection, &[&database.clock(now, true)?])?;
        let steps = with_our_time(database.dialect(), steps);
        let steps: Vec<&str> = steps.iter().map(|step| &**step).collect();
        let done = self.guard(&database, &mut *connection, |connection, watch| {
            connection.catch_up(&steps, watch)
        });
        if done.is_ok() {
            database.leave_tables(&mut *connection, false);
        }
        database.give_back(connection);
        match done {
            Ok(()) => {}
            Err(Stopped::Waits(_)) => return Err(Refused::Busy),
            Err(Stopped::Refused(refused)) => return Err(refused),
        }
        self.open.borrow_mut().insert(id, Known::Database(database));
        Ok(())
    }

    /// Carries out a query. `new` gives a number for the transaction that it can need.
    pub fn ask(
        &self,
        id: u64,
        query: &Query,
        now: i64,
        new: impl FnOnce() -> u64,
    ) -> Result<Answer, Refused> {
        let database = match self.find(id)? {
            Known::Transaction(transaction) => {
                return self.ask_within(id, &transaction, query, now);
            }
            Known::Database(database) => database,
        };
        let texts = with_our_time(database.dialect(), &query.texts);
        let query = with_texts(query, &texts);
        let prepared = Prepared::new(database.dialect(), &query, false)?;
        let clock = database.clock(now, true)?;
        for tried in 1..=TRIES {
            let mut connection = database.take()?;
            database.order(&mut *connection, &[&clock])?;
            let result = self.guard(&database, &mut *connection, |connection, watch| match query
                .wants
            {
                Wants::Nothing => Ok((connection.run(&prepared, watch)?, false)),
                _ => connection.read(&prepared, watch),
            });
            match result {
                Ok((mut answer, true)) => {
                    let id = new();
                    self.start(id, &database, connection, answer.changed);
                    answer.open = Some(id);
                    return Ok(database.rename_in(answer));
                }
                Ok((answer, false)) => {
                    if !prepared.is_about_rows {
                        database.leave_tables(&mut *connection, false);
                    }
                    database.give_back(connection);
                    return Ok(database.rename_in(answer));
                }
                Err(Stopped::Waits(_)) => {
                    database.give_back(connection);
                    return Err(Refused::Busy);
                }
                Err(Stopped::Refused(refused)) => {
                    database.give_back(connection);
                    let Refused::Error(SqlError::Again(_)) = refused else {
                        return Err(refused);
                    };
                    // A real run tries again as well. Mostly, that works at once. If not, a transaction
                    // can be the reason that is still open.
                    if tried >= TRIES_AT_ONCE && database.in_use.get() > 0 {
                        return Err(Refused::Busy);
                    }
                }
            }
        }
        let why = "others were in the way all the time";
        Err(SqlError::Again(why.to_string()).into())
    }

    /// Carries out a query in a transaction.
    fn ask_within(
        &self,
        id: u64,
        transaction: &Transaction,
        query: &Query,
        now: i64,
    ) -> Result<Answer, Refused> {
        let database = &transaction.of;
        let result = match &mut *transaction.state.borrow_mut() {
            // It is the same query as before, and they still have what it needs.
            State::Open { .. } if self.are_all_open(&transaction.waits_for.borrow()) => {
                Err(Stopped::Waits(transaction.waits_for.take()))
            }
            State::Open {
                connection,
                changed,
                has_mark,
            } => {
                let result = self.try_within(database, &mut **connection, has_mark, query, now);
                if let Ok(answer) = &result {
                    *changed += answer.changed;
                }
                result
            }
            State::Failed(error) => return Err(error.clone().into()),
            State::Over => return Err(failed("this transaction is over").into()),
        };
        let error = match result {
            Ok(answer) => {
                transaction.waits_since.set(None);
                transaction.waits_for.borrow_mut().clear();
                return Ok(answer);
            }
            Err(Stopped::Waits(others)) => {
                let since = transaction.waits_since.get().unwrap_or(now);
                if self.waits_in_a_circle(id, &others) {
                    in_a_circle()
                } else if now - since >= TO_WAIT {
                    SqlError::Again("something was locked for 10 seconds".to_string())
                } else {
                    transaction.waits_since.set(Some(since));
                    transaction.waits_for.replace(others);
                    return Err(Refused::Busy);
                }
            }
            Err(Stopped::Refused(Refused::Error(error))) => error,
            Err(Stopped::Refused(refused)) => return Err(refused),
        };
        self.end(transaction, State::Failed(error.clone()));
        Err(error.into())
    }

    fn try_within(
        &self,
        database: &Database,
        connection: &mut dyn Connection,
        has_mark: &mut bool,
        query: &Query,
        now: i64,
    ) -> Result<Answer, Stopped> {
        let texts = with_our_time(database.dialect(), &query.texts);
        let query = with_texts(query, &texts);
        let prepared = Prepared::new(database.dialect(), &query, true);
        let prepared = prepared.map_err(Refused::from)?;
        let clock = database.clock(now, !*has_mark).map_err(Refused::from)?;
        // From here on, the transaction sees what is there now, also if it has to wait. MySQL can
        // undo a single query, and always sees the newest rows.
        let before = match (database.dialect(), *has_mark) {
            (Dialect::Mysql, _) => &[&*clock][..],
            (_, false) => &[&*clock, "savepoint cns_query"],
            (_, true) => &[
                &*clock,
                "release savepoint cns_query",
                "savepoint cns_query",
            ],
        };
        database.order(connection, before)?;
        *has_mark = true;
        let result = self.guard(database, connection, |connection, watch| {
            connection.change(&prepared, watch)
        });
        match &result {
            Ok(_) if !prepared.is_about_rows => database.leave_tables(connection, true),
            Err(Stopped::Waits(_)) if database.dialect() == Dialect::Postgres => {
                database.order(connection, &["rollback to savepoint cns_query"])?;
            }
            _ => {}
        }
        Ok(database.rename_in(result?))
    }

    fn start(&self, id: u64, database: &Rc<Database>, connection: Open, changed: u64) {
        let transaction = Transaction {
            of: Rc::clone(database),
            connection: connection.id(),
            state: RefCell::new(State::Open {
                connection,
                changed,
                has_mark: false,
            }),
            is_open: Cell::new(true),
            waits_since: Cell::new(None),
            waits_for: RefCell::default(),
        };
        database.in_use.set(database.in_use.get() + 1);
        let known = Known::Transaction(Rc::new(transaction));
        self.open.borrow_mut().insert(id, known);
    }

    pub fn begin(&self, id: u64, new: impl FnOnce() -> u64) -> Result<u64, Refused> {
        let Known::Database(database) = self.find(id)? else {
            return Err(failed("a transaction cannot start another one").into());
        };
        let mut connection = database.take()?;
        connection.begin();
        let id = new();
        self.start(id, &database, connection, 0);
        Ok(id)
    }

    pub fn commit(&self, id: u64) -> Result<u64, Refused> {
        let transaction = self.find_transaction(id)?;
        let result = match &mut *transaction.state.borrow_mut() {
            State::Open {
                connection,
                changed,
                ..
            } => {
                let run = |connection: &mut dyn Connection, watch: Watch| connection.commit(watch);
                match self.guard(&transaction.of, &mut **connection, run) {
                    Ok(()) => Ok(*changed),
                    // Some rules are only checked now.
                    Err(Stopped::Waits(_)) => Err(in_a_circle().into()),
                    Err(Stopped::Refused(refused)) => Err(refused),
                }
            }
            State::Failed(error) => Err(error.clone().into()),
            State::Over => Err(failed("this transaction is over").into()),
        };
        self.end(&transaction, State::Over);
        result
    }

    /// Ends a transaction, unless it is already over. Whatever was not committed is undone.
    fn end(&self, transaction: &Transaction, state: State) {
        let before = transaction.state.replace(state);
        if let State::Open { connection, .. } = before {
            let database = &transaction.of;
            database.give_back(connection);
            database.in_use.set(database.in_use.get() - 1);
            transaction.is_open.set(false);
            self.over.set(self.over.get() + 1);
        }
    }

    pub fn fail(&self, id: u64, why: SqlError) {
        if let Ok(transaction) = self.find_transaction(id)
            && transaction.is_open.get()
        {
            self.end(&transaction, State::Failed(why));
        }
    }

    pub fn close(&self, id: u64) {
        let closed = self.open.borrow_mut().remove(&id);
        if let Some(Known::Transaction(transaction)) = closed {
            self.end(&transaction, State::Over);
        }
    }
}

/// The same query with other texts.
fn with_texts<'a>(query: &Query<'a>, texts: &'a [Cow<str>]) -> Query<'a> {
    Query {
        wants: query.wants,
        texts: texts.iter().map(|text| &**text).collect(),
        values: query.values,
        room: query.room,
        max_text: query.max_text,
        steps: query.steps,
    }
}

impl Drop for SimulatedServers {
    fn drop(&mut self) {
        let open = std::mem::take(&mut *self.open.borrow_mut());
        for known in open.into_values() {
            if let Known::Transaction(transaction) = known {
                self.end(&transaction, State::Over);
            }
        }
        for database in self.databases.borrow().values() {
            database.idle.borrow_mut().clear();
            if let Err(refused) = database.server.remove(&database.target.database) {
                database.server.note_problem(&why_not(refused));
            }
        }
    }
}
