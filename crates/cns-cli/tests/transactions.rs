//! Runs programs with transactions, nearly all in simulated runs.
//!
//! In random programs, many tasks change a few rows, and some of them fail or are stopped. The
//! transactions note what they did, and doing the same one after the other has to give the same.

#[allow(dead_code)]
mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use common::{Random, cns, folder};

/// What all random programs start with. `state` counts the transactions, so each one has a
/// number, and `log` has what they saw and did.
const START: &str = r#"import std/sql

fn tables() -> List<Sql> {
    return [
        sql"create table state (n int not null) strict",
        sql"insert into state values (0)",
        sql"create table items (key int primary key, value int not null check (value >= 0)) strict",
        sql"create table log (n int primary key, who int not null, text text not null) strict",
        sql"create table single (who int, key int, value int) strict",
        // One query that does as much as a transaction.
        sql"create trigger one after insert on single begin
                update state set n = n + 1;
                insert into items values (new.key, new.value)
                    on conflict do update set value = excluded.value;
                insert into log select n, new.who, ' w' || new.key || '=' || new.value from state;
            end",
    ]
}

fn items() -> Sql {
    return sql"(select coalesce(group_concat(key || '=' || value, ','), '') from (select * from items order by key))"
}

fn begin(db: sql.Database) -> Result<sql.Transaction, sql.Error> {
    let change = db.begin()?
    change.run(sql"update state set n = n + 1")?
    return Ok(change)
}

fn end(change: take sql.Transaction, who: Int, text: String) -> Result<Int, sql.Error> {
    note(change, who, text)?
    return change.commit()
}

fn note(change: sql.Transaction, who: Int, text: String) -> Result<Int, sql.Error> {
    return change.run(sql"insert into log select n, ${who}, ${text} from state")
}

fn get(change: sql.Transaction, key: Int) -> Result<String, sql.Error> {
    let found: Option<Int> = change.first(sql"select value from items where key = ${key}")?
    return Ok(match found { Some(value) => " r${key}=${value}", None => " r${key}=-" })
}

fn see(change: sql.Transaction) -> Result<String, sql.Error> {
    let found: Option<String> = change.first(sql"select ${items()}")?
    return Ok(match found { Some(items) => " s${items}", None => "?" })
}

fn set(change: sql.Transaction, key: Int, value: Int) -> Result<String, sql.Error> {
    change.run(sql"insert into items values (${key}, ${value}) on conflict do update set value = excluded.value")?
    return Ok(" w${key}=${value}")
}

fn add(change: sql.Transaction, key: Int, more: Int) -> Result<String, sql.Error> {
    let new: List<Int> = change.all(sql"update items set value = value + ${more} where key = ${key} returning value")?
    if new.len() == 0 { return Ok(" a${key}=${more}:-") }
    return Ok(" a${key}=${more}:${new[0]}")
}

fn remove(change: sql.Transaction, key: Int) -> Result<String, sql.Error> {
    let count = change.run(sql"delete from items where key = ${key}")?
    return Ok(" d${key}=${count}")
}

fn wait(milliseconds: Int) -> Result<String, sql.Error> {
    sleep(Duration.milliseconds(milliseconds))
    return Ok("")
}

// These end the transaction with an error, which then stays the same.

fn below_zero(change: sql.Transaction) -> Result<String, sql.Error> {
    return same(change, set(change, 0, -1))
}

fn no_number(change: sql.Transaction) -> Result<String, sql.Error> {
    let wrong: Result<Option<Int>, sql.Error> = change.first(sql"insert into items values (99, 1) returning 'text'")
    return same(change, match wrong { Ok(_) => Ok(""), Err(error) => Err(error) })
}

fn same(change: sql.Transaction, first: Result<String, sql.Error>) -> Result<String, sql.Error> {
    let why = match first { Ok(_) => "?", Err(error) => "${error}" }
    let second = match get(change, 0) { Ok(_) => "??", Err(error) => "${error}" }
    let third = match set(change, 0, 1) { Ok(_) => "??", Err(error) => "${error}" }
    assert(why == second && why == third)
    return first
}

