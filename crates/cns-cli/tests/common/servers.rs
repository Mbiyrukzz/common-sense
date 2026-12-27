//! What the tests with a real database server share.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Once, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use super::certificates;
use super::common::Random;
use super::start;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Postgres,
    Mysql,
}

impl Kind {
    /// How a URL starts.
    pub fn scheme(self) -> &'static str {
        match self {
            Kind::Postgres => "postgres",
            Kind::Mysql => "mysql",
        }
    }
}

/// A server where the tests can do what they want.
pub struct Server {
    pub kind: Kind,
    /// Its address, such as `127.0.0.1:5432`.
    pub at: String,
    /// The name and the password for it.
    pub who: String,
    /// A command that runs what it reads there, without any code of ours.
    client: Vec<String>,
    /// Those that have nothing to do. It takes long to start one.
    clients: Mutex<Vec<Client>>,
}

/// A client of the server that waits for the next question.
struct Client {
    running: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Client {
    fn start(kind: Kind, how: &[String]) -> Self {
        let mut command = Command::new(&how[0]);
        command.args(&how[1..]);
        match kind {
            Kind::Postgres => command.args(["-qAt", "-v", "ON_ERROR_STOP=1", "-d", "postgres"]),
            Kind::Mysql => command.args(["-nNBr", "--default-character-set=utf8mb4"]),
        };
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut running = command.stderr(Stdio::piped()).spawn().unwrap();
        Client {
            input: running.stdin.take().unwrap(),
            output: BufReader::new(running.stdout.take().unwrap()),
            running,
        }
    }

    /// It ends after an error, and says why.
    fn ask(&mut self, kind: Kind, database: &str, text: &str) -> String {
        const END: &str = "that was all";
        // Each question gets a new connection, or one that is like new. Afterwards, nobody uses the
        // database any more.
        let (start, end) = match kind {
            Kind::Postgres => ("\\c ", "\\c postgres"),
            Kind::Mysql => ("\\x\nuse ", "use information_schema;"),
        };
        let text = text.trim_end().trim_end_matches(';');
        let question = format!("{start}{database}\n{text};\n{end}\nselect '{END}';\n");
        let sent = self.input.write_all(question.as_bytes());
        let mut answer = String::new();
        while let Ok(1..) = self.output.read_line(&mut answer) {
            if let Some(answer) = answer.strip_suffix(&format!("{END}\n")) {
                return answer.trim_end().to_string();
            }
        }
        let mut why = String::new();
        let mut errors = self.running.stderr.take().unwrap();
        errors.read_to_string(&mut why).unwrap();
        panic!("{text}: {why} {sent:?}");
    }
}

impl Server {
    fn find(kind: Kind) -> Option<Self> {
        let (url, client) = match kind {
            Kind::Postgres => ("CNS_POSTGRES", "CNS_PSQL"),
            Kind::Mysql => ("CNS_MYSQL", "CNS_MYSQL_CLIENT"),
        };
        let found = std::env::var(url).ok()?;
        let client = std::env::var(client).expect("the other variable says how to ask the server");
        let (who, at) = found
            .strip_prefix(kind.scheme())
            .and_then(|url| url.strip_prefix("://"))
            .and_then(|url| url.split_once('@'))
            .expect("this is such as postgres://me:secret@127.0.0.1:5432");
        Some(Server {
            kind,
            at: at.trim_end_matches('/').to_string(),
            who: who.to_string(),
            client: client.split_whitespace().map(str::to_string).collect(),
            clients: Mutex::default(),
        })
    }

    /// What the client of the server says to this in a database. There is a `|` between the
    /// columns.
    pub fn ask(&self, database: &str, text: &str) -> String {
        let client = self.clients.lock().unwrap().pop();
        let mut client = client.unwrap_or_else(|| Client::start(self.kind, &self.client));
        let answer = client.ask(self.kind, database, text);
        self.clients.lock().unwrap().push(client);
        match self.kind {
            Kind::Postgres => answer,
            Kind::Mysql => answer.replace('\t', "|"),
        }
    }

    /// Asks where it does not matter which database it is.
    pub fn ask_anywhere(&self, text: &str) -> String {
        let database = match self.kind {
            Kind::Postgres => "postgres",
            Kind::Mysql => "information_schema",
        };
        self.ask(database, text)
    }

