//! Runs programs with transactions, nearly all in simulated runs.
//!
//! In random programs, many tasks change a few rows, and some of them fail or are stopped. The
//! transactions note what they did, and doing the same one after the other has to give the same.

#[allow(dead_code)]
mod common;
#[path = "common/transactions.rs"]
mod programs;

use std::collections::BTreeSet;

use common::{cns, folder};
use programs::{For, Seen, check, patient, program};

/// Does something with each number, in as many threads as there are cores.
fn at_once<T: Send>(numbers: std::ops::Range<u64>, run: impl Fn(u64) -> T + Sync) -> Vec<T> {
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    in_threads(workers, numbers, run)
}

fn in_threads<T: Send>(
    workers: usize,
    numbers: std::ops::Range<u64>,
    run: impl Fn(u64) -> T + Sync,
) -> Vec<T> {
    let next = std::sync::atomic::AtomicU64::new(numbers.start);
    let work = || {
        let mut all = Vec::new();
        loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if i >= numbers.end {
                return all;
            }
            all.push(run(i));
        }
    };
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
        let all = threads.into_iter().map(|thread| thread.join().unwrap());
        all.flatten().collect()
    })
}

#[test]
fn random_transactions_are_like_one_after_the_other() {
    let dir = folder("sql-random-transactions", &[]);
    std::fs::create_dir_all(&dir).unwrap();
    let all = at_once(1..400, |number| {
        let (text, tasks) = program(number, For::Sqlite);
        let name = format!("{number}.cns");
        std::fs::write(dir.join(&name), text).unwrap();
        let mut seen = Seen::default();
        for seed in ["1", "2"] {
            let (code, out, err) = cns(&dir, &["run", "--seed", seed, &name]);
            let shown = format!("{name} with seed {seed}:\n{out}{err}");
            assert_eq!(code, 0, "{shown}");
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                check(&out, tasks, &mut seen);
            }));
            assert!(result.is_ok(), "{shown}");
        }
        seen
    });
    let mut sum = Seen::default();
    all.into_iter().for_each(|seen| sum.add(seen));
    let enough = sum.committed > 2_000
        && sum.failed > 500
        && sum.stopped > 300
        && sum.stopped_late > 10
        && sum.too_long > 5
        && sum.between > 1_000;
    assert!(enough, "{sum:?}");
}

/// If some calls go wrong, what the program is told about them is true, and the others are still like one
/// after the other.
#[test]
fn random_transactions_with_faults() {
    let dir = folder("sql-faulty-transactions", &[]);
    std::fs::create_dir_all(&dir).unwrap();
    let all = at_once(1..400, |number| {
        let (text, tasks) = program(number, For::Sqlite);
        let name = format!("{number}.cns");
        std::fs::write(dir.join(&name), patient(&text)).unwrap();
        let mut seen = Seen::default();
        // With the same seed, the same calls would go wrong in each program.
        for seed in 3 * number..3 * number + 3 {
            let args = ["run", "--seed", &seed.to_string(), "--faults", &name];
            let (code, out, err) = cns(&dir, &args);
            let shown = format!("{name} with seed {seed}:\n{out}{err}");
            assert_eq!(code, 0, "{shown}");
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                check(&out, tasks, &mut seen);
            }));
            assert!(result.is_ok(), "{shown}");
            if seed % 3 == 0 {
                assert_eq!(cns(&dir, &args), (code, out, err), "{shown}");
            }
        }
        seen
    });
    let mut sum = Seen::default();
    all.into_iter().for_each(|seen| sum.add(seen));
    let enough = sum.committed > 2_000
        && sum.stopped_late > 20
        && sum.between > 1_000
        && sum.not_done > 500
        && sum.unknown_done > 30
        && sum.unknown_undone > 15;
    assert!(enough, "{sum:?}");
    println!("{sum:?}");
}