fn report(who: Int, result: Result<Int, sql.Error>) {
    match result { Ok(count) => print("ok ${who} ${count}"), Err(error) => print("failed ${who} ${error}") }
}

// What others see of it.
fn watch(db: sql.Database, pause: Int) {
    for i in 0..12 {
        look(db, "seen")
        sleep(Duration.milliseconds(pause))
    }
}

fn look(db: sql.Database, what: String) {
    let all: Result<Option<String>, sql.Error> = db.first(sql"select (select n from state) || ' ' || ${items()}")
    match all {
        Ok(all) => match all { Some(all) => print("${what} ${all}"), None => assert(false) }
        Err(error) => print("cannot look: ${error}")
    }
}

struct Entry: sql.Row { n: Int, who: Int, text: String }

fn finish(db: sql.Database) {
    let all: Result<List<Entry>, sql.Error> = db.all(sql"select * from log order by n")
    match all {
        Ok(all) => { for entry in all { print("log ${entry.n} ${entry.who}${entry.text}") } }
        Err(error) => print(error)
    }
    look(db, "end")
}
"#;

const KEYS: usize = 4;

/// Something that a transaction does, as a call that gives a text for the log.
fn step(random: &mut Random) -> String {
    let key = random.below(KEYS);
    match random.below(100) {
        0..25 => format!("get(change, {key})"),
        25..35 => "see(change)".to_string(),
        35..55 => format!("set(change, {key}, {})", random.below(100)),
        55..75 => format!("add(change, {key}, {})", random.below(40) as i64 - 10),
        75..85 => format!("remove(change, {key})"),
        85..95 => format!("wait({})", 1 << random.below(14)),
        95..98 => "below_zero(change)".to_string(),
        _ => "no_number(change)".to_string(),
    }
}

/// A function that does something in one transaction, and gives how many rows it changed.
fn transaction(random: &mut Random, who: usize) -> String {
    let count = 1 + random.below(6);
    let steps: Vec<String> = (0..count)
        .map(|_| format!("    text += {}?\n", step(random)))
        .collect();
    let (first, second) = steps.split_at(random.below(count + 1));
    let end = match random.below(10) {
        // It changes its mind, and all of it is undone.
        0 => format!(
            "    note(change, {who}, text)?\n    if text != \"\" || who() == 1 {{ return Err(sql.Error.Failed(\"no\")) }}\n"
        ),
        _ => String::new(),
    } + &format!("    return end(change, {who}, text)\n");
    let head = format!(
        "fn work{who}(db: sql.Database) -> Result<Int, sql.Error> {{\n    let change = begin(db)?\n    var text = \"\"\n"
    );
    match random.below(3) {
        // Another function or task does the rest.
        n @ (0 | 1) => {
            let call = format!("rest{who}(change, text)");
            let call = match n {
                0 => call,
                _ => format!("(spawn {call}).wait()"),
            };
            format!(
                "{head}{}    scope {{ return {call} }}\n}}\n\nfn rest{who}(change: take sql.Transaction, before: String) -> Result<Int, sql.Error> {{\n    var text = before\n{}{end}}}\n",
                first.concat(),
                second.concat()
            )
        }
        _ => format!("{head}{}{end}}}\n", steps.concat()),
    }
}

/// The same with a single query.
fn single(random: &mut Random, who: usize) -> String {
    let (key, value) = (random.below(KEYS), random.below(110) as i64 - 10);
    let query = format!("insert into single values ({who}, {key}, {value})");
    let body = match random.below(3) {
        0 => format!("    return db.run(sql\"{query}\")\n"),
        1 => format!(
            "    let all: List<Int> = db.all(sql\"{query} returning who\")?\n    return Ok(all.len())\n"
        ),
        // It does not stay, as the program cannot read the row.
        _ => format!(
            "    let first: Option<Bool> = db.first(sql\"{query} returning 'text'\")?\n    return Ok(-1)\n"
        ),
    };
    format!("fn work{who}(db: sql.Database) -> Result<Int, sql.Error> {{\n{body}}}\n")
}

