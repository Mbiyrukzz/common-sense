//! Databases on a server, which a program connects to with a URL.
//!
//! There are up to ten connections for each, and a thread for every one of them. A thread takes the
//! next call from the line. If that starts a transaction, it stays with it until the end.

use std::borrow::Cow;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cns_vm::{Answer, Query, Refused, SqlError, Value, Wants};
use rustls::ClientConnection;

use crate::calls::{Call, Job, Line, Question, Reply, Step, Teller, What, no_thread, start};
use crate::client::find;
use crate::mysql::Mysql;
use crate::network::plain_host;
use crate::postgres::{Known, Postgres};
use crate::real_databases::{Ending, Server};
use crate::sql::{Dialect, failed, render};
use crate::wire::{Broken, Watch, Wire};
use crate::{tls, words};

/// How many connections there can be to the same database.
pub const CONNECTIONS: usize = 10;

/// How long it can take until there is one.
const TO_CONNECT: Duration = Duration::from_secs(10);

/// How long to try a query for which others are in the way, and how long to wait in between.
const TO_TRY: Duration = Duration::from_secs(10);
const LONGEST_PAUSE: Duration = Duration::from_millis(50);

/// One connection to a server. The threads treat all kinds of databases in the same way, and
/// this is what these differ in.
///
/// `SqlError::NotSent` always means that nothing has happened, and `NoAnswer` that nobody knows. If
/// one of these comes, the connection is of no use any more.
pub trait Connection {
    /// Whether it can be used for something new. The server can have ended it.
    fn is_usable(&mut self) -> bool;

    /// Carries out a query that gives rows, and is not in a transaction. If the second value is
    /// true, it has changed something, and is in a transaction that waits for its end.
    fn read(&mut self, query: &Prepared, watch: Watch) -> Result<(Answer, bool), Refused>;

    /// Carries out a query that gives no rows, and is not in a transaction.
    fn run(&mut self, query: &Prepared, watch: Watch) -> Result<Answer, Refused>;

    /// The next query starts a transaction.
    fn begin(&mut self);

    /// Carries out a query in a transaction. After an error, it has to be rolled back.
    fn change(&mut self, query: &Prepared, watch: Watch) -> Result<Answer, Refused>;

    fn commit(&mut self, watch: Watch) -> Result<(), Refused>;

    /// Undoes whatever has not been committed.
    fn roll_back(&mut self);

    /// Carries out the steps that this database has not had yet.
    fn catch_up(&mut self, steps: &[&str], watch: Watch) -> Result<(), Refused>;

    /// What the server calls this connection.
    fn id(&self) -> u32;

    /// How long to wait for the server before looking at the `Watch` again.
    fn set_look(&mut self, look: Duration);

    /// Carries out some queries of our own, of which nobody needs the rows.
    fn order(&mut self, texts: &[&str], watch: Watch) -> Result<(), Refused>;

    /// Asks for something of our own that changes nothing. Gives the values of all rows.
    fn look_up(
        &mut self,
        texts: &[&str],
        values: &[Value],
        watch: Watch,
    ) -> Result<Vec<Value>, Refused>;

    /// Lets the server read a query without carrying it out.
    fn look_at(&mut self, query: &Prepared, watch: Watch) -> Result<Description, Refused>;

    /// What was wrong with the last query that the server did not take, if one has failed since the last time.
    fn last_wrong(&mut self) -> Option<Wrong>;

    /// Ends the connection. What was not committed is undone.
    fn close(self: Box<Self>);
}

/// What a server says about a query that it has only read.
#[derive(Debug, Default)]
pub struct Description {
    /// Missing if the query gives no rows.
    pub columns: Option<Vec<Described>>,
    /// Only for PostgreSQL: the numbers of the types that it wants for the values.
    pub places: Vec<u32>,
}

#[derive(Debug)]
pub struct Described {
    pub name: String,
    /// Nothing if there is only `null` in it.
    pub gives: Option<Gives>,
    /// The table and column if it is one as it is. For PostgreSQL, these are their numbers.
    pub from: Option<(String, String)>,
    /// Only for MySQL: whether it says that there can be `null`. Often, there never is.
    pub can_be_null: bool,
}

