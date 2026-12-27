//! Random programs in which many tasks change a few rows, and some of them fail or are stopped. The
//! transactions note what they did, and doing the same one after the other has to give the same.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use crate::common::Random;

/// Which database a program is for.
// SQLite and the servers have tests of their own.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum For {
    Sqlite,
    Postgres,
    Mysql,
}

/// What is not the same for all databases.
struct Words {
    /// What comes after the columns of a table.
    strict: &'static str,
    /// The last steps. The trigger makes one query do as much as a transaction.
    steps: &'static str,
    /// All rows in one text.
    items: &'static str,
    /// Gives how many rows it changed.
    set: &'static str,
    add: &'static str,
    /// Something that the program cannot read.
    no_number: &'static str,
    look: &'static str,
}

const SQLITE: Words = Words {
    strict: " strict",
    steps: r#"
        sql"create trigger one after insert on single for each row begin
                update state set n = n + 1;
                insert into items values (new.id, new.value)
                    on conflict do update set value = excluded.value;
                insert into log select n, new.who, ' w' || new.id || '=' || new.value from state;
            end","#,
    items: "(select coalesce(group_concat(id || '=' || value, ','), '') from (select * from items order by id))",
    set: SET,
    add: ADD,
    no_number: "insert into items values (99, 1) returning 'text'",
    look: "select (select n from state) || ' ' || ${items()}",
};

const POSTGRES: Words = Words {
    strict: "",
    steps: r#"
        sql"create function one() returns trigger language plpgsql as $$ begin
                update state set n = n + 1;
                insert into items values (new.id, new.value)
                    on conflict (id) do update set value = excluded.value;
                insert into log select n, new.who, ' w' || new.id || '=' || new.value from state;
                return null;
            end $$",
        sql"create trigger one after insert on single for each row execute function one()","#,
    items: "(select coalesce(string_agg(id || '=' || value, ',' order by id), '') from items)",
    ..SQLITE
};

const MYSQL: Words = Words {
    strict: "",
    steps: r#"
        sql"create trigger one after insert on single for each row begin
                update state set n = n + 1;
                insert into items values (new.id, new.value)
                    on duplicate key update value = new.value;
                insert into log select n, new.who, concat(' w', new.id, '=', new.value) from state;
            end","#,
    items: "(select coalesce(group_concat(concat(id, '=', value) order by id), '') from items)",
    set: r#"
    let count = change.run(sql"update items set value = ${value} where id = ${id}")?
    if count == 0 { change.run(sql"insert into items values (${id}, ${value})")? }"#,
    add: r#"
    change.run(sql"update items set value = value + ${more} where id = ${id}")?
    let new: List<Int> = change.all(sql"select value from items where id = ${id}")?"#,
    no_number: "select 'text'",
    look: "select concat((select n from state), ' ', ${items()})",
};

const SET: &str = r#"
    change.run(sql"insert into items values (${id}, ${value}) on conflict (id) do update set value = excluded.value")?"#;
const ADD: &str = r#"
    let new: List<Int> = change.all(sql"update items set value = value + ${more} where id = ${id} returning value")?"#;

/// What all random programs start with. `state` counts the transactions, so each one has a
/// number, and `log` has what they saw and did. Mostly, a transaction gets its number first, and all
/// others have to wait. If it only does so at the end, they all go on at once.
const START: &str = r#"import std/sql

fn tables() -> List<Sql> {
    return [
        sql"create table state (n int not null){strict}",
        sql"insert into state values (0)",
        sql"create table items (id int primary key, value int not null check (value >= 0)){strict}",
        sql"create table log (n int primary key, who int not null, text text not null){strict}",
        sql"create table single (who int, id int, value int){strict}",{steps}
    ]
}

fn items() -> Sql {
    return sql"{all items}"
}

fn begin(db: sql.Database) -> Result<sql.Transaction, sql.Error> {
    let change = db.begin()?
    if !{late} { change.run(sql"update state set n = n + 1")? }
    return Ok(change)
}

fn end(change: take sql.Transaction, who: Int, text: String) -> Result<Int, sql.Error> {
    if {late} { change.run(sql"update state set n = n + 1")? }
    note(change, who, text)?
    return change.commit()
}

fn note(change: sql.Transaction, who: Int, text: String) -> Result<Int, sql.Error> {
    return change.run(sql"insert into log select n, ${who}, ${text} from state")
}