/// The same in real runs, which take as long as the tasks sleep. So this is shorter.
#[test]
fn random_transactions_in_real_runs() {
    let dir = folder("sql-real-transactions", &[]);
    let all = in_threads(8, 1..160, |number| {
        let (text, tasks) = program(number, For::Sqlite);
        let text = text.replace("Duration.milliseconds(", "Duration.microseconds(50 * ");
        let dir = dir.join(number.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.cns"), text).unwrap();
        let (code, out, err) = cns(&dir, &["run", "main.cns"]);
        let shown = format!("{number}:\n{out}{err}");
        assert_eq!((code, err.as_str()), (0, ""), "{shown}");
        let mut seen = Seen::default();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            check(&out, tasks, &mut seen);
        }));
        assert!(result.is_ok(), "{shown}");
        for left in ["a.db-wal", "a.db-shm"] {
            assert!(!dir.join(left).exists(), "{shown}");
        }
        seen
    });
    let mut sum = Seen::default();
    all.into_iter().for_each(|seen| sum.add(seen));
    let enough = sum.committed > 300 && sum.failed > 80 && sum.stopped > 50 && sum.between > 200;
    assert!(enough, "{sum:?}");
    println!("{sum:?}");
}

/// Moves money between accounts. `MOVE` says how.
const TRANSFERS: &str = r#"import std/sql

fn tables() -> List<Sql> {
    return [
        sql"create table accounts (id int primary key, balance int not null check (balance >= 0)) strict",
        sql"insert into accounts with recursive i(n) as (select 1 union all select n + 1 from i where n < 5) select n, 100 from i",
        sql"create table moves (source int not null, target int not null, amount int not null) strict",
    ]
}

struct Move: sql.Row { source: Int, target: Int, amount: Int }

fn random_move(db: sql.Database) -> Result<Move, sql.Error> {
    let found: Option<Move> = db.first(sql"
        select id as source, 1 + (id + abs(random()) % 4) % 5 as target, 1 + abs(random()) % 80 as amount
        from accounts order by random()")?
    return match found { Some(found) => Ok(found), None => Err(sql.Error.Failed("there is no account")) }
}

MOVE

fn transfer(db: sql.Database, move: Move) { let _ = try_transfer(db, move) }

fn mover(db: sql.Database) {
    for i in 0..3 {
        match random_move(db) {
            // Some of them are stopped somewhere in the middle.
            Ok(move) => {
                let limit = Duration.milliseconds(move.amount % 30)
                scope {
                    let task = spawn transfer(db, move)
                    let _ = task.wait_at_most(limit)
                }
            }
            Err(error) => print(error)
        }
    }
}

fn check(db: sql.Database) -> Result<Int, sql.Error> {
    let sum: Option<Int> = db.first(sql"select sum(balance) from accounts")?
    match sum { Some(sum) => assert(sum == 500), None => assert(false) }
    // Each balance is what the moves say.
    let wrong: Option<Int> = db.first(sql"
        select count(*) from accounts where balance != 100
            + (select coalesce(sum(amount), 0) from moves where target = id)
            - (select coalesce(sum(amount), 0) from moves where source = id)")?
    match wrong { Some(wrong) => assert(wrong == 0), None => assert(false) }
    let moves: Option<Int> = db.first(sql"select count(*) from moves")?
    return Ok(match moves { Some(moves) => moves, None => 0 })
}

fn checks(db: sql.Database) {
    for i in 0..10 {
        let _ = check(db)
        sleep(Duration.milliseconds(3))
    }
}

fn work() -> Result<Int, sql.Error> {
    let db = sql.memory(tables())?
    scope {
        for i in 0..6 { spawn mover(db) }
        spawn checks(db)
    }
    return check(db)
}

fn main() {
    match work() {
        Ok(moves) => print(moves)
        Err(error) => {
            print(error)
            assert(false)
        }
    }
}
"#;

const WHOLE: &str = r#"fn try_transfer(db: sql.Database, move: Move) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"update accounts set balance = balance + ${move.amount} where id = ${move.target}")?
    change.run(sql"update accounts set balance = balance - ${move.amount} where id = ${move.source}")?
    change.run(sql"insert into moves values (${move.source}, ${move.target}, ${move.amount})")?
    return change.commit()
}"#;

fn with_move(how: &str) -> String {
    TRANSFERS.replace("MOVE", how)
}

#[test]
fn random_transfers_keep_their_sum() {
    let dir = folder("sql-transfers", &[("main.cns", &with_move(WHOLE))]);
    let (code, out, err) = cns(&dir, &["run", "--seeds", "1000", "main.cns"]);
    let expected = "no seed from 1 to 1000 stops the program\n";
    assert_eq!((code, out.as_str(), err.as_str()), (0, expected, ""));
    // Some of the 18 are stopped, and some are not.
    let counts = (1..20).map(|seed| {
        let (code, out, _) = cns(&dir, &["run", "--seed", &seed.to_string(), "main.cns"]);
        assert_eq!(code, 0);
        out.trim().parse::<usize>().unwrap()
    });
    let counts: BTreeSet<usize> = counts.collect();
    assert!(counts.len() > 3, "{counts:?}");
    assert!(
        counts.iter().all(|count| (2..18).contains(count)),
        "{counts:?}"
    );
}

/// Leaves out the transaction, or only the first query of it.
#[test]
fn a_forgotten_transaction_is_found() {
    let forgotten = WHOLE
        .replace("let change = db.begin()?", "let change = db")
        .replace("return change.commit()", "return Ok(3)");
    // Others can change the balance before `begin`.
    let too_early = r#"fn try_transfer(db: sql.Database, move: Move) -> Result<Int, sql.Error> {
    let before: Option<Int> = db.first(sql"select balance from accounts where id = ${move.source}")?
    let change = db.begin()?
    let left = match before { Some(before) => before - move.amount, None => 0 }
    change.run(sql"update accounts set balance = balance + ${move.amount} where id = ${move.target}")?
    change.run(sql"update accounts set balance = ${left} where id = ${move.source}")?
    change.run(sql"insert into moves values (${move.source}, ${move.target}, ${move.amount})")?
    return change.commit()
}"#;
    for (name, how) in [("forgotten", &*forgotten), ("too-early", too_early)] {
        let dir = folder(&format!("sql-{name}"), &[("main.cns", &with_move(how))]);
        let (code, out, err) = cns(&dir, &["run", "--seeds", "100", "main.cns"]);
        assert_eq!(code, 3, "{name}: {out}{err}");
        assert!(err.contains("is false"), "{name}: {err}");
    }
}

