//! Simulated runs with databases on a real server.
//!
//! `tests/postgres/run.sh` and `tests/mysql/run.sh` start one, and say where it is. Without it, there is
//! nothing to do here.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "common/certificates.rs"]
mod certificates;
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/payments.rs"]
mod payments;
#[allow(dead_code)]
#[path = "common/transactions.rs"]
mod programs;
#[allow(dead_code)]
#[path = "common/servers.rs"]
mod servers;
#[allow(dead_code)]
#[path = "common/start.rs"]
mod start;

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError, RwLock};
use std::time::{Duration, Instant};

use programs::{For, Seen, check, patient, program};
use servers::{Fate, Kind, Server, as_text, folder, proxy, server};

/// The user for simulated runs, and the password.
const ME: &str = "cns_tests:secret";

/// Some tests look at which databases there are, so no other one can make some at the same time.
static OTHERS: RwLock<()> = RwLock::new(());

/// Does the same for each server that there is.
fn with_each(test: impl Fn(&'static Server) + Sync) {
    let _others = OTHERS.read().unwrap_or_else(PoisonError::into_inner);
    with_all(test);
}

/// The same, but nothing else in this file runs in the meantime.
fn alone_with_each(test: impl Fn(&'static Server) + Sync) {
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
    fn url(&self) -> String {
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

    fn url_for(&self, who: &str, at: &str) -> String {
        format!("{}://{who}@{at}", self.kind.scheme())
    }

    fn is_mysql(&self) -> bool {
        self.kind == Kind::Mysql
    }

    /// For what is different in the two.
    fn pick<T>(&self, postgres: T, mysql: T) -> T {
        if self.is_mysql() { mysql } else { postgres }
    }

    /// The databases whose names start like this.
    fn databases(&self, start: &str) -> BTreeSet<String> {
        let all = self.ask_anywhere(self.pick(
            "select datname from pg_database",
            "select schema_name from information_schema.schemata",
        ));
        let found = all.lines().filter(|name| name.starts_with(start));
        found.map(str::to_string).collect()
    }
}

/// What a program connects to. Nothing is there.
fn wanted(server: &Server) -> &'static str {
    server.pick(
        "postgres://shop:hidden@db.example.com/shop",
        "mysql://shop:hidden@db.example.com/shop",
    )
}

fn command(dir: &Path, server: &Server, args: &[&str]) -> Command {
    let mut command = start::cns(dir, &["run", "main.cns", "--database", &server.url()]);
    command.args(args).env("DATABASE_URL", wanted(server));
    command.stdin(Stdio::null());
    command
}

/// The exit code, and what the program printed.
fn cns(dir: &Path, server: &Server, args: &[&str]) -> (i32, String, String) {
    let output = command(dir, server, args).output().unwrap();
    let code = output.status.code().expect("it ends by itself");
    (code, as_text(&output.stdout), as_text(&output.stderr))
}

/// What it prints if all goes well.
fn good(dir: &Path, server: &Server, args: &[&str]) -> String {
    let (code, out, err) = cns(dir, server, args);
    assert_eq!(
        (code, err.as_str()),
        (0, ""),
        "{:?} {args:?}: {out}",
        server.kind
    );
    out
}

fn name(server: &Server, name: &str) -> String {
    format!("{}-{name}", server.kind.scheme())
}

/// Does something for each number, with this many threads.
fn in_threads(threads: usize, count: usize, run: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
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

/// Keeps every core busy as long as it is there.
struct Busy(Arc<AtomicBool>);

impl Busy {
    fn start() -> Self {
        let is_over = Arc::new(AtomicBool::new(false));
        let cores = std::thread::available_parallelism().map_or(4, usize::from);
        for _ in 0..2 * cores {
            let is_over = Arc::clone(&is_over);
            std::thread::spawn(move || {
                while !is_over.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        Busy(is_over)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// How many random programs to run for each server.
fn count() -> usize {
    let count = std::env::var("CNS_PROGRAMS").ok();
    count.map_or(60, |count| count.parse().unwrap())
}

fn first() -> u64 {
    let first = std::env::var("CNS_FIRST").ok();
    first.map_or(1, |first| first.parse().unwrap())
}

fn is_for(server: &Server) -> For {
    server.pick(For::Postgres, For::Mysql)
}

/// The transactions are like one after the other, and the seed alone decides which one comes first. This is
/// also so if some calls go wrong. The second time, everything takes much longer.
#[test]
fn random_programs_give_the_same_twice() {
    with_each(|server| {
        let seen = Mutex::new((Seen::default(), Vec::new()));
        let source = |i: usize| program(first() + i as u64, is_for(server));
        in_threads(3, count(), |i| {
            let (text, tasks) = source(i);
            let dir = start::place().join(name(server, &format!("random-{i}")));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("main.cns"), patient(&text)).unwrap();
            // Other calls go wrong in each program.
            let other = format!("{}", first() + i as u64 + 2);
            for args in [
                vec!["--seed", "1"],
                vec!["--seed", "2"],
                vec!["--faults", "--seed", &other],
            ] {
                let args: Vec<String> = args.into_iter().map(str::to_string).collect();
                let (out, err) = ended(&dir, server, &args);
                let mut new = Seen::default();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    check(&out, tasks, &mut new);
                }));
                assert!(
                    result.is_ok(),
                    "{} with {args:?}:\n{out}{err}",
                    dir.display()
                );
                let mut seen = seen.lock().unwrap();
                seen.0.add(new);
                seen.1.push((dir.clone(), args, (out, err)));
            }
        });
        let (sum, runs) = seen.into_inner().unwrap();
        println!("{:?}: {sum:?}", server.kind);
        if count() >= 60 {
            let of_others = server.pick(sum.not_serial, sum.in_a_circle);
            let enough = sum.committed > 250
                && sum.failed > 60
                && sum.stopped > 30
                && sum.between > 100
                && of_others > 10
                && sum.not_done > 10
                && sum.unknown_done + sum.unknown_undone > 0;
            assert!(enough, "{sum:?}");
        }

        let busy = Busy::start();
        in_threads(8, runs.len(), |i| {
            let (dir, args, before) = &runs[i];
            let now = ended(dir, server, args);
            assert_eq!(&now, before, "{} with {args:?}", dir.display());
        });
        drop(busy);
    });
}

/// What a program has printed that was not stopped. With `--faults`, there is also a list of them.
fn ended(dir: &Path, server: &Server, args: &[String]) -> (String, String) {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code, out, err) = cns(dir, server, &args);
    let has_faults = args.contains(&"--faults");
    assert!(
        code == 0 && (has_faults || err.is_empty()),
        "{:?} {args:?}: {out}{err}",
        server.kind
    );
    (out, err)
}

/// The same mistakes are found as with SQLite. As long as nobody has to wait, this is even so with the same
/// seeds, and to the letter.
#[test]
fn mistakes_are_found_with_faults() {
    with_each(|server| {
        let [here, there] = [For::Sqlite, is_for(server)].map(|is_for| {
            let kind = format!("{is_for:?}-for-{}", server.kind.scheme());
            let dir = start::place().join(format!("ways-{kind}"));
            let all = payments::all(is_for).enumerate().map(|(i, (way, source))| {
                payments::write(&dir, i, &source);
                way
            });
            let ways: Vec<_> = all.collect();
            (dir, ways)
        });
        let ways = here.1.len();
        assert_eq!(ways, there.1.len());
        in_threads(2, ways, |i| {
            let (file, way) = (format!("way{i}.cns"), here.1[i]);
            let on_server = |args: &[&str]| {
                let url = server.url();
                let args = [&["run", &file, "--database", &url, "--faults"], args].concat();
                let output = start::cns(&there.0, &args).output().unwrap();
                let code = output.status.code().unwrap();
                (code, as_text(&output.stdout), as_text(&output.stderr))
            };
            // In these, two tasks wait for each other.
            if payments::has_tasks(way) {
                let (code, out, err) = on_server(&["--seeds", "40"]);
                assert_eq!(code == 0, way.wrong.is_empty(), "{}: {out}{err}", way.name);
                return;
            }
            if way.wrong.is_empty() {
                let (code, out, err) = on_server(&["--seeds", "140"]);
                assert_eq!(code, 0, "{}: {out}{err}", way.name);
                return;
            }
            let without = |args: &[&str]| {
                let args = [&["run", &file, "--faults"], args].concat();
                let output = start::cns(&here.0, &args).output().unwrap();
                let code = output.status.code().unwrap();
                (code, as_text(&output.stdout), as_text(&output.stderr))
            };
            let (code, _, err) = without(&["--seeds", "1000"]);
            assert_eq!(code, 3, "{}: {err}", way.name);
            let (_, seed) = err.rsplit_once("use --seed ").unwrap();
            let (seed, _) = seed.split_once(' ').unwrap();
            let found = without(&["--seed", seed]);
            assert_eq!(found.0, 3, "{}", way.name);
            assert_eq!(on_server(&["--seed", seed]), found, "{}", way.name);
        });
    });
}

/// Moves money between accounts. `MOVE` says how.
const TRANSFERS: &str = r#"
fn tables() -> List<Sql> {
    return [
        sql"create table accounts (id int primary key, balance int not null check (balance >= 0))",
        sql"insert into accounts values (1, 100), (2, 100), (3, 100)",
        sql"create table moves (source int not null, target int not null, amount int not null)",
    ]
}

MOVE

fn transfer(db: sql.Database, source: Int, target: Int, amount: Int) { let _ = move(db, source, target, amount) }

fn mover(db: sql.Database, me: Int) {
    for i in 0..3 {
        let source = 1 + (me + i) % 3
        // Some of them are stopped somewhere in the middle.
        scope {
            let task = spawn transfer(db, source, 1 + source % 3, 7 * me + i)
            let _ = task.wait_at_most(Duration.milliseconds(3 + 4 * me))
        }
    }
}

fn check(db: sql.Database) {
    assert(count(db, sql"select sum(balance) from accounts") == 300)
    // Each balance is what the moves say.
    assert(count(db, sql"
        select count(*) from accounts where balance != 100
            + (select coalesce(sum(amount), 0) from moves where target = id)
            - (select coalesce(sum(amount), 0) from moves where source = id)") == 0)
}

fn checks(db: sql.Database) {
    for i in 0..5 {
        check(db)
        sleep(Duration.milliseconds(4))
    }
}

fn open() -> Result<sql.Database, sql.Error> { return sql.connect(url("DATABASE_URL"), tables()) }
"#;

const MOVERS: &str = r#"
fn main() {
    let db = match open() {
        Ok(db) => db
        Err(error) => {
            print(error)
            return
        }
    }
    scope {
        for i in 0..5 { spawn mover(db, i) }
        spawn checks(db)
    }
    check(db)
    print(count(db, sql"select count(*) from moves"))
}
"#;

const WHOLE: &str = r#"fn move(db: sql.Database, source: Int, target: Int, amount: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"update accounts set balance = balance + ${amount} where id = ${target}")?
    change.run(sql"update accounts set balance = balance - ${amount} where id = ${source}")?
    change.run(sql"insert into moves values (${source}, ${target}, ${amount})")?
    return change.commit()
}"#;

/// In all runs, the sum stays the same, as long as nobody forgets the transaction.
#[test]
fn transfers_keep_their_sum() {
    with_each(|server| {
        let source = |how: &str| TRANSFERS.replace("MOVE", how) + MOVERS;
        let dir = folder(&name(server, "transfers"), &source(WHOLE));
        assert_eq!(
            good(&dir, server, &["--seeds", "40"]),
            "no seed from 1 to 40 stops the program\n"
        );
        let counts = (1..8).map(|seed| good(&dir, server, &["--seed", &seed.to_string()]));
        let counts: BTreeSet<String> = counts.collect();
        assert!(counts.len() > 1, "{counts:?}");

        let forgotten = WHOLE
            .replace("let change = db.begin()?", "let change = db")
            .replace("return change.commit()", "return Ok(3)");
        // Others can change the balance before `begin`.
        let too_early = WHOLE
            .replace(
                "let change = db.begin()?",
                "let left = count(db, sql\"select balance from accounts where id = ${source}\") - amount\n    \
                 let change = db.begin()?",
            )
            .replace("balance = balance - ${amount}", "balance = ${left}");
        for (what, how) in [("forgotten", forgotten), ("too-early", too_early)] {
            let dir = folder(&name(server, what), &source(&how));
            let (code, out, err) = cns(&dir, server, &["--seeds", "40"]);
            assert_eq!(code, 3, "{what}: {out}{err}");
            assert!(err.contains("is false"), "{what}: {err}");
            let hint = err.lines().last().unwrap();
            let seed = hint.strip_prefix("This was seed ").unwrap();
            let (seed, hint) = seed.split_once('.').unwrap();
            let expected = format!(" To repeat it, use --seed {seed} and the same --database");
            assert_eq!(hint, expected);
            let again = cns(&dir, server, &["--seed", seed]);
            let before = err.lines().count() - 1;
            assert_eq!(again.0, 3);
            assert!(again.2.lines().eq(err.lines().take(before)), "{}", again.2);
        }
    });
}

/// `cns test` finds the same with the same seed, and leaves nothing on the server.
#[test]
fn tests_run_with_a_server() {
    const TESTS: &str = r#"
test "nothing is needed" { assert(1 + 1 == 2) }

test "the sum stays" {
    let db = open()?
    scope {
        for i in 0..5 { spawn mover(db, i) }
        spawn checks(db)
    }
    check(db)
}

test "it is a new one" {
    let db = open()?
    assert(count(db, sql"select count(*) from moves") == 0)
}
"#;
    let test = |dir: &Path, server: &Server, args: &[&str]| {
        let mut command = start::cns(dir, &["test", "main.cns"]);
        command.args(args).env("DATABASE_URL", wanted(server));
        let output = command.output().unwrap();
        assert_eq!(as_text(&output.stderr), "");
        (output.status.code(), as_text(&output.stdout))
    };
    alone_with_each(|server| {
        let source = |how: &str| TRANSFERS.replace("MOVE", how) + MOVERS + TESTS;
        let url = server.url();
        let dir = folder(&name(server, "tested"), &source(WHOLE));
        let args = ["--database", &url, "--seeds", "20"];
        let passed = "main: nothing is needed ... ok\nmain: the sum stays ... ok\n\
                      main: it is a new one ... ok\nall 3 tests passed\n";
        assert_eq!(test(&dir, server, &args), (Some(0), passed.to_string()));

        let forgotten = WHOLE
            .replace("let change = db.begin()?", "let change = db")
            .replace("return change.commit()", "return Ok(3)");
        let dir = folder(&name(server, "tested-forgotten"), &source(&forgotten));
        let (_, _, err) = cns(&dir, server, &["--seeds", "40"]);
        let seed = err.split("This was seed ").nth(1).unwrap();
        let seed = seed.split('.').next().unwrap();
        let (code, out) = test(&dir, server, &["--database", &url, "the sum"]);
        assert_eq!(code, Some(3), "{out}");
        let first = format!("main: the sum stays ... stopped with seed {seed}\n");
        assert!(out.starts_with(&first), "{out}");
        let hint = format!(
            "To repeat it, use: cns test --seed {seed} main.cns \"the sum stays\"\n\
             This also needs the same --database\n"
        );
        assert!(out.contains(&hint), "{out}");
        assert_eq!(server.databases("cns_run_"), BTreeSet::new());

        // Without a server, the test says what is missing.
        let (code, out) = test(&dir, server, &["it is"]);
        assert_eq!(code, Some(3), "{out}");
        assert!(out.contains("--database"), "{out}");
    });
}

/// Stops the same transfer after each half of a millisecond. Each query takes a whole one, however long
/// the server really needs.
#[test]
fn a_task_can_be_stopped_at_any_point() {
    const STOPS: &str = r#"
fn main() {
    let db = match open() {
        Ok(db) => db
        Err(error) => {
            print(error)
            return
        }
    }
    var text = ""
    for limit in 0..15 {
        let before = count(db, sql"select count(*) from moves")
        scope {
            let task = spawn transfer(db, 1, 2, 1)
            let _ = task.wait_at_most(Duration.microseconds(500 * limit))
        }
        check(db)
        text += "${count(db, sql"select count(*) from moves") - before}"
        // Nobody has to wait for it.
        let start = Time.now()
        transfer(db, 1, 2, 1)
        assert(Time.now() - start == Duration.milliseconds(5))
    }
    print(text)
}
"#;
    with_each(|server| {
        let source = TRANSFERS.replace("MOVE", WHOLE) + STOPS;
        let dir = folder(&name(server, "stops"), &source);
        // `begin`, three queries and `commit` take 5 ms. Exactly then, it can be both.
        let mut found = BTreeSet::new();
        for seed in 1..12 {
            let text = good(&dir, server, &["--seed", &seed.to_string()]);
            let text = text.trim().to_string();
            let is_right = text.starts_with("0000000000") && text.ends_with("1111");
            assert!(is_right, "{text}");
            found.insert(text);
        }
        assert_eq!(found.len(), 2, "{found:?}");
    });
}

/// Two transactions want the same rows, in another order.
#[test]
fn a_circle_ends_at_once() {
    const SOURCE: &str = r#"
fn change(db: sql.Database, first: Int, second: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"update t set n = n + 1 where id = ${first}")?
    sleep(Duration.milliseconds(20))
    change.run(sql"update t set n = n + 1 where id = ${second}")?
    return change.commit()
}

fn show(db: sql.Database, first: Int, second: Int) {
    let start = Time.now()
    let result = change(db, first, second)
    let is_quick = Time.now() - start < Duration.seconds(1)
    print("${first} ${match result { Ok(count) => "${count}", Err(error) => kind(error) }} ${is_quick}")
}

fn main() {
    let steps = [sql"create table t (id int primary key, n int not null)", sql"insert into t values (1, 0), (2, 0), (3, 0)"]
    let db = match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => db
        Err(error) => {
            print(error)
            return
        }
    }
    scope {
        spawn show(db, 1, 2)
        spawn show(db, 2, 3)
        spawn show(db, 3, 1)
    }
    print(count(db, sql"select sum(n) from t"))
}
"#;
    with_each(|server| {
        let dir = folder(&name(server, "circle"), SOURCE);
        let mut found = BTreeSet::new();
        for seed in 1..12 {
            let out = good(&dir, server, &["--seed", &seed.to_string()]);
            let ended = out.matches("Again").count();
            // PostgreSQL also ends those that wait for a row which then changes.
            assert!((1..3).contains(&ended), "{out}");
            assert_eq!(out.matches("true").count(), 3, "{out}");
            assert!(out.ends_with(&format!("\n{}\n", 2 * (3 - ended))), "{out}");
            found.insert(out);
        }
        assert!(found.len() > 2, "{found:?}");
    });
}

/// These 10 seconds are of the simulated clock.
#[test]
fn nobody_waits_for_longer_than_ten_seconds() {
    const SOURCE: &str = r#"
fn holds(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"update t set n = 1")?
    sleep(Duration.seconds(60))
    return change.commit()
}

fn hold(db: sql.Database) { show("holds", Time.now(), holds(db)) }

fn within(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"insert into u values (1)")?
    let _ = change.run(sql"update t set n = 2")
    // The transaction is over.
    return change.commit()
}

fn show(what: String, start: Time, result: Result<Int, sql.Error>) {
    let time = Time.now() - start
    print("${what} ${time} ${match result { Ok(count) => "${count}", Err(error) => "${error}" }}")
}

fn main() {
    let steps = [sql"create table t (n int)", sql"insert into t values (0)", sql"create table u (n int)"]
    let db = match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => db
        Err(error) => {
            print(error)
            return
        }
    }
    scope {
        spawn hold(db)
        sleep(Duration.milliseconds(5))
        // Reading never waits for others.
        print(count(db, sql"select n from t"))
        let first = Time.now()
        show("alone", first, db.run(sql"update t set n = 3"))
        let second = Time.now()
        show("within", second, within(db))
        let third = Time.now()
        show("table", third, db.run(sql"alter table t add m int"))
    }
    print("${count(db, sql"select n from t")} ${count(db, sql"select count(*) from u")}")
}
"#;
    with_each(|server| {
        let dir = folder(&name(server, "ten-seconds"), SOURCE);
        let start = Instant::now();
        let out = good(&dir, server, &["--seed", "1"]);
        let busy = "the database was busy with something else for 10 seconds";
        let expected = format!(
            "0\nalone 10.001s others were in the way: {busy}\n\
             within 10.004s others were in the way: something was locked for 10 seconds\n\
             table 10.001s others were in the way: {busy}\nholds 1m 0.003s 1\n1 0\n"
        );
        assert_eq!(out, expected);
        assert!(start.elapsed() < Duration::from_secs(30));
    });
}