/// What the program gets for the values in a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gives {
    Int,
    Float,
    Bool,
    Decimal,
    Text,
    /// A text that never is a Date, a Time, a number or JSON, such as an `interval`.
    OtherText,
    Date,
    Time,
    Json,
    /// These cannot be read yet.
    Bytes,
}

/// What is wrong with a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong {
    pub kind: WrongKind,
    /// What is not there, if the server says its name.
    pub name: Option<String>,
    pub place: Place,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrongKind {
    NoTable,
    NoColumn,
    NoFunction,
    Grammar,
    /// Something else that does not depend on how many values there are.
    Words,
    /// It can only be carried out, and not be read before.
    CannotRead,
    Other,
}

/// Where it is in the text of the query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Unknown,
    /// Counted from 1, and not in bytes.
    Character(usize),
    /// The text from there on, but only the first 80 bytes or characters of it.
    Rest(String),
}

/// Connects to a server, and signs in. The connections to the same database share what is known
/// about its queries.
pub fn connect_to(
    target: &Arc<Target>,
    known: &Arc<Known>,
    watch: Watch,
) -> Result<Box<dyn Connection>, SqlError> {
    Ok(match target.dialect {
        Dialect::Mysql => Box::new(Mysql::connect(target, watch)?),
        _ => Box::new(Postgres::connect(target, known, watch)?),
    })
}

/// A query in the words of the server.
pub struct Prepared<'q> {
    pub query: &'q Query<'q>,
    pub text: String,
    pub values: Vec<Cow<'q, Value>>,
    /// Whether it is about rows, and not about tables and the like. Only MySQL cares.
    pub is_about_rows: bool,
}

impl<'q> Prepared<'q> {
    pub fn new(
        dialect: Dialect,
        query: &'q Query<'q>,
        in_transaction: bool,
    ) -> Result<Self, SqlError> {
        let is_about_rows = words::check(dialect, &query.texts, in_transaction)?;
        Ok(Prepared {
            is_about_rows,
            ..Self::unchecked(dialect, query)?
        })
    }

    /// For queries of our own, which can do everything.
    pub fn unchecked(dialect: Dialect, query: &'q Query<'q>) -> Result<Self, SqlError> {
        let (text, values) = render(dialect, &query.texts, query.values)?;
        if values.len() > usize::from(u16::MAX) {
            let name = dialect.name();
            return Err(failed(format!(
                "a query for {name} can have at most 65535 values"
            )));
        }
        Ok(Prepared {
            query,
            text,
            values,
            is_about_rows: true,
        })
    }
}

/// A query that no program has written.
pub fn our_query<'a>(wants: Wants, texts: &[&'a str], values: &'a [Value]) -> Query<'a> {
    Query {
        wants,
        texts: texts.to_vec(),
        values,
        room: usize::MAX,
        max_text: usize::MAX,
        steps: 0,
    }
}

/// Checks that a query has given what the program wanted.
pub fn check_wants(wants: Wants, gives_rows: bool) -> Result<(), SqlError> {
    match (wants, gives_rows) {
        (Wants::Nothing, true) => Err(failed(
            "this query gives rows, so it needs `all` or `first`",
        )),
        (Wants::AllRows | Wants::FirstRow, false) => {
            Err(failed("this query gives no rows, so it needs `run`"))
        }
        _ => Ok(()),
    }
}

pub fn why(broken: Broken) -> String {
    match broken {
        Broken::Lost(why) => why,
        Broken::Late => "it does not answer".to_string(),
        Broken::Gone => "nobody waits for it any more".to_string(),
    }
}

pub fn not_sent(broken: Broken) -> SqlError {
    SqlError::NotSent(why(broken))
}

/// Which database it is, and how to get there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub dialect: Dialect,
    /// An IPv6 address has its brackets.
    host: String,
    port: u16,
    pub user: String,
    pub password: Option<String>,
    /// Only empty for a server with MySQL that is there for tests.
    pub database: String,
    /// A file with those who can sign the certificate of the server.
    trusted: Option<PathBuf>,
    /// Even if the server is on this computer.
    always_tls: bool,
}