    /// Makes a new database, which is there as long as what this gives.
    pub fn database(&'static self, name: &str) -> Database {
        // Another file of tests can run at the same time.
        let name = format!("{}_{name}", env!("CARGO_CRATE_NAME"));
        let database = Database { server: self, name };
        let name = &database.name;
        let create = match self.kind {
            Kind::Postgres => format!("create database {name}"),
            // Its texts are compared as in the others. Usually, `a` is the same as `A`.
            Kind::Mysql => {
                let (user, _) = self.who.split_once(':').unwrap();
                format!(
                    "create database {name} collate utf8mb4_0900_bin;\ngrant all on {name}.* to {user}"
                )
            }
        };
        self.ask_anywhere(&format!("{};\n{create}", database.dropped()));
        database
    }
}

/// The server that the variables say, if there is one.
pub fn server(kind: Kind) -> Option<&'static Server> {
    static SERVERS: [OnceLock<Option<Server>>; 2] = [const { OnceLock::new() }; 2];
    let server = SERVERS[kind as usize].get_or_init(|| Server::find(kind));
    if server.is_none() {
        let name = kind.scheme();
        println!("there is no server for these tests; see tests/{name}/run.sh");
    }
    server.as_ref()
}

pub struct Database {
    server: &'static Server,
    pub name: String,
}

impl Drop for Database {
    fn drop(&mut self) {
        // After a failure, it can be of use.
        if !std::thread::panicking() {
            self.server.ask_anywhere(&self.dropped());
        }
    }
}

impl Database {
    fn dropped(&self) -> String {
        let name = &self.name;
        match self.server.kind {
            Kind::Postgres => {
                format!("set client_min_messages = error;\ndrop database if exists {name} (force)")
            }
            Kind::Mysql => format!("drop database if exists {name}"),
        }
    }

    pub fn url(&self) -> String {
        self.url_at(&self.server.at)
    }

    /// The same, but by another way.
    pub fn url_at(&self, at: &str) -> String {
        let Server { kind, who, .. } = self.server;
        format!("{}://{who}@{at}/{}", kind.scheme(), self.name)
    }

    pub fn ask(&self, text: &str) -> String {
        self.server.ask(&self.name, text)
    }
}

pub fn as_text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// What nearly all programs here need.
pub const COMMON: &str = r#"
import std/sql

pub fn url(name: String) -> String {
    return match Env.get(name) { Some(url) => url, None => "" }
}

pub fn kind(error: sql.Error) -> String {
    return match error {
        Exists(_) => "Exists"
        NotAllowed(_) => "NotAllowed"
        Again(_) => "Again"
        NotSent(_) => "NotSent"
        NoAnswer(_) => "NoAnswer"
        Failed(_) => "Failed"
    }
}

pub fn count(db: sql.Database, query: Sql) -> Int {
    let found: Result<Option<Int>, sql.Error> = db.first(query)
    return match found {
        Ok(found) => match found { Some(n) => n, None => 0 }
        Err(error) => {
            print("cannot count: ${kind(error)} ${error}")
            return -1
        }
    }
}

"#;

/// Puts a program into a folder of its own.
pub fn folder(name: &str, source: &str) -> PathBuf {
    let dir = start::place().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.cns"), format!("{COMMON}{source}")).unwrap();
    dir
}

pub fn command(dir: &std::path::Path, url: &str) -> Command {
    let mut command = start::cns(dir, &["run", "main.cns"]);
    command.env("DATABASE_URL", url).stdin(Stdio::null());
    command
}

/// Runs a program, and gives what it prints. It must not have anything to complain about.
pub fn run(dir: &std::path::Path, url: &str) -> String {
    printed(command(dir, url).output().unwrap())
}

pub fn printed(output: Output) -> String {
    let err = as_text(&output.stderr);
    let out = as_text(&output.stdout);
    assert_eq!((output.status.code(), err.as_str()), (Some(0), ""), "{out}");
    out
}

/// Does something for each number, a few at once.
pub fn in_parallel(count: usize, run: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        return;
                    }
                    run(i);
                }
            });
        }
    });
}

