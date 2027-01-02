//! Runs programs that use databases, in real runs.
//!
//! They have to give the same as in simulated runs. Then there is what only a real run can have:
//! a program that is killed, others that use the same file, and queries that take long.

// Some of these tests are not for Windows, and neither is what only they need.
#![cfg_attr(windows, allow(dead_code, unused_imports))]

#[allow(dead_code)]
mod common;
#[path = "common/images.rs"]
mod images;
#[allow(dead_code)]
#[path = "common/start.rs"]
mod start;

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use common::{Random, folder};
use rusqlite::Connection;

/// The names of the files in a folder, without the program itself.
fn files(dir: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(dir).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<String> = names.filter(|name| !name.ends_with(".cns")).collect();
    names.sort();
    names
}

/// Runs `cns` with a folder of its own for temporary files, and checks that it leaves none.
fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let temporary = dir.with_extension("temporary");
    let _ = std::fs::remove_dir_all(&temporary);
    std::fs::create_dir_all(&temporary).unwrap();
    let mut command = start::cns(dir, args);
    command.env("TMPDIR", &temporary);
    let mut running = Running::from(command.stderr(Stdio::piped()));
    let mut err = running.child.stderr.take().unwrap();
    let err = std::thread::spawn(move || {
        let mut text = String::new();
        err.read_to_string(&mut text).unwrap();
        text
    });
    let mut out = String::new();
    // Nothing here takes that long, unless it hangs.
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        match running.lines.recv_timeout(end - Instant::now()) {
            Ok(line) => out += &(line + "\n"),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => panic!("it hangs after:\n{out}"),
        }
    }
    let code = running.child.wait().unwrap().code().unwrap();
    assert_eq!(files(&temporary), Vec::<String>::new());
    (code, out, err.join().unwrap())
}