const LOOKS_LIKE: &str = "the URL of a database looks like \
                          `postgres://user:password@host:5432/database` or \
                          `mysql://user:password@host:3306/database`";

/// Reads what is written as `%40` and the like.
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'%' => {
                let digits = [rest.next()?, rest.next()?];
                let digit = |digit: u8| char::from(digit).to_digit(16);
                (digit(digits[0])? * 16 + digit(digits[1])?) as u8
            }
            _ => byte,
        });
    }
    // The end of a text in the protocol.
    String::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
}

impl Target {
    /// What is wrong never has a part of the URL in it, as that could be the password.
    pub fn new(url: &str) -> Result<Self, SqlError> {
        let mut target = Self::read(url)?;
        if target.database.is_empty() {
            match target.dialect {
                Dialect::Postgres => target.database.clone_from(&target.user),
                _ => {
                    return Err(failed(format!(
                        "{LOOKS_LIKE}: the name of the database is missing"
                    )));
                }
            }
        }
        Ok(target)
    }

    /// A server on which this can make databases. The URL does not have to name one.
    pub fn for_tests(url: &str) -> Result<Self, SqlError> {
        let mut target = Self::read(url)?;
        // Each connection needs one, and this is always there.
        if target.dialect == Dialect::Postgres && target.database.is_empty() {
            target.database = "postgres".to_string();
        }
        Ok(target)
    }

    /// The same as `new`, but the name of the database can be empty.
    fn read(url: &str) -> Result<Self, SqlError> {
        let wrong = |why: &str| failed(format!("{LOOKS_LIKE}: {why}"));
        let Some((scheme, rest)) = url.split_once("://") else {
            return Err(wrong("there is no `://` in this one"));
        };
        let (dialect, usual_port) = match scheme {
            "postgres" | "postgresql" => (Dialect::Postgres, 5432),
            "mysql" => (Dialect::Mysql, 3306),
            _ => return Err(wrong("this one starts in another way")),
        };
        let (rest, settings) = rest.split_once('?').unwrap_or((rest, ""));
        let (place, database) = rest.split_once('/').unwrap_or((rest, ""));
        let Some((who, place)) = place.rsplit_once('@') else {
            return Err(wrong("the user is missing"));
        };
        let (user, password) = match who.split_once(':') {
            Some((user, password)) => (user, Some(password)),
            None => (who, None),
        };
        let (host, port) = match place.rsplit_once(':') {
            // The `:` belongs to an IPv6 address.
            Some((_, end)) if end.ends_with(']') => (place, None),
            Some((host, port)) => (host, Some(port)),
            None => (place, None),
        };
        let port = port.map_or(Some(usual_port), |port| port.parse().ok());
        let port = port.ok_or_else(|| wrong("the port is not a number"))?;
        let decode = |text| decode(text).ok_or_else(|| wrong("there is a `%` in a wrong place"));
        let user = decode(user)?;
        let mut target = Target {
            dialect,
            host: decode(host)?,
            port,
            password: password.map(decode).transpose()?,
            database: decode(database)?,
            user,
            trusted: None,
            always_tls: false,
        };
        if target.user.is_empty() || target.host.is_empty() {
            return Err(wrong("the user or the host is empty"));
        }
        for setting in settings.split('&').filter(|setting| !setting.is_empty()) {
            let (name, value) = setting.split_once('=').unwrap_or((setting, ""));
            // As the programs that come with these databases call them.
            let (mode, trusted) = match dialect {
                Dialect::Mysql => ("ssl-mode", "ssl-ca"),
                _ => ("sslmode", "sslrootcert"),
            };
            let is_known = if name == trusted {
                target.trusted = Some(decode(value)?.into());
                target.always_tls = true;
                true
            } else {
                let value = value.to_ascii_lowercase();
                let always_tls = match (dialect, value.as_str()) {
                    // The certificate always has to be right, so all of these are the same.
                    (Dialect::Postgres, "require" | "verify-ca" | "verify-full")
                    | (Dialect::Mysql, "required" | "verify_ca" | "verify_identity") => Some(true),
                    (Dialect::Postgres, "disable" | "allow" | "prefer")
                    | (Dialect::Mysql, "disabled" | "preferred") => Some(false),
                    _ => None,
                };
                target.always_tls |= always_tls == Some(true);
                name == mode && always_tls.is_some()
            };
            if !is_known {
                return Err(failed(format!(
                    "after the `?`, there can only be `{mode}` and `{trusted}`"
                )));
            }
        }
        Ok(target)
    }