/// What is different each time in a real run comes from the clock and the seed.
#[test]
fn the_server_has_the_clock_and_the_chance_of_the_run() {
    const SOURCE: &str = r#"
fn show(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<String>, sql.Error> = db.first(query)
    print("${what}: ${match found { Ok(found) => match found { Some(text) => text, None => "-" }, Err(error) => "${error}" }}")
}

fn day(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Time>, sql.Error> = db.first(query)
    print("${what}: ${match found { Ok(found) => match found { Some(time) => "${time}", None => "-" }, Err(error) => "${error}" }}")
}

fn change(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let start: Option<Time> = change.first(sql"select ${NOW}")?
    sleep(Duration.seconds(5))
    let later: Option<Time> = change.first(sql"select ${NOW}")?
    print("in a transaction: ${match start { Some(time) => "${time}", None => "-" }} ${match later { Some(time) => "${time}", None => "-" }}")
    return change.commit()
}

fn main() {
    let steps: List<Sql> = [STEPS]
    let db = match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => db
        Err(error) => {
            print(error)
            return
        }
    }
    sleep(Duration.hours(1))
    let _ = db.run(sql"insert into t (n) values (1)")
    TIMES
    CHANCE
    let _ = change(db)
}
"#;
    with_each(|server| {
        let (now, steps) = server.pick(
            (
                "now()",
                r#"
        sql"create table t (n int, day date default current_date, at timestamptz default now(), id uuid default gen_random_uuid())",
        sql"create function later() returns timestamptz language plpgsql as $$ begin return current_timestamp + interval '1 day'; end $$","#,
            ),
            (
                "now(6)",
                r#"
        sql"create table t (n int, day date default (current_date), at datetime(6) default current_timestamp(6), id char(36) default (uuid()))","#,
            ),
        );
        let times = server.pick(
            &[
                "select at from t",
                "select current_timestamp",
                "select clock_timestamp()",
                "select later()",
                "select current_timestamp(0)",
            ][..],
            &[
                "select at from t",
                "select current_timestamp(6)",
                "select sysdate(6)",
                "select now()",
            ],
        );
        let texts = server.pick(
            &[
                "select day::text from t",
                "select id::text from t",
                "select random()::text",
                "select gen_random_uuid()::text",
                "select current_date::text",
                "select localtime::text",
                "select 'current_date'",
                "select current_database()::text",
            ][..],
            &[
                "select cast(day as char) from t",
                "select id from t",
                "select cast(rand() as char)",
                "select uuid()",
                "select cast(current_date as char)",
                "select 'uuid()'",
                "select database()",
            ],
        );
        let calls = |name: &str, queries: &[&str]| -> String {
            let one = |query: &&str| {
                format!(
                    "{name}(db, \"{}\", sql\"{query}\")\n    ",
                    query.replace('"', "\\\"")
                )
            };
            queries.iter().map(one).collect()
        };
        let source = SOURCE
            .replace("${NOW}", now)
            .replace("STEPS", steps)
            .replace("TIMES", &calls("day", times))
            .replace("CHANCE", &calls("show", texts));
        let dir = folder(&name(server, "clock"), &source);
        let args = ["--now", "2031-02-03T04:05:06.5Z", "--seed", "7"];
        let out = good(&dir, server, &args);
        assert_eq!(good(&dir, server, &args), out);
        let other = good(
            &dir,
            server,
            &["--now", "2031-02-03T04:05:06.5Z", "--seed", "8"],
        );
        let lines = |out: &str| -> Vec<String> { out.lines().map(str::to_string).collect() };
        let is_chance = |line: &str| {
            let (what, _) = line.split_once(": ").unwrap();
            [
                "select id",
                "select random",
                "select gen_random",
                "select cast(rand",
                "select uuid",
            ]
            .iter()
            .any(|start| what.starts_with(start))
        };
        let mut chances = BTreeSet::new();
        for (one, two) in lines(&out).iter().zip(lines(&other)) {
            assert_eq!(*one == two, !is_chance(one), "{one}\n{two}");
            let (what, value) = one.split_once(": ").unwrap();
            if is_chance(one) {
                assert!(chances.insert(value.to_string()), "{out}");
                let is_id = what.contains("id");
                let is_right = match is_id {
                    true => {
                        value.len() == 36
                            && value.as_bytes()[14] == b'4'
                            && value.as_bytes()[19] == b'8'
                    }
                    false => value.starts_with("0.") || value.contains("e-"),
                };
                assert!(is_right, "{one}");
            } else if what == "select 'current_date'" || what == "select 'uuid()'" {
                assert_eq!(format!("select '{value}'"), what);
            } else if what.contains("database()") {
                assert_eq!(value, "shop");
            } else if what == "select later()" {
                assert!(value.starts_with("2031-02-04T05:05:06.5"), "{one}");
            } else if what.contains("localtime") {
                assert!(value.starts_with("05:05:06.5"), "{one}");
            } else {
                assert!(value.starts_with("2031-02-03"), "{one}");
                assert!(value.len() == 10 || value.contains("T05:05:0"), "{one}");
            }
        }
        assert_eq!(chances.len(), 3);
        let last = out.lines().last().unwrap();
        let (_, last) = last.split_once(": ").unwrap();
        let (start, later) = last.split_once(' ').unwrap();
        // For MySQL, each query has its own time.
        assert_eq!(start == later, !server.is_mysql(), "{last}");
    });
}