/// What happens to the bytes of a connection.
#[derive(Clone, Copy)]
pub struct Fate {
    /// It breaks after this many to the server, or this many from there.
    pub breaks: [usize; 2],
    /// After how many from the server another one is changed, and how.
    pub changes: Option<(usize, u8)>,
}

/// Goes to a server, but what gets there and back depends on the number of the connection. Gives its
/// address, and how many there were.
pub fn proxy(
    to: &str,
    fate: impl Fn(usize) -> Fate + Send + 'static,
) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap().to_string();
    let (to, count) = (to.to_string(), Arc::new(AtomicUsize::new(0)));
    let counted = Arc::clone(&count);
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let (Ok(client), Ok(server)) = (client, TcpStream::connect(&to)) else {
                continue;
            };
            let fate = fate(counted.fetch_add(1, Ordering::Relaxed));
            for stream in [&client, &server] {
                stream.set_nodelay(true).unwrap();
                // After a change, both can wait for the other one.
                let at_most = fate.changes.map(|_| Duration::from_millis(100));
                stream.set_read_timeout(at_most).unwrap();
            }
            let ways = [
                (client.try_clone(), server.try_clone(), None),
                (Ok(server), Ok(client), fate.changes),
            ];
            for ((from, to, changes), most) in ways.into_iter().zip(fate.breaks) {
                let (from, to) = (from.unwrap(), to.unwrap());
                std::thread::spawn(move || relay(from, to, most, changes));
            }
        }
    });
    (at, count)
}

fn relay(mut from: TcpStream, mut to: TcpStream, most: usize, changes: Option<(usize, u8)>) {
    let (mut buffer, mut done) = ([0; 4096], 0);
    while done < most {
        let room = buffer.len().min(most - done);
        let Ok(count @ 1..) = from.read(&mut buffer[..room]) else {
            break;
        };
        if let Some((every, change)) = changes {
            for (byte, at) in buffer[..count].iter_mut().zip(done + 1..) {
                *byte ^= if at % every == 0 { change } else { 0 };
            }
        }
        if to.write_all(&buffer[..count]).is_err() {
            break;
        }
        done += count;
    }
    let _ = (from.shutdown(Shutdown::Both), to.shutdown(Shutdown::Both));
}