/// Stops the same transfer after each half of a millisecond. Each query takes a whole one.
#[test]
fn a_task_can_be_stopped_at_any_point() {
    let text = with_move(WHOLE);
    let (text, _) = text.split_once("fn main()").unwrap();
    let text = text.to_string()
        + r#"
fn stops(limit: Int) -> Result<Int, sql.Error> {
    let db = sql.memory(tables())?
    scope {
        let task = spawn transfer(db, Move { source: 1, target: 2, amount: 10 })
        let _ = task.wait_at_most(Duration.microseconds(500 * limit))
    }
    let count = check(db)?
    // Nobody has to wait for it.
    let start = Time.now()
    try_transfer(db, Move { source: 1, target: 2, amount: 10 })?
    assert(Time.now() - start == Duration.milliseconds(5))
    return Ok(count)
}

fn main() {
    var text = ""
    for limit in 0..15 {
        match stops(limit) { Ok(count) => text += "${count}", Err(error) => print(error) }
    }
    print(text)
}
"#;
    let dir = folder("sql-stops", &[("main.cns", &text)]);
    // `begin`, three queries and `commit` take 5 ms. Exactly then, it can be both.
    let mut found = BTreeSet::new();
    for seed in 1..20 {
        let (code, out, err) = cns(&dir, &["run", "--seed", &seed.to_string(), "main.cns"]);
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        let text = out.trim().to_string();
        assert!(
            text.starts_with("0000000000") && text.ends_with("1111"),
            "{text}"
        );
        found.insert(text);
    }
    assert_eq!(found.len(), 2, "{found:?}");
}

/// If an answer takes too long, its transaction is over as well.
#[test]
fn a_stopped_answer_leaves_no_transaction() {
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
    return change.commit()
}

fn get(path: String) {
    let start = Time.now()
    let result = http.get("http://localhost:8080${path}")
    // Never the 10 seconds after which a query gives up.
    let is_quick = Time.now() - start < Duration.seconds(6)
    match result { Ok(got) => print("${path} ${got.status} ${got.body} ${is_quick}"), Err(_) => print("${path} -") }
}