    pub fn cannot_connect(&self, why: &str) -> String {
        let Target { host, port, .. } = self;
        format!("cannot connect to the database at {host}, port {port}: {why}")
    }

    /// Why the server is not one for simulated runs.
    pub fn cannot_use(&self, why: &str) -> String {
        let Target { host, port, .. } = self;
        format!("cannot use the server at {host}, port {port}, for simulated runs: {why}")
    }

    /// Another database on the same server.
    pub fn with_database(&self, name: &str) -> Self {
        Target {
            database: name.to_string(),
            ..self.clone()
        }
    }

    /// Two that are the same here are about the same database, whoever uses it.
    pub fn place(&self) -> (String, u16, String) {
        let host = self.host.to_ascii_lowercase();
        (host, self.port, self.database.clone())
    }

    /// Nobody else can listen to what stays on this computer.
    pub fn needs_tls(&self, wire: &Wire) -> bool {
        let is_here = |to: SocketAddr| to.ip().to_canonical().is_loopback();
        self.always_tls || !wire.to().is_ok_and(is_here)
    }

    pub fn tls(&self) -> Result<ClientConnection, String> {
        let language = match self.dialect {
            Dialect::Postgres => Some(tls::POSTGRES),
            _ => None,
        };
        tls::connect_database(&self.host, self.trusted.as_deref(), language)
    }

    /// The addresses of the server.
    fn addresses(&self, watch: Watch) -> Result<Vec<SocketAddr>, SqlError> {
        if let Ok(ip) = plain_host(&self.host).parse() {
            return Ok(vec![SocketAddr::new(ip, self.port)]);
        }
        // Looking for them can take longer than we want to wait.
        let (found, wait) = mpsc::channel();
        let (host, port) = (self.host.clone(), self.port);
        start("lookup", move || {
            let _ = found.send(find(&host, port));
        })
        .map_err(|error| no_thread(&error))?;
        loop {
            match wait.recv_timeout(Duration::from_millis(50)) {
                Ok(found) => return found.map_err(SqlError::NotSent),
                Err(RecvTimeoutError::Timeout) => watch.look().map_err(|_| self.is_late())?,
                Err(RecvTimeoutError::Disconnected) => unreachable!("it always sends something"),
            }
        }
    }

    fn is_late(&self) -> SqlError {
        SqlError::NotSent(self.cannot_connect("nothing answers there"))
    }
}

/// Opens a connection to the server, of which nobody knows yet who it is.
pub fn dial(target: &Target, watch: Watch) -> Result<Wire, SqlError> {
    let addresses = target.addresses(watch)?;
    let mut first = None;
    for (i, &address) in addresses.iter().enumerate() {
        if watch.look().is_err() {
            break;
        }
        let left = watch.until.map_or(TO_CONNECT, |until| {
            until.saturating_duration_since(Instant::now())
        });
        // If one does not work at all, there has to be enough time for the others.
        let share = left / (addresses.len() - i) as u32;
        match Wire::connect(address, share.max(Duration::from_millis(1))) {
            Ok(wire) => return Ok(wire),
            Err(error) => first = first.or(Some(error)),
        }
    }
    Err(match first {
        Some(error) if error.kind() != std::io::ErrorKind::TimedOut => {
            SqlError::NotSent(target.cannot_connect(&error.to_string()))
        }
        _ => target.is_late(),
    })
}

/// What the program has of a server.
struct Remote {
    shared: Arc<Shared>,
    threads: std::cell::RefCell<Vec<JoinHandle<()>>>,
    ending: Ending,
}