// This is undone soon, and never seen.
fn note_for_nothing(change: sql.Transaction, who: Int, text: String) -> Result<Int, sql.Error> {
    return change.run(sql"insert into log select n + 1000, ${who}, ${text} from state")
}

fn get(change: sql.Transaction, id: Int) -> Result<String, sql.Error> {
    let found: Option<Int> = change.first(sql"select value from items where id = ${id}")?
    return Ok(match found { Some(value) => " r${id}=${value}", None => " r${id}=-" })
}

fn see(change: sql.Transaction) -> Result<String, sql.Error> {
    let found: Option<String> = change.first(sql"select ${items()}")?
    return Ok(match found { Some(items) => " s${items}", None => "?" })
}

fn set(change: sql.Transaction, id: Int, value: Int) -> Result<String, sql.Error> {{set}
    return Ok(" w${id}=${value}")
}

fn add(change: sql.Transaction, id: Int, more: Int) -> Result<String, sql.Error> {{add}
    if new.len() == 0 { return Ok(" a${id}=${more}:-") }
    return Ok(" a${id}=${more}:${new[0]}")
}

fn remove(change: sql.Transaction, id: Int) -> Result<String, sql.Error> {
    let count = change.run(sql"delete from items where id = ${id}")?
    return Ok(" d${id}=${count}")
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
    let wrong: Result<Option<Int>, sql.Error> = change.first(unseen(sql"{no_number}"))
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
        let _ = look(db, "seen")
        sleep(Duration.milliseconds(pause))
    }
}

fn look(db: sql.Database, what: String) -> Bool {
    let all: Result<Option<String>, sql.Error> = db.first(sql"{look}")
    match all {
        Ok(all) => match all { Some(all) => print("${what} ${all}"), None => assert(false) }
        Err(error) => {
            print("cannot look: ${error}")
            return false
        }
    }
    return true
}

struct Entry: sql.Row { n: Int, who: Int, text: String }

fn show_log(db: sql.Database) -> Bool {
    let all: Result<List<Entry>, sql.Error> = db.all(sql"select * from log order by n")
    match all {
        Ok(all) => { for entry in all { print("log ${entry.n} ${entry.who}${entry.text}") } }
        Err(error) => {
            print("cannot look: ${error}")
            return false
        }
    }
    return true
}

// Only with `--faults`, this needs more than one try.
fn finish(db: sql.Database) {
    for _ in 0..20 { if show_log(db) { break } }
    for _ in 0..20 { if look(db, "end") { break } }
}
"#;

impl Words {
    fn start(&self, is_late: bool) -> String {
        START
            .replace("{strict}", self.strict)
            .replace("{steps}", self.steps)
            .replace("{all items}", self.items)
            .replace("{set}", self.set)
            .replace("{add}", self.add)
            .replace("{no_number}", self.no_number)
            .replace("{look}", self.look)
            .replace("{late}", &is_late.to_string())
    }
}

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
            "    note_for_nothing(change, {who}, text)?\n    if text != \"\" || who() == 1 {{ return Err(sql.Error.Failed(\"no\")) }}\n"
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
fn single(random: &mut Random, who: usize, is_for: For) -> String {
    let (key, value) = (random.below(KEYS), random.below(110) as i64 - 10);
    let query = format!("insert into single values ({who}, {key}, {value})");
    let body = match random.below(3) {
        kind if kind == 0 || is_for == For::Mysql => {
            format!("    return db.run(sql\"{query}\")\n")
        }
        1 => format!(
            "    let all: List<Int> = db.all(sql\"{query} returning who\")?\n    return Ok(all.len())\n"
        ),
        // It does not stay, as the program cannot read the row.
        _ => format!(
            "    let first: Option<Bool> = db.first(unseen(sql\"{query} returning 'text'\"))?\n    return Ok(-1)\n"
        ),
    };
    format!("fn work{who}(db: sql.Database) -> Result<Int, sql.Error> {{\n{body}}}\n")
}