fn main() {
    let db = match sql.memory([sql"create table sales (n int) strict"]) { Ok(db) => db, Err(_) => return }
    scope {
        var settings = http.Settings.new(8080)
        settings.at_most = Duration.seconds(5)
        let server = spawn http.serve_with(settings, Shop { db: db })
        get("/")
        get("/sleeps")
        get("/")
        get("/ends")
        get("/")
        server.cancel()
    }
    let count: Result<Option<Int>, sql.Error> = db.first(sql"select count(*) from sales")
    match count { Ok(count) => match count { Some(count) => print(count), None => {} }, Err(_) => {} }
}
"#;
    let dir = folder("sql-service", &[("main.cns", SOURCE)]);
    let (code, out, err) = cns(&dir, &["run", "--now", "2026-12-24T09:30:00Z", "main.cns"]);
    let expected =
        "/ 200 1 true\n/sleeps 503  true\n/ 200 1 true\n/ends 200 0 true\n/ 200 1 true\n3\n";
    assert_eq!((code, out.as_str()), (0, expected), "{err}");
}

/// Only what is still there at the end would have changed the real files.
#[test]
fn only_a_commit_changes_a_file() {
    const SOURCE: &str = r#"import std/sql

fn change(path: String, query: Sql, stays: Bool) -> Result<Int, sql.Error> {
    let change = sql.open(path, [])?.begin()?
    change.run(query)?
    if !stays { return Ok(0) }
    return change.commit()
}

fn fails(path: String) -> Result<Int, sql.Error> {
    let change = sql.open(path, [])?.begin()?
    change.run(sql"insert into t values (3)")?
    let _ = change.run(sql"insert into nothing values (3)")
    return change.commit()
}

fn wrong_rows(path: String) -> Result<Int, sql.Error> {
    let rows: List<Bool> = sql.open(path, [])?.all(sql"insert into t values (3) returning 'text'")?
    return Ok(rows.len())
}

fn right_rows(path: String) -> Result<Int, sql.Error> {
    let rows: List<Int> = sql.open(path, [])?.all(sql"insert into t values (3) returning n")?
    return Ok(rows.len())
}

fn main() {
    let more = sql"insert into t values (2), (3)"
    let _ = change("undone.db", more, false)
    let _ = change("changed.db", more, true)
    let _ = change("same.db", sql"update t set n = 5 where n = 6", true)
    let _ = change("table.db", sql"create table u (n int) strict", true)
    let _ = change("no-table.db", sql"create table u (n int) strict", false)
    let _ = fails("failed.db")
    let _ = wrong_rows("wrong.db")
    let _ = right_rows("right.db")
}
"#;
    let dir = folder("sql-commits", &[("main.cns", SOURCE)]);
    let names = [
        "undone", "changed", "same", "table", "no-table", "failed", "wrong", "right",
    ];
    for name in names {
        let db = rusqlite::Connection::open(dir.join(format!("{name}.db"))).unwrap();
        db.execute_batch("create table t (n int) strict").unwrap();
    }
    let (code, out, err) = cns(&dir, &["run", "--seed", "1", "main.cns"]);
    let expected = "This run was simulated, and nothing on the disk has changed. \
                    These files would have:\n  changed.db\n  right.db\n  table.db\n";
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", expected));
}

/// Many tasks that wait for each other do not take long.
#[test]
fn many_can_wait() {
    const SOURCE: &str = r#"import std/sql

fn add(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let n: Option<Int> = change.first(sql"select n from t")?
    change.run(sql"update t set n = ${match n { Some(n) => n + 1, None => 0 }}")?
    return change.commit()
}

fn once(db: sql.Database) { match add(db) { Ok(_) => {}, Err(error) => print(error) } }

fn work() -> Result<Int, sql.Error> {
    let db = sql.memory([sql"create table t (n int not null) strict", sql"insert into t values (0)"])?
    scope { for i in 0..1000 { spawn once(db) } }
    let n: Option<Int> = db.first(sql"select n from t")?
    return Ok(match n { Some(n) => n, None => 0 })
}

fn main() { match work() { Ok(n) => print(n), Err(error) => print(error) } }
"#;
    let dir = folder("sql-many", &[("main.cns", SOURCE)]);
    let start = std::time::Instant::now();
    let (code, out, err) = cns(&dir, &["run", "--seed", "1", "main.cns"]);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "1000\n", ""));
    assert!(start.elapsed() < std::time::Duration::from_secs(20));
}