/// Some extensions have functions of their own for this. Only a superuser can replace those.
#[test]
fn extensions_have_the_chance_of_the_run() {
    const SOURCE: &str = r#"
fn main() {
    let steps = [
        sql"create extension pgcrypto",
        sql"create extension \"uuid-ossp\"",
        sql"create table t (a uuid default gen_random_uuid(), b uuid default public.uuid_generate_v4())",
        sql"insert into t select",
        sql"insert into t select",
    ]
    match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => {
            let ids: Result<List<String>, sql.Error> = db.all(sql"select a || ' ' || b from t")
            match ids { Ok(ids) => { for id in ids { print(id) } }, Err(error) => print(error) }
        }
        Err(error) => print(error)
    }
}
"#;
    let _others = OTHERS.read().unwrap_or_else(PoisonError::into_inner);
    let Some(server) = server(Kind::Postgres) else {
        return;
    };
    let dir = folder("extensions", SOURCE);
    let run = |who: &str, seed: &str| {
        let url = server.url_for(who, &server.at);
        let args = ["run", "main.cns", "--database", &url, "--seed", seed];
        let mut command = start::cns(&dir, &args);
        command.env("DATABASE_URL", wanted(server));
        let output = command.output().unwrap();
        assert_eq!(as_text(&output.stderr), "");
        as_text(&output.stdout)
    };
    let ids = run(&server.who, "1");
    let different: BTreeSet<&str> = ids.split_whitespace().collect();
    assert_eq!(different.len(), 4, "{ids}");
    assert_eq!(run(&server.who, "1"), ids);
    assert_ne!(run(&server.who, "2"), ids);
    // The others can still use them.
    server.url();
    assert_eq!(run(ME, "1").split_whitespace().count(), 4);
}