fn program(seed: u64) -> (String, usize) {
    let random = &mut Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let tasks = 2 + random.below(10);
    let mut text = START.to_string() + "\nfn who() -> Int { return 1 }\n\n";
    let mut calls = String::new();
    for who in 0..tasks {
        text += &match random.below(4) {
            0 => single(random, who),
            _ => transaction(random, who),
        };
        let start = match random.below(3) {
            0 => format!(
                "    sleep(Duration.milliseconds({}))\n",
                1 << random.below(10)
            ),
            _ => String::new(),
        };
        // Some of those that are stopped have already committed.
        let end = match random.below(3) {
            0 => format!(
                "    sleep(Duration.milliseconds({}))\n",
                1 << random.below(10)
            ),
            _ => String::new(),
        };
        let _ = writeln!(
            text,
            "\nfn task{who}(db: sql.Database) {{\n{start}    let result = work{who}(db)\n{end}    report({who}, result)\n}}\n"
        );
        let db = random.pick(&["first", "second"]);
        let _ = match random.below(4) {
            // Can be stopped anywhere.
            0 => {
                let limit = 1 << random.below(13);
                let _ = writeln!(
                    text,
                    "fn limited{who}(db: sql.Database) {{\n    scope {{\n        let task = spawn task{who}(db)\n        let _ = task.wait_at_most(Duration.milliseconds({limit}))\n    }}\n}}\n"
                );
                writeln!(calls, "        spawn limited{who}({db})")
            }
            _ => writeln!(calls, "        spawn task{who}({db})"),
        };
    }
    let open = match random.below(3) {
        0 => "let first = sql.memory(tables())?\n    let second = first",
        // Two connections, which know nothing about each other.
        _ => {
            "let first = sql.open(\"a.db\", tables())?\n    let second = sql.open(\"a.db\", tables())?"
        }
    };
    let _ = write!(
        text,
        "fn run() -> Result<Int, sql.Error> {{
    {open}
    scope {{
{calls}        spawn watch(second, {})
    }}
    finish(first)
    return Ok(0)
}}