pub fn program(seed: u64, is_for: For) -> (String, usize) {
    let random = &mut Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let tasks = 2 + random.below(10);
    let words = match is_for {
        For::Sqlite => SQLITE,
        For::Postgres => POSTGRES,
        For::Mysql => MYSQL,
    };
    // SQLite never lets two change something at the same time.
    let is_late = is_for != For::Sqlite && random.below(2) == 0;
    let mut text = words.start(is_late)
        + "\nfn who() -> Int { return 1 }\nfn unseen(query: take Sql) -> Sql { return query }\n\n";
    let mut calls = String::new();
    for who in 0..tasks {
        text += &match random.below(4) {
            0 => single(random, who, is_for),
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
    // For these, it does not matter what the URL is.
    let url = match is_for {
        For::Sqlite => "",
        For::Postgres => "postgres://shop:secret@db.example.com/shop",
        For::Mysql => "mysql://shop:secret@db.example.com/shop",
    };
    let on_server = format!(
        "let first = sql.connect(\"{url}\", tables())?\n    \
         let second = sql.connect(\"{url}\", tables())?"
    );
    let open = match random.below(3) {
        _ if is_for != For::Sqlite => &*on_server,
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

/// The same program for runs with `--faults`: at the end, it waits until everything has arrived.
pub fn patient(program: &str) -> String {
    let end = "    finish(first)\n";
    assert_eq!(program.matches(end).count(), 1);
    program.replace(end, &format!("    sleep(Duration.minutes(1))\n{end}"))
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
pub struct Seen {
    pub committed: usize,
    pub failed: usize,
    pub stopped: usize,
    /// Stopped, but only after the commit.
    pub stopped_late: usize,
    pub too_long: usize,
    pub in_a_circle: usize,
    /// PostgreSQL says that they are not like one after the other.
    pub not_serial: usize,
    /// How often others saw a number that is neither the first nor the last one.
    pub between: usize,
    /// Those for which a fault was simulated: nothing has happened, or the program does not know it, and it was
    /// committed or not.
    pub not_done: usize,
    pub unknown_done: usize,
    pub unknown_undone: usize,
}

impl Seen {
    pub fn add(&mut self, more: Seen) {
        self.committed += more.committed;
        self.failed += more.failed;
        self.stopped += more.stopped;
        self.stopped_late += more.stopped_late;
        self.too_long += more.too_long;
        self.in_a_circle += more.in_a_circle;
        self.not_serial += more.not_serial;
        self.between += more.between;
        self.not_done += more.not_done;
        self.unknown_done += more.unknown_done;
        self.unknown_undone += more.unknown_undone;
    }
}

const NO_ANSWER: &str =
    "this has happened or not: the connection broke, which is a simulated fault";
const NOT_DONE: [&str; 2] = [
    "others were in the way: somebody else changes the same, which is a simulated fault",
    "this could not be sent: there is no connection, which is a simulated fault",
];
const IN_A_CIRCLE: &str =
    "others were in the way: transactions have waited for each other, so one of them had to end";

pub fn check(out: &str, tasks: usize, seen: &mut Seen) {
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
        known.insert(who);
        if why == NO_ANSWER {
            match committed.contains_key(who) {
                true => seen.unknown_done += 1,
                false => seen.unknown_undone += 1,
            }
            continue;
        }
        assert!(!committed.contains_key(who));
        if NOT_DONE.contains(&why) {
            seen.not_done += 1;
            continue;
        }
        let reasons = [
            "this is not allowed: CHECK constraint failed: value >= 0",
            "this is not allowed: new row for relation \"items\" violates check constraint \"items_value_check\"",
            "this is not allowed: Check constraint 'items_chk_1' is violated.",
            "expected a whole number, found a text",
            "expected a boolean, or 0 or 1, found a text",
            "expected a boolean, or 0 or 1, found another text",
            "expected a boolean, found a text",
            "no",
            "others were in the way: the database was busy with something else for 10 seconds",
            "others were in the way: something was locked for 10 seconds",
            IN_A_CIRCLE,
        ];
        let is_serial = why.starts_with("others were in the way: could not serialize access");
        assert!(reasons.contains(&why) || is_serial, "{why}");
        seen.failed += 1;
        seen.too_long += usize::from(why.ends_with("seconds"));
        seen.in_a_circle += usize::from(why == IN_A_CIRCLE);
        seen.not_serial += usize::from(is_serial);
    }
    for who in 0..tasks {
        let who = who.to_string();
        if !known.contains(&*who) {
            seen.stopped += 1;
            seen.stopped_late += usize::from(committed.contains_key(&*who));
        }
    }
}