/// A program that runs, and gets killed at the end of the test if not before.
struct Running {
    child: Child,
    lines: Receiver<String>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Running {
    fn start(dir: &Path) -> Self {
        Running::from(&mut start::cns(dir, &["run", "main.cns"]))
    }

    fn from(command: &mut Command) -> Self {
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in out.split(b'\n') {
                let line = String::from_utf8(line.unwrap()).unwrap();
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        Running { child, lines }
    }

    /// The next line that it prints.
    fn line(&self) -> String {
        self.lines.recv_timeout(Duration::from_secs(60)).unwrap()
    }

    fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

#[test]
fn programs_do_the_same_as_in_simulated_runs() {
    // These show the time, take a minute, are different with each seed, or depend on which of two
    // queries is done first.
    let others = [
        "sql_functions",
        "sql_long_query",
        "sql_rows",
        "sql_tasks",
        "sql_turns",
    ];
    let all = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance");
    let all = std::fs::read_dir(all)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    let name = |path: &Path| path.file_stem().unwrap().to_str().unwrap().to_string();
    let is_one = |path: &PathBuf| {
        let name = name(path);
        name.starts_with("sql") && !others.contains(&&*name)
    };
    let programs: Vec<PathBuf> = all.filter(is_one).collect();
    assert!(programs.len() >= 5);
    for path in programs {
        let text = std::fs::read_to_string(&path).unwrap();
        let expected = text
            .lines()
            .filter_map(|line| line.split_once("// expect: "));
        let expected: String = expected
            .map(|(_, line)| line.trim_end().to_string() + "\n")
            .collect();
        let name = format!("sql-real-{}", name(&path));
        let dir = folder(&name, &[("main.cns", &text)]);
        for _ in 0..2 {
            let (code, out, err) = run(&dir, &["run", "main.cns"]);
            assert_eq!(
                (code, out, err.as_str()),
                (0, expected.clone(), ""),
                "{name}"
            );
            for left in files(&dir) {
                let is_done = !left.ends_with("-wal") && !left.ends_with("-shm");
                assert!(is_done, "{name}: {left}");
                std::fs::remove_file(dir.join(left)).unwrap();
            }
        }
    }
}

/// Ways to get at the files of databases, and to open what is none.
const FILES: &str = r#"import std/sql

fn attempt(what: String, path: String) {
    var result = ""
    if what == "read" { result = match File.read(path) { Ok(text) => "${text.len()}", Err(error) => "${error}" } }
    if what == "write" { result = match File.write(path, "x") { Ok(n) => "${n}", Err(error) => "${error}" } }
    if what == "append" { result = match File.append(path, "x") { Ok(n) => "${n}", Err(error) => "${error}" } }
    if what == "remove" { result = match File.remove(path) { Ok(there) => "${there}", Err(error) => "${error}" } }
    print("${what} ${path}: ${result}")
}

fn attempt_all(path: String) {
    for what in ["read", "write", "append", "remove"] { attempt(what, path) }
}

fn open(path: String) {
    match sql.open(path, []) {
        Ok(db) => {
            let count: Result<Option<Int>, sql.Error> = db.first(sql"select count(*) from sqlite_schema")
            match count {
                Ok(count) => match count { Some(count) => print("${path} has ${count}"), None => print("?") }
                Err(error) => print("${path}: ${error}")
            }
        }
        Err(error) => print(error)
    }
}

fn tables() -> List<Sql> { return [sql"create table t (n int not null) strict"] }

fn add(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"insert into t values (1)")?
    return change.commit()
}

fn count(db: sql.Database) -> Result<Int, sql.Error> {
    let count: Option<Int> = db.first(sql"select count(*) from t")?
    return Ok(match count { Some(count) => count, None => -1 })
}

fn show(result: Result<Int, sql.Error>) {
    match result { Ok(n) => print(n), Err(error) => print(error) }
}

// As long as something of it is there, it is open.
fn begin(path: String) -> Result<sql.Transaction, sql.Error> { return sql.open(path, tables())?.begin() }

fn use_it() -> Result<Int, sql.Error> {
    let db = sql.open("one.db", tables())?
    for path in ["one.db", "./one.db", "ONE/../one.db", "link.db", "one.db-wal", "one.db-shm", "one.db-journal"] {
        attempt_all(path)
    }
    attempt_all("two.db")
    for path in ["one.db-wal", "one.db-journal", "./one.db"] { open(path) }
    // It is the same one, whatever it is called.
    let second = sql.open("link.db", tables())?
    let third = sql.open("./one.db", tables())?
    add(db)?
    add(second)?
    add(third)?
    show(count(db))
    show(count(second))
    match begin("three.db") {
        Ok(change) => {
            attempt("read", "three.db")
            let _ = change.commit()
        }
        Err(error) => print(error)
    }
    attempt("remove", "three.db")
    return count(third)
}

fn main() {
    show(use_it())
    attempt_all("one.db-wal")
    attempt("append", "one.db")
    attempt("remove", "one.db")
    attempt_all("one.db")
    for path in ["text.db", "missing/a.db", ".", "", "folder/", "readonly.db", ":memory:", "dangling.db", "empty.db", "old.db", "log.db", "loop.db"] {
        open(path)
    }
    // Opens it again and again, with something that still goes on when it is closed.
    for i in 0..20 {
        match sql.open("again.db", tables()) {
            Ok(db) => { let _ = add(db) }
            Err(error) => print(error)
        }
    }
    match sql.open("again.db", tables()) { Ok(db) => show(count(db)), Err(error) => print(error) }
}
"#;

/// The same with files that others have made, and with links.
#[cfg(unix)]
#[test]
fn files_do_the_same_as_in_simulated_runs() {
    use std::os::unix::fs::symlink;
    let make = |name| {
        let dir = folder(
            name,
            &[("main.cns", FILES), ("ONE/x", ""), ("folder/x", "")],
        );
        std::fs::write(dir.join("text.db"), "This is only a text. ".repeat(50)).unwrap();
        std::fs::write(dir.join("empty.db"), "").unwrap();
        for name in ["old", "log", "readonly"] {
            let db = Connection::open(dir.join(format!("{name}.db"))).unwrap();
            let mode = if name == "log" { "wal" } else { "delete" };
            db.pragma_update(None, "journal_mode", mode).unwrap();
            db.execute_batch("create table t (n)").unwrap();
        }
        let readonly = dir.join("readonly.db");
        let mut permissions = std::fs::metadata(&readonly).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&readonly, permissions).unwrap();
        for (link, to) in [
            ("link.db", "one.db"),
            ("dangling.db", "new.db"),
            ("loop.db", "loop.db"),
        ] {
            symlink(to, dir.join(link)).unwrap();
        }
        dir
    };
    let simulated = run(
        &make("sql-files-simulated"),
        &["run", "--seed", "1", "main.cns"],
    );
    let dir = make("sql-files-real");
    let (code, out, err) = run(&dir, &["run", "main.cns"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    // The C library of Android has other words for this one, and Windows also has another number.
    let start = "cannot open `loop.db`: ";
    let line = out.lines().find(|line| line.starts_with(start)).unwrap();
    assert!(line.ends_with("(os error 40)") || line.ends_with("(os error 1921)"));
    let ours = format!("{start}Too many levels of symbolic links (os error 40)");
    let out = out.replace(line, &ours);
    for (found, expected) in out.lines().zip(simulated.1.lines()) {
        assert_eq!(found, expected);
    }
    assert_eq!(out, simulated.1);
    assert_eq!(
        out.matches("the program has this file open as a database")
            .count(),
        31
    );
    let left = files(&dir);
    let expected = [
        ":memory:",
        "ONE",
        "again.db",
        "dangling.db",
        "empty.db",
        "folder",
        "link.db",
        "log.db",
        "loop.db",
        "new.db",
        "old.db",
        "readonly.db",
        "text.db",
    ];
    assert_eq!(left, expected);
    let db = Connection::open(dir.join("again.db")).unwrap();
    let count: i64 = db
        .query_row("select count(*) from t", (), |row| row.get(0))
        .unwrap();
    assert_eq!(count, 20);
}

/// Many tasks change a database and print what they know to be done. It never ends.
const LOAD: &str = r#"import std/sql

fn tables() -> List<Sql> {
    return [
        sql"create table accounts (id int primary key, balance int not null) strict",
        sql"insert into accounts with recursive i(n) as (select 1 union all select n + 1 from i where n < 10) select n, 0 from i",
        sql"create table moves (id integer primary key autoincrement, source int not null, target int not null, amount int not null) strict",
        sql"create table triples (id integer primary key autoincrement, who int not null) strict",
    ]
}

fn move(db: sql.Database, source: Int, target: Int, amount: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"update accounts set balance = balance - ${amount} where id = ${source}")?
    let id: Option<Int> = change.first(sql"insert into moves (source, target, amount) values (${source}, ${target}, ${amount}) returning id")?
    change.run(sql"update accounts set balance = balance + ${amount} where id = ${target}")?
    change.commit()?
    return Ok(match id { Some(id) => id, None => -1 })
}

fn mover(db: sql.Database, me: Int) {
    var i = me
    while true {
        i += 7
        match move(db, i % 10 + 1, (i / 10) % 10 + 1, i % 50) { Ok(id) => print("moved ${id}"), Err(error) => print(error) }
    }
}

// One query is as good as a transaction.
fn adder(db: sql.Database, me: Int) {
    while true {
        let ids: Result<List<Int>, sql.Error> = db.all(sql"insert into triples (who) values (${me}), (${me}), (${me}) returning id")
        match ids { Ok(ids) => { for id in ids { print("added ${id}") } }, Err(error) => print(error) }
        match db.run(sql"insert into triples (who) values (${me}), (${me}), (${me})") { Ok(_) => print("more ${me}"), Err(error) => print(error) }
    }
}

// What anybody has seen must stay as well.
fn watcher(db: sql.Database) {
    while true {
        let last: Result<Option<Int>, sql.Error> = db.first(sql"select coalesce(max(id), 0) from moves")
        match last { Ok(last) => match last { Some(id) => print("seen ${id}"), None => {} }, Err(error) => print(error) }
        // Otherwise, most lines would be from here.
        sleep(Duration.milliseconds(2))
    }
}

fn main() {
    match sql.open("a.db", tables()) {
        Ok(db) => {
            print("open")
            scope {
                for i in 0..12 { spawn mover(db, i * 13) }
                for i in 0..4 { spawn adder(db, i) }
                for i in 0..3 { spawn watcher(db) }
            }
        }
        Err(error) => print(error)
    }
}
"#;

/// Kills a program again and again. Whatever it was told, the database has to have, and nothing
/// by half.
#[test]
fn what_was_committed_is_still_there_after_a_kill() {
    let dir = folder("sql-killed", &[("main.cns", LOAD)]);
    let mut random = Random(0x6b69_6c6c);
    let mut lines: Vec<String> = Vec::new();
    // All that the program was told so far.
    let (mut moves, mut triples) = (BTreeSet::new(), BTreeSet::new());
    let (mut added, mut last_seen) = ([0; 4], 0);
    let (mut looks, mut logs) = (0, 0);
    let start = Instant::now();
    for round in 0.. {
        let mut running = Running::start(&dir);
        // Some are killed while they open it. The others have to do something first, however busy
        // the computer is.
        if round % 5 > 0 {
            let first = (0..=random.below(100)).map(|_| running.line());
            lines.extend(first.filter(|line| line != "open"));
        }
        std::thread::sleep(Duration::from_micros(random.next() % 20_000));
        running.kill();
        lines.extend(running.lines.iter().filter(|line| line != "open"));
        logs += usize::from(dir.join("a.db-wal").exists());
        // Sometimes, the next one is the first to find the log.
        if round % 3 == 0 {
            continue;
        }

        let db = Connection::open(dir.join("a.db")).unwrap();
        let number = |query: &str| -> i64 { db.query_row(query, (), |row| row.get(0)).unwrap() };
        let ids = |table| -> BTreeSet<i64> {
            let mut all = db.prepare(&format!("select id from {table}")).unwrap();
            let all = all.query_map((), |row| row.get(0)).unwrap();
            all.map(|id| id.unwrap()).collect()
        };
        for line in lines.drain(..) {
            let Some((what, id)) = line.split_once(' ') else {
                panic!("{line}")
            };
            let id: i64 = id.parse().unwrap_or_else(|_| panic!("{line}"));
            match what {
                // Nobody else was told the same.
                "moved" => assert!(moves.insert(id), "{line}"),
                "added" => assert!(triples.insert(id), "{line}"),
                "more" => added[id as usize] += 1,
                "seen" => {
                    last_seen = last_seen.max(id);
                    looks += 1;
                }
                _ => panic!("{line}"),
            }
        }
        let found = ids("moves");
        assert!(moves.is_subset(&found), "round {round}");
        assert!(
            found.last().copied().unwrap_or(0) >= last_seen,
            "round {round}"
        );
        assert!(triples.is_subset(&ids("triples")), "round {round}");
        for (who, least) in added.iter().enumerate() {
            let found = number(&format!("select count(*) from triples where who = {who}"));
            assert!(
                found % 3 == 0 && found >= least * 3,
                "round {round}: {found} {least}"
            );
        }
        let wrong = number(
            "select count(*) from accounts where balance !=
                (select coalesce(sum(amount), 0) from moves where target = accounts.id)
                - (select coalesce(sum(amount), 0) from moves where source = accounts.id)",
        );
        let accounts = number("select count(*) from accounts");
        assert_eq!((wrong, accounts), (0, 10), "round {round}");
        let check = db.query_row("pragma integrity_check", (), |row| row.get(0));
        assert_eq!(check, Ok("ok".to_string()), "round {round}");

        let seen = format!(
            "{} moves, {} and {added:?} added, {looks} looks, {logs} logs",
            moves.len(),
            triples.len()
        );
        let enough = moves.len() > 300
            && triples.len() > 100
            && added.iter().sum::<i64>() > 20
            && looks > 200
            && logs > 40;
        if enough && round > 50 {
            println!("{seen} in {round} rounds");
            return;
        }
        // It takes longer if others keep the disk busy.
        assert!(start.elapsed() < Duration::from_secs(60), "{seen}");
    }
}

/// A query that takes too much memory or time stops the program, at the same place in both kinds
/// of runs.
#[test]
fn limits_do_the_same_as_in_simulated_runs() {
    const SOURCE: &str = r#"import std/sql

fn numbers(most: Int) -> Sql { return sql"with recursive i(n) as (select 1 union all select n + 1 from i limit ${most})" }

fn texts(db: sql.Database, most: Int) -> Result<Int, sql.Error> {
    let all: List<String> = db.all(sql"${numbers(most)} select printf('%1000d', n) from i")?
    return Ok(all.len())
}

fn main() {
    match sql.open("a.db", [sql"create table t (n int) strict"]) {
        Ok(db) => {
            for most in [10, 500, 5000, 50000] { match texts(db, most) { Ok(n) => print(n), Err(error) => print(error) } }
            let count: Result<Option<Int>, sql.Error> = db.first(sql"${numbers(-1)} select count(*) from i")
            print("?")
        }
        Err(error) => print(error)
    }
}
"#;
    let dir = folder("sql-limits", &[("main.cns", SOURCE)]);
    for (limits, code) in [
        (["--memory", "10"], "R0010"),
        (["--budget", "10000000"], "R0006"),
    ] {
        let limited = |more: &[&str]| {
            let mut args = vec!["run"];
            args.extend(limits);
            args.extend(more);
            run(&dir, &args)
        };
        let real = limited(&["main.cns"]);
        assert_eq!(
            (real.0, &real.1[..12]),
            (3, "10\n500\n5000\n"),
            "{}",
            real.2
        );
        assert!(real.2.contains(code), "{}", real.2);
        assert_eq!(files(&dir), ["a.db"]);
        assert_eq!(limited(&["--seed", "1", "main.cns"]), real);
    }
}

/// Quick queries go on while others take long, and those can be stopped.
#[test]
fn a_long_query_holds_up_nobody() {
    const SOURCE: &str = r#"import std/sql

fn numbers(most: Int) -> Sql { return sql"with recursive i(n) as (select 1 union all select n + 1 from i limit ${most})" }

fn quick(db: sql.Database) -> Result<Int, sql.Error> {
    let n: Option<Int> = db.first(sql"select 1")?
    let change = db.begin()?
    change.run(sql"insert into t values (1)")?
    return change.commit()
}

fn long(db: sql.Database, most: Int) -> Int {
    let count: Result<Option<Int>, sql.Error> = db.first(sql"${numbers(most)} select count(*) from i")
    return match count { Ok(count) => match count { Some(count) => count, None => -1 }, Err(error) => -2 }
}

fn endless(db: sql.Database, how: Int) -> Result<Int, sql.Error> {
    if how == 0 { return Ok(long(db, -1)) }
    if how == 1 { return db.run(sql"insert into t ${numbers(-1)} select n from i where n < 0") }
    let change = db.begin()?
    change.run(sql"insert into t values (-1)")?
    if how == 2 { return change.run(sql"insert into t ${numbers(-1)} select n from i where n < 0") }
    let count: Option<Int> = change.first(sql"${numbers(-1)} select count(*) from i")?
    return change.commit()
}

fn work() -> Result<Int, sql.Error> {
    let db = sql.open("a.db", [sql"create table t (n int not null) strict"])?
    assert(long(db, 300000) == 300000)
    scope {
        // If the others had to wait for it, they would do so forever.
        let task = spawn long(db, -1)
        var count = 0
        while count < 20 { count += quick(db)? }
        task.cancel()
    }
    // More of them than there are threads.
    scope {
        for i in 0..6 { spawn stopped(db, 0) }
        assert(quick(db)? == 1)
    }
    for how in 0..4 { stopped(db, how) }
    assert(quick(db)? == 1)
    let count: Option<Int> = db.first(sql"select count(*) from t where n = 1")?
    match count { Some(count) => print(count), None => {} }
    let none: Option<Int> = db.first(sql"select count(*) from t where n != 1")?
    match none { Some(none) => print(none), None => {} }
    return Ok(0)
}

fn stopped(db: sql.Database, how: Int) {
    scope {
        let task = spawn endless(db, how)
        match task.wait_at_most(Duration.milliseconds(50)) { Some(_) => print("it ended"), None => {} }
    }
}

fn main() {
    match work() { Ok(_) => {}, Err(error) => print(error) }
    let db = match sql.open("a.db", []) { Ok(_) => return, Err(error) => sql.memory([sql"create table t (n int) strict"]) }
    match db {
        Ok(db) => {
            scope {
                for how in 0..4 { let _ = spawn endless(db, how) }
                sleep(Duration.milliseconds(50))
                // The program stops, whatever still runs.
                assert(1 > 2)
            }
        }
        Err(error) => print(error)
    }
}
"#;
    let dir = folder("sql-long", &[("main.cns", SOURCE)]);
    start::prepare(&dir);
    let start = Instant::now();
    let (code, out, err) = run(&dir, &["run", "main.cns"]);
    assert_eq!((code, out.as_str()), (3, "22\n0\n"), "{err}");
    assert!(err.contains("1 > 2"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(30));
    assert_eq!(files(&dir), ["a.db"]);
}

/// Another program changes the same file, for a short time or for longer than anybody waits.
#[test]
fn others_can_be_in_the_way() {
    const SOURCE: &str = r#"import std/sql

fn tables() -> List<Sql> { return [sql"create table t (n int not null) strict"] }

fn show(what: String, start: Time, result: Result<Int, sql.Error>) {
    let waited = Time.now() - start
    match result {
        Ok(n) => print("${what}: ${n}")
        Err(error) => {
            assert(waited >= Duration.seconds(10))
            print("${what}: ${error}")
        }
    }
}

fn add(db: sql.Database, n: Int) -> Result<Int, sql.Error> { return db.run(sql"insert into t values (${n})") }

fn count(db: sql.Database) -> Result<Int, sql.Error> {
    let count: Option<Int> = db.first(sql"select count(*) from t")?
    return Ok(match count { Some(count) => count, None => -1 })
}

fn change(db: sql.Database, n: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"insert into t values (${n})")?
    return change.commit()
}

fn late(db: sql.Database, start: Time) {
    sleep(Duration.seconds(3))
    // This one does not wait for long enough to give up.
    let result = change(db, 4)
    let waited = Time.now() - start
    assert(waited >= Duration.seconds(10))
    show("late", start, result)
}

fn is_there(path: String) -> Bool { return match File.read(path) { Ok(_) => true, Err(_) => false } }

fn again(path: String) -> Result<Int, sql.Error> { return count(sql.open(path, [sql"create table t (n int not null) strict", sql"create table u (n int) strict"])?) }

fn work() -> Result<Int, sql.Error> {
    let db = sql.open("a.db", tables())?
    print("open")
    // The first one waits until the others are done.
    while count(db)? == 0 { sleep(Duration.milliseconds(5)) }
    let start = Time.now()
    show("short", start, add(db, 1))
    print("again")
    while !is_there("go") { sleep(Duration.milliseconds(5)) }
    scope {
        let start = Time.now()
        spawn show_add(db, start)
        spawn show_change(db, start)
        spawn show_open(start)
        spawn late(db, start)
        let task = spawn long(db)
        // Reading goes on.
        sleep(Duration.seconds(2))
        show("count", start, count(db))
        sleep(Duration.milliseconds(8500))
        task.cancel()
    }
    return count(db)
}

// Never ends, but nobody is in its way.
fn long(db: sql.Database) {
    let count: Result<Option<Int>, sql.Error> = db.first(sql"
        with recursive i(n) as (select 1 union all select n + 1 from i) select count(*) from i")
    match count { Ok(_) => print("long"), Err(error) => print("long: ${error}") }
}

fn show_add(db: sql.Database, start: Time) { show("add", start, add(db, 2)) }
fn show_change(db: sql.Database, start: Time) { show("change", start, change(db, 3)) }
fn show_open(start: Time) { show("open", start, again("b.db")) }

fn main() { show("end", Time.now(), work()) }
"#;
    let dir = folder("sql-others", &[("main.cns", SOURCE)]);
    let make = "create table t (n int not null) strict";
    let running = Running::start(&dir);
    assert_eq!(running.line(), "open");
    let db = Connection::open(dir.join("a.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    // Nobody can see what is not committed.
    db.execute_batch("insert into t values (0); begin immediate; insert into t values (-1)")
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    db.execute_batch("rollback").unwrap();
    assert_eq!(running.line(), "short: 1");
    assert_eq!(running.line(), "again");
    let other = Connection::open(dir.join("b.db")).unwrap();
    other.pragma_update(None, "journal_mode", "wal").unwrap();
    other
        .execute_batch(&format!("{make}; begin immediate"))
        .unwrap();
    db.execute_batch("begin immediate; insert into t values (-1)")
        .unwrap();
    std::fs::write(dir.join("go"), "").unwrap();
    let start = Instant::now();
    assert_eq!(running.line(), "count: 2");
    let mut late: Vec<String> = (0..3).map(|_| running.line()).collect();
    assert!(start.elapsed() > Duration::from_secs(9));
    db.execute_batch("rollback").unwrap();
    late.sort();
    let why = "others were in the way: the database was busy with something else for 10 seconds";
    let expected = ["add", "change", "open"].map(|what| format!("{what}: {why}"));
    assert_eq!(late, expected);
    assert_eq!(running.line(), "late: 1");
    assert_eq!(running.line(), "end: 3");
    assert!(running.lines.recv_timeout(Duration::from_secs(10)).is_err());
    drop((db, other));
    assert_eq!(files(&dir), ["a.db", "b.db", "go"]);
}

/// Whether an answer takes too long, forgets its transaction or fails, the next one can go on.
#[test]
fn a_service_goes_on_after_a_failed_answer() {
    const SOURCE: &str = r#"import std/http
import std/sql

struct Shop: http.Service {
    db: sql.Database

    fn answer(self, request: http.Request) -> http.Response {
        return match sell(self.db, request) {
            Ok(count) => http.text(200, "${count}")
            Err(error) => http.text(500, "${error}")
        }
    }
}

fn sell(db: sql.Database, request: http.Request) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"insert into sales values (1)")?
    if request.is("GET", "/sleeps") { sleep(Duration.hours(1)) }
    if request.is("GET", "/ends") { return Ok(0) }
    if request.is("GET", "/fails") { assert(change.run(sql"insert into sales values (2)")? == 0) }
    if request.is("GET", "/endless") {
        let n: Option<Int> = change.first(sql"with recursive i(n) as (select 1 union all select n + 1 from i) select count(*) from i")?
    }
    return change.commit()
}

fn get(path: String) {
    let start = Time.now()
    let result = http.get("http://localhost:PORT${path}")
    // Never the 10 seconds after which a query gives up.
    let is_quick = Time.now() - start < Duration.seconds(9)
    match result { Ok(got) => print("${path} ${got.status} ${got.body} ${is_quick}"), Err(_) => print("${path} -") }
}

fn some() { for path in ["/", "/ends", "/", "/fails", "/"] { get(path) } }

fn many(count: Int) { for i in 0..count { let _ = http.get("http://localhost:PORT/many") } }

fn main() {
    let db = match sql.open("a.db", [sql"create table sales (n int not null) strict"]) { Ok(db) => db, Err(_) => return }
    scope {
        var settings = http.Settings.new(PORT)
        settings.at_most = Duration.seconds(3)
        let server = spawn http.serve_with(settings, Shop { db: db })
        some()
        get("/sleeps")
        get("/")
        get("/endless")
        get("/")
        scope { for i in 0..20 { spawn many(10) } }
        server.cancel()
    }
    let count: Result<Option<Int>, sql.Error> = db.first(sql"select count(*) from sales")
    match count { Ok(count) => match count { Some(count) => print(count), None => {} }, Err(_) => {} }
}
"#;
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    drop(taken);
    let source = SOURCE.replace("PORT", &port);
    let dir = folder("sql-real-service", &[("main.cns", &source)]);
    let (code, out, err) = run(&dir, &["run", "main.cns"]);
    let expected = "/ 200 1 true\n/ends 200 0 true\n/ 200 1 true\n/fails 500  true\n\
                    / 200 1 true\n/sleeps 503  true\n/ 200 1 true\n/endless 503  true\n\
                    / 200 1 true\n205\n";
    assert_eq!((code, out.as_str()), (0, expected), "{err}");
    assert_eq!(files(&dir), ["a.db"]);
}

#[test]
fn an_image_goes_through_a_service() {
    let open = r#"sql.open("a.db", tables())"#;
    images::check("image", open, "blob", &[]);
    images::check("image_simulated", open, "blob", &["--seed", "1"]);
}

/// SQLite can only use the log again if nobody reads for a moment. Here, somebody always does.
#[test]
fn the_log_does_not_grow_without_end() {
    const SOURCE: &str = r#"import std/sql

fn add(db: sql.Database) -> Result<Int, sql.Error> {
    for i in 0..160 { db.run(sql"insert into t values (hex(zeroblob(500000)))")? }
    return Ok(0)
}

// Counts first, and then takes a while.
fn count(db: sql.Database) -> Result<Int, sql.Error> {
    let count: Option<Int> = db.first(sql"
        with recursive i(n) as (select (select count(*) from t) union all select n from i limit 20000)
        select max(n) from i")?
    return Ok(match count { Some(count) => count, None => 0 })
}

fn read(db: sql.Database, me: Int) -> Result<Int, sql.Error> {
    sleep(Duration.milliseconds(me * 5))
    while count(db)? < 160 { }
    return Ok(0)
}

fn show(result: Result<Int, sql.Error>) { match result { Ok(_) => {}, Err(error) => print(error) } }

fn main() {
    match sql.open("a.db", [sql"create table t (text text not null) strict"]) {
        Ok(db) => {
            scope {
                spawn adds(db)
                for i in 0..4 { spawn reads(db, i) }
            }
            print("done")
        }
        Err(error) => print(error)
    }
}

fn adds(db: sql.Database) { show(add(db)) }
fn reads(db: sql.Database, me: Int) { show(read(db, me)) }
"#;
    let dir = folder("sql-log", &[("main.cns", SOURCE)]);
    let mut running = Running::start(&dir);
    let mut longest = 0;
    while running.child.try_wait().unwrap().is_none() {
        let log = std::fs::metadata(dir.join("a.db-wal"));
        longest = longest.max(log.map_or(0, |about| about.len()));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(running.line(), "done");
    // It gets longer than usual, but then the others wait. On a busy computer, those that read can
    // take longer than that once. Then the log gets twice as long, but not the 154 MB of all changes.
    let longest = longest >> 20;
    assert!((20..135).contains(&longest), "{longest} MB");
    println!("{longest} MB");
}

/// Another program that closes the file must not think that it was the last one: it would remove
/// the log, and with it all that is written to it from then on.
#[cfg(unix)]
#[test]
fn others_cannot_take_the_log_away() {
    const SOURCE: &str = r#"import std/sql

fn tables() -> List<Sql> { return [sql"create table t (n int not null) strict"] }

fn is_there(path: String) -> Bool { return match File.read(path) { Ok(_) => true, Err(_) => false } }

fn add(db: sql.Database) { match db.run(sql"insert into t values (1)") { Ok(_) => {}, Err(error) => print(error) } }

fn work() -> Result<Int, sql.Error> {
    let db = sql.open("a.db", tables())?
    add(db)
    // Each of these would open and close the file once more.
    for path in ["a.db", "link.db", "hard.db", "a.db-wal", "a.db-shm"] {
        assert(!is_there(path))
        match File.append(path, "") { Ok(_) => assert(false), Err(_) => {} }
    }
    for path in ["a.db", "link.db", "hard.db"] {
        let second = sql.open(path, tables())?
        add(second)
    }
    print("open")
    while !is_there("go") { sleep(Duration.milliseconds(5)) }
    add(db)
    let count: Option<Int> = db.first(sql"select count(*) from t")?
    return Ok(match count { Some(count) => count, None => -1 })
}

fn main() { match work() { Ok(count) => print(count), Err(error) => print(error) } }
"#;
    let dir = folder("sql-taken", &[("main.cns", SOURCE), ("a.db", "")]);
    std::os::unix::fs::symlink("a.db", dir.join("link.db")).unwrap();
    std::fs::hard_link(dir.join("a.db"), dir.join("hard.db")).unwrap();
    let count = || -> i64 {
        let db = Connection::open(dir.join("a.db")).unwrap();
        db.query_row("select count(*) from t", (), |row| row.get(0))
            .unwrap()
    };
    let running = Running::start(&dir);
    assert_eq!(running.line(), "open");
    for _ in 0..3 {
        assert_eq!(count(), 4);
        assert!(dir.join("a.db-wal").exists());
    }
    std::fs::write(dir.join("go"), "").unwrap();
    assert_eq!(running.line(), "5");
    drop(running.lines.recv());
    assert_eq!(count(), 5);
}