/// What the threads for a server share.
struct Shared {
    target: Arc<Target>,
    line: Line<Job>,
    teller: Teller,
    /// Only for PostgreSQL.
    known: Arc<Known>,
}

/// Gives what stands for the server in a URL.
pub fn open(url: &str, teller: &Teller, ending: &Ending) -> Result<Rc<dyn Server>, SqlError> {
    Ok(Rc::new(Remote {
        shared: Arc::new(Shared {
            target: Arc::new(Target::new(url)?),
            line: Line::new(),
            teller: teller.clone(),
            known: Arc::default(),
        }),
        threads: Default::default(),
        ending: Rc::clone(ending),
    }))
}

impl Server for Remote {
    fn push(&self, job: Job) -> Result<(), SqlError> {
        let has_idle = self.shared.line.push(job);
        let mut threads = self.threads.borrow_mut();
        if has_idle || threads.len() == CONNECTIONS {
            return Ok(());
        }
        let shared = Arc::clone(&self.shared);
        match start("database", move || Worker::new(&shared).work()) {
            Ok(thread) => {
                threads.push(thread);
                Ok(())
            }
            // The others do it when they have time.
            Err(_) if !threads.is_empty() => Ok(()),
            Err(error) => Err(no_thread(&error)),
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.shared.line.close();
        self.ending.borrow_mut().append(self.threads.get_mut());
    }
}

/// One of the threads, with its connection.
struct Worker<'a> {
    shared: &'a Shared,
    connection: Option<Box<dyn Connection>>,
}

impl<'a> Worker<'a> {
    fn new(shared: &'a Shared) -> Self {
        Worker {
            shared,
            connection: None,
        }
    }

    fn work(mut self) {
        while let Some(Job { call, what }) = self.shared.line.next() {
            if !call.start() {
                continue;
            }
            match what {
                What::Open(_, steps) => {
                    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
                    let opened = self.with_connection(&call, |connection, watch| {
                        connection.catch_up(&steps, watch)
                    });
                    self.tell(&call, opened.map(|()| Reply::Open));
                }
                What::Begin => {
                    let begun = self.with_connection(&call, |connection, _| {
                        connection.begin();
                        Ok(())
                    });
                    if let Err(error) = begun {
                        self.tell(&call, Err(error));
                        continue;
                    }
                    let (steps, to_do) = mpsc::channel();
                    self.tell(&call, Ok(Reply::Begun(steps)));
                    self.transaction(&to_do, 0);
                }
                What::Ask(question) => self.ask(&call, &question),
            }
        }
        if let Some(connection) = self.connection {
            connection.close();
        }
    }

    fn tell(&self, call: &Call, result: Result<Reply, Refused>) {
        self.shared.teller.tell(call, result);
    }

    /// Does something with a connection that has nothing else to do. If it was there before, it
    /// can be gone without anybody knowing. Then, this tries once more with a new one.
    fn with_connection<T>(
        &mut self,
        call: &Call,
        run: impl Fn(&mut dyn Connection, Watch) -> Result<T, Refused>,
    ) -> Result<T, Refused> {
        loop {
            let is_new = self.connect(call)?;
            let result = run(self.connected(), watch(&|| call.is_gone()));
            // Nothing has happened, or it would be another error.
            let is_gone = matches!(result, Err(Refused::Error(SqlError::NotSent(_))));
            if !is_gone || is_new || call.is_gone() {
                return result;
            }
        }
    }

    /// Makes sure that there is a connection, as far as anybody can tell. Gives true if it is new.
    fn connect(&mut self, call: &Call) -> Result<bool, SqlError> {
        if let Some(mut connection) = self.connection.take() {
            if connection.is_usable() {
                self.connection = Some(connection);
                return Ok(false);
            }
            connection.close();
        }
        let watch = Watch {
            is_gone: &|| call.is_gone(),
            until: Some(Instant::now() + TO_CONNECT),
        };
        let Shared { target, known, .. } = self.shared;
        self.connection = Some(connect_to(target, known, watch)?);
        Ok(true)
    }