/// A program that needs databases for as long as it runs.
const LONG: &str = r#"
fn main() {
    let steps = [sql"create table t (n int)", sql"insert into t values (0)"]
    let db = match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => db
        Err(error) => {
            print(error)
            return
        }
    }
    for i in 0..COUNT { assert(count(db, sql"select n from t") == 0) }
    print("done")
}
"#;

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The names of the databases of programs. The last part is only a number.
fn programs_with_databases(server: &Server) -> BTreeSet<String> {
    let all = server.databases("cns_run_");
    let names = all
        .iter()
        .filter_map(|name| Some(name.rsplit_once('_')?.0.to_string()));
    names.collect()
}

fn wait_for(what: &str, is_there: impl Fn() -> bool) {
    let start = Instant::now();
    while !is_there() {
        assert!(start.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `cns` only removes its own databases, and those that a killed one has left there.
#[test]
fn nothing_is_left_behind_and_nothing_else_is_touched() {
    alone_with_each(|server| {
        // Not one that `cns` could have made.
        let others = [
            "cns_run_shop_1",
            "cns_run_0123456789abcdef",
            "cns_run_0123456789abcdef_1x",
        ];
        let quoted = |name: &str| server.pick(format!("\"{name}\""), format!("`{name}`"));
        for name in others {
            server.ask_anywhere(&format!("drop database if exists {}", quoted(name)));
            server.ask_anywhere(&format!("create database {}", quoted(name)));
            server.ask(name, "create table kept (n int)");
            server.ask(name, "insert into kept values (5)");
        }
        let ours = |start: &BTreeSet<String>| -> BTreeSet<String> {
            let now = programs_with_databases(server);
            now.difference(start).cloned().collect()
        };
        let before = programs_with_databases(server);
        let long = folder(&name(server, "long"), &LONG.replace("COUNT", "1000000"));
        let short = folder(&name(server, "short"), &LONG.replace("COUNT", "3"));

        // One that is still there keeps what it has.
        let running = Running(command(&long, server, &["--seed", "1"]).spawn().unwrap());
        wait_for("it makes a database", || {
            ours(&before).len() == 1 && {
                let name = ours(&before).pop_first().unwrap();
                server.databases(&name).len() == server.pick(2, 1)
            }
        });
        let its = ours(&before);
        assert_eq!(
            good(&short, server, &["--seeds", "3"]),
            "no seed from 1 to 3 stops the program\n"
        );
        assert_eq!(ours(&before), its);
        // Now nobody needs it any more.
        drop(running);
        assert_eq!(ours(&before), its);
        wait_for("the next one removes it", || {
            assert_eq!(good(&short, server, &["--seed", "1"]), "done\n");
            ours(&before).is_empty()
        });

        for name in others {
            assert_eq!(server.ask(name, "select n from kept"), "5");
            server.ask_anywhere(&format!("drop database {}", quoted(name)));
        }
    });
}

/// PostgreSQL can be looking after the tables of a run when it is over. The user for these runs has no right
/// to end that, but the database has to go.
#[test]
fn a_database_goes_while_the_server_looks_after_it() {
    const SOURCE: &str = r#"
fn main() {
    // With so many tables, this takes a while.
    let steps = [sql"do $$ begin for i in 1..400 loop execute 'create table t' || i || ' (n int)'; end loop; end $$"]
    let db = match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => db
        Err(error) => {
            print(error)
            return
        }
    }
    for i in 0..4000 {
        // Whatever the server does by itself has no user.
        if count(db, sql"select count(*) from pg_stat_activity where datname = current_database() and usename is null") > 0 {
            print("now")
            return
        }
        let _ = count(db, sql"select count(*) from pg_sleep(0.005)")
    }
    print("never")
}
"#;
    let _others = OTHERS.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(server) = server(Kind::Postgres) {
        let dir = folder("looks-after", SOURCE);
        let seen = good(&dir, server, &["--seed", "1"]);
        // By default, a server only looks after its databases once a minute.
        let needs = "the server needs autovacuum_naptime=1, as in tests/postgres/run.sh";
        assert_eq!(seen, "now\n", "{needs}");
    }
}

/// A run says nothing about a program if something is wrong with the server.
#[test]
fn a_server_that_does_not_work_is_an_error() {
    alone_with_each(|server| {
        let dir = folder(&name(server, "problems"), &LONG.replace("COUNT", "50"));
        let run = |database: &str, args: &[&str]| {
            let mut command = start::cns(&dir, &["run", "main.cns", "--database", database]);
            command.args(args).env("DATABASE_URL", wanted(server));
            let output = command.output().unwrap();
            let err = as_text(&output.stderr);
            assert!(!err.contains("secret") && !err.contains("hidden"), "{err}");
            (output.status.code().unwrap(), as_text(&output.stdout), err)
        };
        let wrong = |why: &str, (code, out, err): (i32, String, String)| {
            let last = err.lines().last().unwrap_or_default();
            assert!(
                last.starts_with("error: ") && last.contains(why),
                "{why}: {out}{err}"
            );
            assert_eq!(code, 2, "{why}: {out}{err}");
        };
        let url = server.url();
        wrong("--database is for tests, and needs --seed", run(&url, &[]));
        wrong("in another way", run("http://localhost", &["--seed", "1"]));
        let nobody = run(&server.url_for(ME, "127.0.0.1:1"), &["--seed", "1"]);
        wrong(
            "cannot connect to the database at 127.0.0.1, port 1: ",
            nobody,
        );
        let password = run(
            &server.url_for("cns_tests:wrong", &server.at),
            &["--seed", "1"],
        );
        wrong("cannot connect to the database at ", password);

        // It can come in, but not make anything.
        let guest = "cns_guest";
        let (make, remove) = server.pick(
            (
                "create role cns_guest login password 'secret'",
                "drop role if exists cns_guest",
            ),
            (
                "create user cns_guest identified by 'secret'",
                "drop user if exists cns_guest",
            ),
        );
        server.ask_anywhere(remove);
        server.ask_anywhere(make);
        let guest = run(
            &server.url_for(&format!("{guest}:secret"), &server.at),
            &["--seed", "1"],
        );
        wrong("cannot use the server at ", guest);
        server.ask_anywhere(remove);

        // The connection breaks at some time. Whatever the program makes of it, this is an error.
        for most in [3_000, 6_000, 9_000] {
            let (at, _) = proxy(&server.at, move |_| Fate {
                breaks: [most, usize::MAX],
                changes: None,
            });
            let (code, out, err) = run(&server.url_for(ME, &at), &["--seeds", "50"]);
            assert_eq!(code, 2, "{most}: {out}{err}");
        }

        // A program that wants the other kind of database.
        let mut other = start::cns(
            &dir,
            &["run", "main.cns", "--seeds", "3", "--database", &url],
        );
        let wanted = server.pick("mysql://me@localhost/shop", "postgres://me@localhost/shop");
        let output = other.env("DATABASE_URL", wanted).output().unwrap();
        let [there, wanted] = server.pick(["PostgreSQL", "MySQL"], ["MySQL", "PostgreSQL"]);
        let why = format!("for simulated runs: it has {there}, but the program wants {wanted}\n");
        assert!(
            as_text(&output.stderr).ends_with(&why),
            "{}",
            as_text(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(2));
    });
    // Without a server, the program gets an error.
    let dir = folder("no-server", &LONG.replace("COUNT", "1"));
    let mut command = start::cns(&dir, &["run", "main.cns", "--seed", "1"]);
    command.env("DATABASE_URL", "postgres://me@localhost/shop");
    let output = command.output().unwrap();
    let expected = "a simulated run needs a server for tests, as `cns run --database` gives it; `sql.memory` needs none\n";
    assert_eq!(as_text(&output.stdout), expected);
}

/// The names of the databases are different each time, so nobody may see them. Two that have the same
/// URL are the same, and what is in them stays for the whole run.
#[test]
fn a_program_only_sees_its_own_names() {
    const SOURCE: &str = r#"
fn open(more: String, steps: List<Sql>) -> Result<sql.Database, sql.Error> { return sql.connect(url("DATABASE_URL") + more, steps) }

fn work() -> Result<Int, sql.Error> {
    let steps = [sql"create table t (n int primary key)"]
    let first = open("", steps)?
    var more = copy(steps)
    more.push(sql"insert into t values (7)")
    let second = open("", more)?
    let other = open("2", steps)?
    print("${count(first, sql"select n from t")} ${count(second, sql"select n from t")} ${count(other, sql"select count(*) from t")}")
    print(match open("", [sql"create table u (n int)"]) { Ok(_) => "?", Err(error) => "${error}" })
    let wrong = [first.run(sql"insert into nothing values (1)"), other.run(sql"drop table nothing"), first.run(sql"insert into t values (7)")]
    for result in wrong { print(match result { Ok(_) => "?", Err(error) => "${kind(error)} ${error}" }) }
    return Ok(0)
}

fn main() { match work() { Ok(_) => {}, Err(error) => print(error) } }
"#;
    with_each(|server| {
        let dir = folder(&name(server, "names"), SOURCE);
        let out = good(&dir, server, &["--now", "2031-02-03T04:05:06Z"]);
        assert_eq!(good(&dir, server, &["--now", "2031-02-03T04:05:06Z"]), out);
        assert!(out.starts_with("7 7 0\n"), "{out}");
        assert!(!out.contains("cns_run_") && !out.contains('?'), "{out}");
        if server.is_mysql() {
            assert!(out.contains("Table 'shop.nothing' doesn't exist"), "{out}");
        }
        assert!(
            out.ends_with("there is already a row with the same t.n\n") || out.contains("Exists"),
            "{out}"
        );
    });
}