/// Waits until nobody else uses the database, so that everything that happens has happened.
pub fn wait_until_quiet(database: &Database) {
    let query = match database.server.kind {
        Kind::Postgres => {
            "select count(*) from pg_stat_activity where datname = current_database()
             and backend_type = 'client backend' and pid <> pg_backend_pid()"
        }
        Kind::Mysql => {
            "select count(*) from information_schema.processlist
             where db = database() and id <> connection_id()"
        }
    };
    let end = Instant::now() + Duration::from_secs(30);
    while database.ask(query) != "0" {
        assert!(Instant::now() < end, "somebody still uses it");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Breaks connections after each byte, and checks that `program` knows what has happened. In it,
/// `COUNT` stands for how often it does something.
pub fn check_broken(server: &'static Server, program: &str) {
    // After how many bytes to break it at most, and how often each task does something. The first is
    // more than what is needed to sign in and do a few things.
    let (most, count) = match server.kind {
        Kind::Postgres => (1_900, 1_100),
        Kind::Mysql => (2_300, 2_500),
    };
    let database = server.database("broken");
    // The steps are there already. Otherwise it would take long until one connection is enough.
    let steps = program.replace("COUNT", "0");
    assert_eq!(run(&folder("broken_steps", &steps), &database.url()), "");

    let (at, connections) = proxy(&server.at, move |n| {
        let mut breaks = [usize::MAX; 2];
        // All of them, but not one after the other: some have to work early.
        breaks[n % 2] = 1 + n / 2 * 701 % most;
        Fate {
            breaks,
            changes: None,
        }
    });
    let dir = folder("broken", &program.replace("COUNT", &count.to_string()));
    let printed = run(&dir, &database.url_at(&at));
    let connections = connections.load(Ordering::Relaxed);
    wait_until_quiet(&database);

    let there = database.ask("select id, count(*) from t group by id order by id");
    let there: std::collections::HashMap<&str, &str> = there
        .lines()
        .map(|line| line.split_once('|').unwrap())
        .collect();
    let mut seen = std::collections::BTreeMap::new();
    for line in printed.lines() {
        let mut words = line.splitn(3, ' ');
        let (id, kind) = (words.next().unwrap(), words.next().unwrap());
        let count = there.get(id).copied().unwrap_or("0");
        // Never only one of the two rows.
        let is_right = match kind {
            "Ok" => count == "2",
            "NoAnswer" => count == "0" || count == "2",
            "NotSent" | "Again" => count == "0",
            _ => false,
        };
        assert!(is_right, "{count} rows are there after {line}");
        *seen.entry((kind, count)).or_insert(0) += 1;
    }
    println!("{connections} connections, and what the program knew: {seen:?}");
    assert_eq!(seen.values().sum::<usize>(), 10 * count);
    assert!(connections > 2 * most, "{connections}");
    for what in [
        ("Ok", "2"),
        ("NotSent", "0"),
        ("NoAnswer", "0"),
        ("NoAnswer", "2"),
    ] {
        assert!(seen.contains_key(&what), "{what:?}");
    }
}

/// Changes bytes on their way from the server. The program ends as always.
pub fn check_changed(server: &'static Server, program: &str) {
    let database = server.database("changed");
    let steps = program.replace("COUNT", "0");
    assert_eq!(run(&folder("changed_steps", &steps), &database.url()), "");

    let (at, connections) = proxy(&server.at, |n| {
        let mut random = Random((n as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let changes = Some((1 + random.below(3_000), 1 + random.below(255) as u8));
        Fate {
            breaks: [usize::MAX; 2],
            changes,
        }
    });
    let dir = folder("changed", &program.replace("COUNT", "400"));
    // It ends as always, with some result for each. An error can have several lines, if one of its
    // bytes was changed.
    let printed = run(&dir, &database.url_at(&at));
    let ids = printed.lines().map(|line| line.split(' ').next());
    let ids = ids.filter_map(|id| id?.parse::<u32>().ok());
    let ids: std::collections::HashSet<u32> = ids.collect();
    assert_eq!(ids.len(), 4_000, "{printed}");
    let connections = connections.load(Ordering::Relaxed);
    println!("{connections} connections with changed bytes");
    assert!(connections > 50);
}

/// Says what comes of the attempt to connect.
pub const CONNECTS: &str = r#"
pub fn main() {
    let start = Time.now()
    match sql.connect(url("DATABASE_URL"), []) {
        Ok(db) => print(count(db, sql"select 6 * 7"))
        Err(error) => print("${kind(error)} ${error}")
    }
    if Time.now() - start > Duration.seconds(8) { print("it took long") }
}
"#;

/// What the program says after this name and password, database, place and settings.
pub fn connects(url: &str) -> String {
    static DIR: LazyLock<PathBuf> = LazyLock::new(|| folder("connects", CONNECTS));
    let said = run(&DIR, url).replace("this could not be sent: ", "");
    said.trim_end().to_string()
}

/// Talks to one program. Gives everything that it has said.
pub fn false_server(
    kind: Kind,
    talk: impl FnOnce(&mut TcpStream, &mut Vec<u8>) + Send,
) -> (String, Vec<u8>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    std::thread::scope(|scope| {
        let heard = scope.spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut heard = Vec::new();
            talk(&mut stream, &mut heard);
            hear(&mut stream, &mut heard);
            heard
        });
        let said = connects(&format!("{}://me:hunter2@{at}/shop", kind.scheme()));
        let place = format!(
            "cannot connect to the database at 127.0.0.1, port {}: ",
            at.port()
        );
        (said.replace(&place, ""), heard.join().unwrap())
    })
}

/// Waits until something comes, and reads all of that. Nothing comes when the program is gone.
pub fn hear(stream: &mut TcpStream, heard: &mut Vec<u8>) {
    let mut buffer = [0; 4096];
    let mut at_most = Duration::from_secs(60);
    loop {
        stream.set_read_timeout(Some(at_most)).unwrap();
        let Ok(count @ 1..) = stream.read(&mut buffer) else {
            return;
        };
        heard.extend(&buffer[..count]);
        at_most = Duration::from_millis(50);
    }
}

/// How long to wait for one side before looking at the other one.
pub const SOON: Option<Duration> = Some(Duration::from_millis(1));

/// The client gets to see this certificate. Reading from the server must not take longer than
/// `SOON`.
pub fn relay_secure(
    client: TcpStream,
    config: &Arc<rustls::ServerConfig>,
    mut server: impl Read + Write,
) {
    let mut client = certificates::secure(client, config);
    if client.conn.complete_io(&mut client.sock).is_err() {
        // It does not trust this certificate.
        return;
    }
    client.sock.set_read_timeout(SOON).unwrap();
    let mut buffer = [0; 4096];
    let is_pause = |error: &std::io::Error| {
        matches!(
            error.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        )
    };
    loop {
        match client.read(&mut buffer) {
            Ok(count @ 1..) => server.write_all(&buffer[..count]).unwrap(),
            Err(error) if is_pause(&error) => {}
            _ => return,
        }
        match server.read(&mut buffer) {
            Ok(count @ 1..) => {
                if client.write_all(&buffer[..count]).is_err() {
                    return;
                }
            }
            Err(error) if is_pause(&error) => {}
            _ => return,
        }
    }
}

/// The address that this computer has for others, if there is one. Nothing goes out for this.
pub fn address_for_others() -> Option<std::net::IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

/// The user for simulated runs, and the password.
pub const ME: &str = "cns_tests:secret";

/// Some tests look at which databases there are, so no other one can make some at the same time.
pub static OTHERS: RwLock<()> = RwLock::new(());

/// Does the same for each server that there is.
pub fn with_each(test: impl Fn(&'static Server) + Sync) {
    let _others = OTHERS.read().unwrap_or_else(PoisonError::into_inner);
    with_all(test);
}

/// The same, but nothing else in this file runs in the meantime.
pub fn alone_with_each(test: impl Fn(&'static Server) + Sync) {
    let _alone = OTHERS.write().unwrap_or_else(PoisonError::into_inner);
    with_all(test);
}

fn with_all(test: impl Fn(&'static Server) + Sync) {
    std::thread::scope(|scope| {
        let threads = [Kind::Postgres, Kind::Mysql].map(|kind| {
            let test = &test;
            scope.spawn(move || server(kind).map(test))
        });
        for thread in threads {
            thread
                .join()
                .expect("one of the servers did something else");
        }
    });
}

impl Server {
    /// The URL that `--database` gets. This user can do what the language reference says, and no more.
    pub fn url(&self) -> String {
        static MADE: [Once; 2] = [const { Once::new() }; 2];
        MADE[self.kind as usize].call_once(|| {
            if self.is_mysql() {
                self.ask_anywhere(
                    "create user if not exists cns_tests identified by 'secret';
                     grant all on `cns\\_run\\_%`.* to cns_tests;
                     grant select on performance_schema.* to cns_tests",
                );
            } else if self
                .ask_anywhere("select 1 from pg_roles where rolname = 'cns_tests'")
                .is_empty()
            {
                self.ask_anywhere("create role cns_tests login createdb password 'secret'");
            }
        });
        self.url_for(ME, &self.at)
    }

    pub fn url_for(&self, who: &str, at: &str) -> String {
        format!("{}://{who}@{at}", self.kind.scheme())
    }

    pub fn is_mysql(&self) -> bool {
        self.kind == Kind::Mysql
    }

    /// For what is different in the two.
    pub fn pick<T>(&self, postgres: T, mysql: T) -> T {
        if self.is_mysql() { mysql } else { postgres }
    }

    /// The databases whose names start like this.
    pub fn databases(&self, start: &str) -> BTreeSet<String> {
        let all = self.ask_anywhere(self.pick(
            "select datname from pg_database",
            "select schema_name from information_schema.schemata",
        ));
        let found = all.lines().filter(|name| name.starts_with(start));
        found.map(str::to_string).collect()
    }
}

/// A program that is stopped if it is still there.
pub struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The names of the databases of programs. The last part is only a number.
pub fn programs_with_databases(server: &Server) -> BTreeSet<String> {
    let all = server.databases("cns_run_");
    let names = all
        .iter()
        .filter_map(|name| Some(name.rsplit_once('_')?.0.to_string()));
    names.collect()
}

pub fn wait_for(what: &str, is_there: impl Fn() -> bool) {
    let start = Instant::now();
    while !is_there() {
        assert!(start.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