fn main() {{ match run() {{ Ok(_) => print(\"done\"), Err(error) => print(\"cannot open: ${{error}}\") }} }}
",
        1 + random.below(700)
    );
    (text, tasks)
}

/// What `items` has.
type Items = BTreeMap<usize, i64>;

fn shown(items: &Items) -> String {
    let all: Vec<String> = items.iter().map(|(k, v)| format!("{k}={v}")).collect();
    all.join(",")
}

/// Does again what is in the log, checks what it saw, and gives how many rows it changed.
fn replay(items: &mut Items, steps: &str) -> usize {
    let mut changed = 0;
    for step in steps.split(' ').filter(|step| !step.is_empty()) {
        let (kind, rest) = step.split_at(1);
        if kind == "s" {
            assert_eq!(rest, shown(items));
            continue;
        }
        let (key, value) = rest.split_once('=').unwrap();
        let key: usize = key.parse().unwrap();
        let text = |value: Option<&i64>| value.map_or("-".to_string(), i64::to_string);
        match kind {
            "r" => assert_eq!(value, text(items.get(&key))),
            "w" => {
                items.insert(key, value.parse().unwrap());
                changed += 1;
            }
            "a" => {
                let (more, new) = value.split_once(':').unwrap();
                if let Some(value) = items.get_mut(&key) {
                    *value += more.parse::<i64>().unwrap();
                    changed += 1;
                }
                assert_eq!(new, text(items.get(&key)));
            }
            _ => {
                let was_there = items.remove(&key).is_some();
                assert_eq!((kind, value), ("d", ["0", "1"][usize::from(was_there)]));
                changed += usize::from(was_there);
            }
        }
    }
    changed
}

/// What happened in some runs, to see that the test checks something.
#[derive(Debug, Default)]
struct Seen {
    committed: usize,
    failed: usize,
    stopped: usize,
    /// Stopped, but only after the commit.
    stopped_late: usize,
    too_long: usize,
    /// How often others saw a number that is neither the first nor the last one.
    between: usize,
}

impl Seen {
    fn add(&mut self, more: Seen) {
        self.committed += more.committed;
        self.failed += more.failed;
        self.stopped += more.stopped;
        self.stopped_late += more.stopped_late;
        self.too_long += more.too_long;
        self.between += more.between;
    }
}

fn check(out: &str, tasks: usize, seen: &mut Seen) {
    assert!(out.ends_with("\ndone\n"));
    let lines: Vec<(&str, &str)> = out
        .lines()
        .filter_map(|line| line.split_once(' '))
        .collect();
    let all = |what| {
        let found = lines.iter().filter(move |(kind, _)| *kind == what);
        found.map(|(_, rest)| *rest)
    };
    // One after the other, in the order of their numbers.
    let mut items = Items::new();
    let mut after = vec![String::new()];
    let mut committed = BTreeMap::new();
    for (i, entry) in all("log").enumerate() {
        let (n, entry) = entry.split_once(' ').unwrap();
        assert_eq!(n, (i + 1).to_string());
        let (who, steps) = entry.split_once(' ').unwrap_or((entry, ""));
        let changed = replay(&mut items, steps);
        after.push(shown(&items));
        assert!(committed.insert(who, changed).is_none());
    }
    let last = after.len() - 1;
    let mut before = 0;
    for look in all("seen") {
        let (n, look) = look.split_once(' ').unwrap();
        let n: usize = n.parse().unwrap();
        assert_eq!(look, after[n]);
        // Nothing that was committed goes away again.
        assert!(n >= before);
        before = n;
        seen.between += usize::from(0 < n && n < last);
    }
    let end = format!("{last} {}", after[last]);
    assert_eq!(all("end").collect::<Vec<_>>(), [end]);

    let mut known = BTreeSet::new();
    for result in all("ok") {
        let (who, count) = result.split_once(' ').unwrap();
        // The others also change the number and the log.
        let rows = committed[who];
        assert!(count == (rows + 2).to_string() || (count, rows) == ("1", 1));
        known.insert(who);
        seen.committed += 1;
    }
    for result in all("failed") {
        let (who, why) = result.split_once(' ').unwrap();
        assert!(!committed.contains_key(who));
        known.insert(who);
        let reasons = [
            "this is not allowed: CHECK constraint failed: value >= 0",
            "expected a whole number, found a text",
            "expected a boolean, or 0 or 1, found a text",
            "expected a boolean, or 0 or 1, found another text",
            "no",
            "others were in the way: the database was busy with something else for 10 seconds",
        ];
        assert!(reasons.contains(&why), "{why}");
        seen.failed += 1;
        seen.too_long += usize::from(why.ends_with("seconds"));
    }
    for who in 0..tasks {
        let who = who.to_string();
        if !known.contains(&*who) {
            seen.stopped += 1;
            seen.stopped_late += usize::from(committed.contains_key(&*who));
        }
    }
}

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
        let (text, tasks) = program(number);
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

/// The same in real runs, which take as long as the tasks sleep. So this is shorter.
#[test]
fn random_transactions_in_real_runs() {
    let dir = folder("sql-real-transactions", &[]);
    let all = in_threads(8, 1..160, |number| {
        let (text, tasks) = program(number);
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
    let db = sql.memory([sql"create table t (n int) strict", sql"insert into t values (0)"])?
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