    fn connected(&mut self) -> &mut dyn Connection {
        let connection = self.connection.as_mut();
        connection.expect("`connect` comes first").as_mut()
    }

    /// Carries out a query that is not in a transaction.
    fn ask(&mut self, call: &Call, question: &Question) {
        let query = question.query();
        let result = Prepared::new(self.shared.target.dialect, &query, false);
        let result = result.map_err(Refused::from);
        let result = result.and_then(|query| self.try_often(call, &query, question.wants));
        match result {
            Ok((answer, false)) => self.tell(call, Ok(Reply::Answered(answer, None))),
            // It only stays if the program can read the rows.
            Ok((answer, true)) => {
                let (changed, (steps, to_do)) = (answer.changed, mpsc::channel());
                self.tell(call, Ok(Reply::Answered(answer, Some(steps))));
                self.transaction(&to_do, changed);
            }
            Err(error) => {
                self.tell(call, Err(error));
                self.roll_back();
            }
        }
    }

    /// Carries out a query, and does it again if others were in the way. Databases are careful, and
    /// often say so when two queries only use the same part of a table. Nothing has happened then,
    /// and the program has seen nothing.
    fn try_often(
        &mut self,
        call: &Call,
        query: &Prepared,
        wants: Wants,
    ) -> Result<(Answer, bool), Refused> {
        let until = Instant::now() + TO_TRY;
        let mut pause = Duration::from_millis(1);
        loop {
            let result = match wants {
                Wants::Nothing => self
                    .with_connection(call, |connection, watch| connection.run(query, watch))
                    .map(|answer| (answer, false)),
                _ => self.with_connection(call, |connection, watch| connection.read(query, watch)),
            };
            let was_in_the_way = matches!(result, Err(Refused::Error(SqlError::Again(_))));
            if !was_in_the_way || call.is_gone() || Instant::now() >= until {
                return result;
            }
            self.roll_back();
            std::thread::sleep(pause);
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }

    /// Does what the program says until the transaction is over. It has already changed some
    /// rows.
    fn transaction(&mut self, to_do: &Receiver<Step>, mut changed: u64) {
        let dialect = self.shared.target.dialect;
        while let Ok(Step { call, what }) = to_do.recv() {
            let is_gone = || call.is_gone();
            let watch = watch(&is_gone);
            let connection = self.connected();
            let result = match &what {
                None => connection.commit(watch).map(|()| Reply::Committed(changed)),
                Some(question) => {
                    let query = question.query();
                    let answer = Prepared::new(dialect, &query, true)
                        .map_err(Refused::from)
                        .and_then(|query| connection.change(&query, watch));
                    answer.map(|answer| {
                        changed += answer.changed;
                        Reply::Answered(answer, None)
                    })
                }
            };
            let is_over = what.is_none() || result.is_err();
            self.tell(&call, result);
            if is_over {
                break;
            }
        }
        // Does nothing after a `commit`.
        self.roll_back();
    }

    fn roll_back(&mut self) {
        if let Some(connection) = &mut self.connection {
            connection.roll_back();
        }
    }
}

/// A query can take as long as it wants, as long as somebody waits for it.
fn watch(is_gone: &dyn Fn() -> bool) -> Watch<'_> {
    Watch {
        is_gone,
        until: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(url: &str) -> Result<Target, String> {
        Target::new(url).map_err(|error| match error {
            SqlError::Failed(why) => why,
            other => panic!("{other:?}"),
        })
    }

    #[test]
    fn urls_say_where_the_database_is() {
        let simple =
            |host: &str, port, user: &str, password: Option<&str>, database: &str| Target {
                dialect: Dialect::Postgres,
                host: host.to_string(),
                port,
                user: user.to_string(),
                password: password.map(str::to_string),
                database: database.to_string(),
                trusted: None,
                always_tls: false,
            };
        for (url, wanted) in [
            (
                "postgres://me:secret@localhost/shop",
                simple("localhost", 5432, "me", Some("secret"), "shop"),
            ),
            (
                "postgresql://me@db.example.com:6000",
                simple("db.example.com", 6000, "me", None, "me"),
            ),
            (
                "postgres://a%40b:p%3Aq%2Fr%25@[::1]:1/c%20d?sslmode=prefer",
                simple("[::1]", 1, "a@b", Some("p:q/r%"), "c d"),
            ),
            (
                "postgres://me:p@ss:w%C3%B6rd@[::1]/",
                simple("[::1]", 5432, "me", Some("p@ss:wörd"), "me"),
            ),
            (
                "postgres://me:@h/d?",
                simple("h", 5432, "me", Some(""), "d"),
            ),
        ] {
            assert_eq!(target(url), Ok(wanted), "{url}");
        }
        let secure = target("postgres://me@h/d?sslmode=require&sslrootcert=/a%20b.pem").unwrap();
        assert!(secure.always_tls);
        assert_eq!(secure.trusted, Some("/a b.pem".into()));

        let mysql = target("mysql://me:secret@h/d?ssl-mode=PREFERRED").unwrap();
        let wanted = Target {
            dialect: Dialect::Mysql,
            ..simple("h", 3306, "me", Some("secret"), "d")
        };
        assert_eq!(mysql, wanted);
        let secure = target("mysql://me@h/d?ssl-ca=/a.pem").unwrap();
        assert!(secure.always_tls);
        assert_eq!(secure.trusted, Some("/a.pem".into()));
        assert!(
            target("mysql://me@h/d?ssl-mode=REQUIRED")
                .unwrap()
                .always_tls
        );
    }

    #[test]
    fn a_server_for_tests_needs_no_database() {
        for (url, database) in [
            ("postgres://me:secret@h", "postgres"),
            ("postgres://me:secret@h/d", "d"),
            ("mysql://me:secret@h/", ""),
        ] {
            let target = Target::for_tests(url).unwrap();
            assert_eq!(target.database, database, "{url}");
            let other = target.with_database("other");
            assert_eq!((&*other.database, &*other.host), ("other", "h"), "{url}");
        }
        let place = |url| target(url).unwrap().place();
        let shop = place("mysql://me:secret@DB.example.com/shop");
        assert_eq!(shop, place("mysql://you@db.example.com:3306/shop"));
        assert_ne!(shop, place("mysql://me:secret@db.example.com/Shop"));
        assert_ne!(shop, place("mysql://me:secret@db.example.com:3307/shop"));
    }

    #[test]
    fn what_is_wrong_with_a_url_never_shows_it() {
        for (url, part) in [
            ("", "no `://`"),
            ("me:secret@localhost", "no `://`"),
            ("http://me:secret@h/d", "in another way"),
            ("mysql://me:secret@h", "the name of the database is missing"),
            (
                "mysql://me:secret@h/",
                "the name of the database is missing",
            ),
            (
                "mysql://me:secret@h/d?sslmode=require",
                "only be `ssl-mode`",
            ),
            (
                "mysql://me:secret@h/d?ssl-mode=require",
                "only be `ssl-mode`",
            ),
            (
                "postgres://me:secret@h/d?sslmode=required",
                "only be `sslmode`",
            ),
            ("postgres://secret", "the user is missing"),
            ("postgres://:secret@h", "is empty"),
            ("postgres://me:secret@/d", "is empty"),
            ("postgres://me:secret@h:x/d", "the port is not"),
            ("postgres://me:secret@h:99999/d", "the port is not"),
            ("postgres://me:secret%@h/d", "a `%` in a wrong place"),
            ("postgres://me:secret%zz@h/d", "a `%` in a wrong place"),
            ("postgres://me:secret%00@h/d", "a `%` in a wrong place"),
            ("postgres://me:secret%ff@h/d", "a `%` in a wrong place"),
            (
                "postgres://me:secret@h/d?sslmode=never",
                "only be `sslmode`",
            ),
            ("postgres://me@h/d?password=secret", "only be `sslmode`"),
        ] {
            let why = target(url).unwrap_err();
            assert!(why.contains(part), "{url}: {why}");
            assert!(!why.contains("secret"), "{url}: {why}");
        }
    }
}
