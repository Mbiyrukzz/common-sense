//! Runs programs that use a real server with PostgreSQL.
//!
//! `tests/postgres/run.sh` starts one, and says where it is. Without it, there is nothing to do here.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "common/certificates.rs"]
mod certificates;
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/queries.rs"]
mod queries;
#[allow(dead_code)]
#[path = "common/start.rs"]
mod start;

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use certificates::{Certificate, Contents, GOOD, SIGNS};
use common::Random;
use queries::{composed, escaped};

/// A server where the tests can do what they want.
struct Server {
    /// Its address, such as `127.0.0.1:5432`.
    at: String,
    /// The name and the password for it.
    who: String,
    /// A command that runs what it reads there, without any code of ours.
    psql: Vec<String>,
}

static SERVER: LazyLock<Option<Server>> = LazyLock::new(|| {
    let url = std::env::var("CNS_POSTGRES").ok()?;
    let psql = std::env::var("CNS_PSQL").expect("CNS_PSQL says how to start `psql`");
    let (who, at) = url
        .strip_prefix("postgres://")
        .and_then(|url| url.split_once('@'))
        .expect("CNS_POSTGRES is such as postgres://me:secret@127.0.0.1:5432");
    Some(Server {
        at: at.trim_end_matches('/').to_string(),
        who: who.to_string(),
        psql: psql.split_whitespace().map(str::to_string).collect(),
    })
});

fn server() -> Option<&'static Server> {
    if SERVER.is_none() {
        println!("there is no server with PostgreSQL; see tests/postgres/run.sh");
    }
    SERVER.as_ref()
}

impl Server {
    /// What `psql` says to this in a database.
    fn psql(&self, database: &str, text: &str) -> String {
        let mut command = Command::new(&self.psql[0]);
        command.args(&self.psql[1..]).args(["-d", database]);
        command.args(["-qAt", "-v", "ON_ERROR_STOP=1"]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut running = command.stderr(Stdio::piped()).spawn().unwrap();
        let mut input = running.stdin.take().unwrap();
        input.write_all(text.as_bytes()).unwrap();
        drop(input);
        let output = running.wait_with_output().unwrap();
        let (out, err) = (as_text(&output.stdout), as_text(&output.stderr));
        assert!(output.status.success(), "{text}: {err}");
        out.trim_end().to_string()
    }

    /// Makes a new database, which is there as long as what this gives.
    fn database(&'static self, name: &str) -> Database {
        // Another file of tests can run at the same time.
        let name = format!("{}_{name}", env!("CARGO_CRATE_NAME"));
        self.psql(
            "postgres",
            &format!("{};\ncreate database {name};", dropped(&name)),
        );
        Database { server: self, name }
    }
}

struct Database {
    server: &'static Server,
    name: String,
}

impl Drop for Database {
    fn drop(&mut self) {
        // After a failure, it can be of use.
        if !std::thread::panicking() {
            self.server.psql("postgres", &dropped(&self.name));
        }
    }
}

fn dropped(name: &str) -> String {
    format!("set client_min_messages = error;\ndrop database if exists {name} (force)")
}

impl Database {
    fn url(&self) -> String {
        self.url_at(&self.server.at)
    }

    /// The same, but by another way.
    fn url_at(&self, at: &str) -> String {
        format!("postgres://{}@{at}/{}", self.server.who, self.name)
    }

    fn psql(&self, text: &str) -> String {
        self.server.psql(&self.name, text)
    }
}

fn as_text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// What nearly all programs here need.
const COMMON: &str = r#"
import std/sql

fn url(name: String) -> String {
    return match Env.get(name) { Some(url) => url, None => "" }
}

fn kind(error: sql.Error) -> String {
    return match error {
        Exists(_) => "Exists"
        NotAllowed(_) => "NotAllowed"
        Again(_) => "Again"
        NotSent(_) => "NotSent"
        NoAnswer(_) => "NoAnswer"
        Failed(_) => "Failed"
    }
}

fn count(db: sql.Database, query: Sql) -> Int {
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
fn folder(name: &str, source: &str) -> PathBuf {
    let dir = start::place().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.cns"), format!("{COMMON}{source}")).unwrap();
    dir
}

fn command(dir: &std::path::Path, url: &str) -> Command {
    let mut command = start::cns(dir, &["run", "main.cns"]);
    command.env("DATABASE_URL", url).stdin(Stdio::null());
    command
}

/// Runs a program, and gives what it prints. It must not have anything to complain about.
fn run(dir: &std::path::Path, url: &str) -> String {
    printed(command(dir, url).output().unwrap())
}

fn printed(output: Output) -> String {
    let err = as_text(&output.stderr);
    let out = as_text(&output.stdout);
    assert_eq!((output.status.code(), err.as_str()), (Some(0), ""), "{out}");
    out
}

/// Does something for each number, a few at once.
fn in_parallel(count: usize, run: impl Fn(usize) + Sync) {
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

// Random programs.

#[derive(Clone, Copy, PartialEq)]
enum Type {
    Int,
    Float,
    Bool,
    Text,
    Date,
    Time,
    Decimal,
}

const TYPES: [Type; 7] = [
    Type::Int,
    Type::Float,
    Type::Bool,
    Type::Text,
    Type::Date,
    Type::Time,
    Type::Decimal,
];

impl Type {
    fn name(self) -> &'static str {
        match self {
            Type::Int => "Int",
            Type::Float => "Float",
            Type::Bool => "Bool",
            Type::Text => "String",
            Type::Date => "Date",
            Type::Time => "Time",
            Type::Decimal => "Decimal",
        }
    }

    /// In SQLite and in PostgreSQL.
    fn columns(self) -> [&'static str; 2] {
        match self {
            Type::Int => ["int", "bigint"],
            Type::Float => ["real", "float8"],
            Type::Bool => ["int", "boolean"],
            Type::Text => ["text", "text"],
            Type::Date => ["text", "date"],
            Type::Time => ["text", "timestamptz"],
            Type::Decimal => ["text", "numeric"],
        }
    }
}

/// A query, with values as they are in a program.
type Query = Vec<Part>;

#[derive(Clone)]
enum Part {
    Sql(String),
    Source(String),
}

/// `$` in `form` stands for the next one of these.
fn fill(form: &str, with: impl IntoIterator<Item = Query>) -> Query {
    let mut with = with.into_iter();
    let mut all = Query::new();
    for (i, part) in form.split('$').enumerate() {
        if i > 0 {
            all.extend(with.next().expect("one for each `$`"));
        }
        all.push(Part::Sql(part.to_string()));
    }
    all
}

fn joined(queries: Vec<Query>) -> Query {
    fill(&vec!["$"; queries.len()].join(", "), queries)
}

/// Makes queries that mean the same in SQLite and in PostgreSQL.
struct Program {
    random: Random,
    tables: Vec<Vec<Type>>,
    /// The columns in which no value can be twice.
    unique: Vec<Vec<bool>>,
    source: String,
    count: usize,
}

impl Program {
    fn value(&mut self, ty: Type) -> Query {
        match self.random.percent(10) {
            true => vec![Part::Source(format!("no_{}()", ty.name()))],
            false => self.some(ty),
        }
    }

    /// A value that is not null.
    fn some(&mut self, ty: Type) -> Query {
        let random = &mut self.random;
        let source = match ty {
            Type::Int if random.percent(80) => (random.below(12) as i64 - 2).to_string(),
            Type::Int => random.pick(&queries::INTS).to_string(),
            // PostgreSQL knows a -0.0.
            Type::Float => format!("{:?}", random.pick(&queries::FLOATS) + 0.0),
            Type::Bool => random.percent(50).to_string(),
            Type::Text => {
                // One has a character that PostgreSQL cannot keep.
                let text = random.pick(&queries::TEXTS).replace('\0', "\u{1}");
                format!("\"{}\"", escaped(&text))
            }
            Type::Date => format!("date({})", random.below(40) as i64 - 9),
            Type::Time => format!("time({})", random.below(40) as i64 * 123_456_789 - 999_999),
            Type::Decimal => {
                let (whole, digits) = (random.below(1_000), random.below(1_000));
                format!("decimal(\"{whole}.{digits:03}\")")
            }
        };
        vec![Part::Source(source)]
    }

    /// In `form`, `#` stands for a value that is not null. Without any, PostgreSQL would not know
    /// which type something has.
    fn expr(&mut self, ty: Type, table: usize, depth: usize) -> Query {
        let columns = self.tables[table].iter().enumerate();
        let mut columns: Vec<String> = columns
            .filter(|(_, column)| **column == ty)
            .map(|(i, _)| format!("c{i}"))
            .collect();
        if ty == Type::Int {
            columns.push("id".to_string());
        }
        if depth == 0 || self.random.percent(40) {
            if !columns.is_empty() && self.random.percent(65) {
                return vec![Part::Sql(self.random.pick(&columns))];
            }
            return self.value(ty);
        }
        let forms: &[(&str, &[Type])] = match ty {
            Type::Int => &[
                ("($ % 1000 + $ % 10)", &[Type::Int, Type::Int]),
                ("length($)", &[Type::Text]),
                ("($ / 2)", &[Type::Int]),
                ("coalesce($, #)", &[Type::Int]),
                ("nullif($, #)", &[Type::Int]),
            ],
            Type::Float => &[
                ("($ + 0.5)", &[Type::Float]),
                ("(0.5 * $ * $ + 0.0)", &[Type::Float, Type::Float]),
                ("coalesce($, #)", &[Type::Float]),
            ],
            Type::Bool => &[
                ("($ < $)", &[Type::Int, Type::Int]),
                ("($ = $)", &[Type::Text, Type::Text]),
                ("($ is null)", &[Type::Float]),
                ("(not $)", &[Type::Bool]),
            ],
            Type::Text => &[
                ("($ || $)", &[Type::Text, Type::Text]),
                ("upper($)", &[Type::Text]),
                ("substr($, 1, 3)", &[Type::Text]),
                ("replace($, 'a', $)", &[Type::Text, Type::Text]),
                ("coalesce($, 'it''s')", &[Type::Text]),
                (
                    "case when $ then $ else 'no' end",
                    &[Type::Bool, Type::Text],
                ),
            ],
            // Only what was stored can come back the same.
            Type::Date | Type::Time | Type::Decimal => &[("coalesce($, #)", &[Type::Int])],
        };
        let (form, types) = self.random.pick(forms);
        let is_plain = matches!(ty, Type::Date | Type::Time | Type::Decimal);
        let types = types.iter().map(|&inner| if is_plain { ty } else { inner });
        let inner: Vec<Query> = types.map(|ty| self.expr(ty, table, depth - 1)).collect();
        let some = self.some(ty);
        let inner = if form.contains('#') {
            [inner, vec![some]].concat()
        } else {
            inner
        };
        fill(&form.replace('#', "$"), inner)
    }

    fn condition(&mut self, table: usize, depth: usize) -> Query {
        // As a text, a Decimal has another order.
        let ty = self.random.pick(&TYPES[..6]);
        match self.random.below(if depth == 0 { 6 } else { 9 }) {
            0 | 1 => {
                let form = self.random.pick(&["$ = $", "$ < $", "$ >= $", "$ <> $"]);
                fill(form, [self.expr(ty, table, 1), self.expr(ty, table, 1)])
            }
            // Also finds `null`.
            2 => {
                let form = self.random.pick(&["($ is $)", "($ is not $)"]);
                // If both sides are values and one is `null`, PostgreSQL does not know their type.
                let form = match ty {
                    Type::Text => form.replacen('$', "($ || '')", 1),
                    _ => form.to_string(),
                };
                fill(&form, [self.expr(ty, table, 1), self.value(ty)])
            }
            3 => {
                let ty = if ty == Type::Text { Type::Int } else { ty };
                fill("$ is not null", [self.expr(ty, table, 1)])
            }
            4 | 5 => {
                let values: Vec<String> = (0..self.random.below(4))
                    .map(|_| self.value(ty))
                    .map(|value| match &value[..] {
                        [Part::Source(source)] if !source.starts_with("no_") => {
                            format!("Some({source})")
                        }
                        _ => format!("no_{}()", ty.name()),
                    })
                    .collect();
                let list = match values.is_empty() {
                    true => format!("empty_{}()", ty.name()),
                    false => format!("[{}]", values.join(", ")),
                };
                let form = self.random.pick(&["$ in $", "$ not in ($)"]);
                fill(form, [self.expr(ty, table, 1), vec![Part::Source(list)]])
            }
            6 => fill("not ($)", [self.condition(table, depth - 1)]),
            _ => {
                let form = self.random.pick(&["($ and $)", "($ or $)"]);
                let both = [
                    self.condition(table, depth - 1),
                    self.condition(table, depth - 1),
                ];
                fill(form, both)
            }
        }
    }

    fn select(&mut self) -> (Query, Vec<Type>) {
        let table = self.random.below(self.tables.len());
        let types: Vec<Type> = (0..2 + self.random.below(4))
            .map(|_| self.random.pick(&TYPES))
            .collect();
        let columns = types.iter().enumerate().map(|(i, &ty)| {
            let expr = self.expr(ty, table, 2);
            fill(&format!("$ as r{i}"), [expr])
        });
        let columns = joined(columns.collect());
        // In SQLite, a Decimal is a text, and has another order.
        let order = types
            .iter()
            .zip(1..)
            .filter(|(ty, _)| **ty != Type::Decimal);
        let order: String = order.map(|(_, i)| format!("{i} nulls first, ")).collect();
        let filter = self.condition(table, 2);
        let limit = match self.random.percent(30) {
            true => vec![Part::Source(self.random.below(5).to_string())],
            false => vec![Part::Source("1000".to_string())],
        };
        let form = format!("select $ from t{table} where $ order by {order}id limit $");
        (fill(&form, [columns, filter, limit]), types)
    }

    /// Something that changes a table, and the types of the rows that it gives, if any.
    fn change(&mut self) -> (Query, Option<Vec<Type>>) {
        let table = self.random.below(self.tables.len());
        let columns = self.tables[table].clone();
        let names: Vec<String> = (0..columns.len()).map(|i| format!("c{i}")).collect();
        match self.random.below(10) {
            0..=5 => {
                let mut rows = Vec::new();
                for _ in 0..1 + self.random.below(3) {
                    let id = Part::Source(self.random.below(40).to_string());
                    let mut row = vec![vec![id]];
                    row.extend(columns.iter().map(|&ty| self.value(ty)));
                    rows.push(fill("($)", [joined(row)]));
                }
                let end = self.random.pick(&["", "", " on conflict do nothing"]);
                let gives = self.random.percent(25);
                let returning = names
                    .iter()
                    .zip(1..)
                    .map(|(name, i)| format!(", {name} as r{i}"));
                let returning = match gives {
                    true => format!(" returning id as r0{}", returning.collect::<String>()),
                    false => String::new(),
                };
                let form = format!(
                    "insert into t{table} (id, {}) values ${end}{returning}",
                    names.join(", ")
                );
                let types = [vec![Type::Int], columns].concat();
                (fill(&form, [joined(rows)]), gives.then_some(types))
            }
            6 | 7 => {
                let column = self.random.below(columns.len());
                let value = self.expr(columns[column], table, 2);
                // The rows have no order. With several, it could matter which one is first.
                let filter = match self.unique[table][column] {
                    true => fill("id = $", [self.some(Type::Int)]),
                    false => self.condition(table, 1),
                };
                let form = format!("update t{table} set c{column} = $ where $");
                (fill(&form, [value, filter]), None)
            }
            8 => {
                let filter = self.condition(table, 2);
                let form = format!("delete from t{table} where $ and id % 3 = 1");
                (fill(&form, [filter]), None)
            }
            _ => {
                let form = format!(
                    "insert into t{table} (id, {names}) select id + 50, {names} from t{table} \
                     where id < 9 order by id",
                    names = names.join(", ")
                );
                (fill(&form, []), None)
            }
        }
    }

    /// Adds a function that asks `db` this, which can be a transaction as well.
    fn add(&mut self, query: &Query, rows: Option<&[Type]>, of: &str) -> usize {
        let n = self.count;
        self.count += 1;
        let query = composed(&mut self.random, query, &|_, piece| match piece {
            Part::Sql(sql) => sql.clone(),
            Part::Source(source) => format!("${{{source}}}"),
        });
        let (gives, call) = match rows {
            None => ("Int".to_string(), "run"),
            Some(types) => {
                let fields = types.iter().enumerate();
                let fields = fields.map(|(i, ty)| format!("r{i}: Option<{}>", ty.name()));
                let fields = fields.collect::<Vec<_>>().join(", ");
                writeln!(self.source, "struct R{n}: sql.Row + ToJson {{ {fields} }}").unwrap();
                match self.random.percent(25) {
                    true => (format!("Option<R{n}>"), "first"),
                    false => (format!("List<R{n}>"), "all"),
                }
            }
        };
        writeln!(
            self.source,
            "fn q{n}(db: sql.{of}) -> Bool {{\n    \
                 let result: Result<{gives}, sql.Error> = db.{call}({query})\n    \
                 return match result {{\n        \
                     Ok(found) => {{\n            print(to_json(found))\n            return true\n        }}\n        \
                     Err(error) => {{\n            print(kind(error))\n            return false\n        }}\n    }}\n}}"
        )
        .unwrap();
        n
    }

    fn any(&mut self, of: &str) -> usize {
        let (query, rows) = match self.random.percent(55) {
            true => self.change(),
            false => {
                let (query, types) = self.select();
                (query, Some(types))
            }
        };
        self.add(&query, rows.as_deref(), of)
    }

    fn random(seed: u64) -> String {
        let mut program = Program {
            random: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            tables: Vec::new(),
            unique: Vec::new(),
            source: String::new(),
            count: 0,
        };
        program.source += "fn stops() -> Bool { return true }\n\
            fn date(n: Int) -> Date { return Time.from_unix(0).date().add_days(n * 400) }\n\
            fn time(n: Int) -> Time { return Time.from_unix(0) + Duration.milliseconds(n) }\n\
            fn decimal(text: String) -> Decimal { return match text.parse_decimal() { Some(n) => n, None => to_decimal(0) } }\n";
        for ty in TYPES {
            let name = ty.name();
            writeln!(
                program.source,
                "fn no_{name}() -> Option<{name}> {{ return None }}\n\
                 fn empty_{name}() -> List<{name}> {{ return [] }}"
            )
            .unwrap();
        }
        let mut steps = [Vec::new(), Vec::new()];
        for table in 0..1 + program.random.below(3) {
            let count = 1 + program.random.below(5);
            let columns: Vec<Type> = (0..count).map(|_| program.random.pick(&TYPES)).collect();
            let rules: Vec<&str> = columns
                .iter()
                .map(|ty| match program.random.below(10) {
                    0 | 1 if *ty != Type::Decimal => " unique",
                    2 => " not null",
                    3 if *ty == Type::Int => " check (id < 30)",
                    4 | 5 if *ty == Type::Int && table > 0 => " references t0 (id)",
                    _ => "",
                })
                .collect();
            for (which, steps) in steps.iter_mut().enumerate() {
                let columns = columns.iter().zip(&rules).enumerate();
                let columns =
                    columns.map(|(i, (ty, rule))| format!(", c{i} {}{rule}", ty.columns()[which]));
                let key = Type::Int.columns()[which];
                let columns: String = columns.collect();
                let end = ["strict", ""][which];
                steps.push(format!(
                    "sql\"create table t{table} (id {key} primary key{columns}) {end}\""
                ));
            }
            program
                .unique
                .push(rules.iter().map(|rule| *rule == " unique").collect());
            program.tables.push(columns);
        }
        let mut main = String::new();
        for i in 0..40 {
            if program.random.percent(75) {
                let n = program.any("Database");
                writeln!(main, "    let _ = q{n}(db)").unwrap();
                continue;
            }
            // Several in a transaction. Some of these never end it, and so nothing has happened.
            let count = 1 + program.random.below(4);
            let all: Vec<usize> = (0..count).map(|_| program.any("Transaction")).collect();
            let all = all.iter().map(|n| format!("    let _ = q{n}(change)\n"));
            let all: String = all.collect();
            let end = match program.random.percent(75) {
                true => "print(change.commit()?)",
                false => "if stops() { return Ok(0) }\n    print(change.commit()?)",
            };
            writeln!(
                program.source,
                "fn b{i}(db: sql.Database) -> Result<Int, sql.Error> {{\n    \
                 let change = db.begin()?\n{all}    {end}\n    return Ok(0)\n}}"
            )
            .unwrap();
            writeln!(
                main,
                "    match b{i}(db) {{ Ok(_) => {{}}, Err(error) => print(kind(error)) }}"
            )
            .unwrap();
        }
        let [sqlite, postgres] = steps.map(|steps| steps.join(", "));
        format!(
            "{}fn work(db: sql.Database) {{\n{main}}}\n\
             fn open(url: String) -> Result<sql.Database, sql.Error> {{\n    \
             if url == \"\" {{ return sql.memory([{sqlite}]) }}\n    \
             return sql.connect(url, [{postgres}])\n}}\n\
             fn main() {{\n    match open(url(\"DATABASE_URL\")) {{\n        \
             Ok(db) => work(db)\n        \
             Err(error) => print(\"cannot open: ${{error}}\")\n    }}\n}}\n",
            program.source
        )
    }
}

#[test]
fn random_programs_do_the_same_with_sqlite() {
    let Some(server) = server() else { return };
    let number = |name| std::env::var(name).ok().map(|n| n.parse().unwrap());
    // It takes long to make native programs of these.
    let usual = match env!("CARGO_CRATE_NAME").starts_with("native_") {
        true => 6,
        false => 24,
    };
    let count = number("CNS_PROGRAMS").unwrap_or(usual);
    let first = number("CNS_FIRST").unwrap_or(1);
    let kinds: Vec<AtomicUsize> = (0..5).map(|_| AtomicUsize::new(0)).collect();
    in_parallel(count, |i| {
        let seed = first + i;
        let dir = folder(&format!("random_{seed}"), &Program::random(seed as u64));
        let database = server.database(&format!("random_{seed}"));
        let [with_sqlite, with_postgres] = ["", &database.url()].map(|url| run(&dir, url));
        for (count, kind) in kinds
            .iter()
            .zip(["{", "Exists", "NotAllowed", "Failed", "[]"])
        {
            count.fetch_add(with_sqlite.matches(kind).count(), Ordering::Relaxed);
        }
        let lines = with_sqlite.lines().zip(with_postgres.lines());
        for (i, (sqlite, postgres)) in lines.enumerate() {
            assert_eq!(sqlite, postgres, "line {} of {}", i + 1, dir.display());
        }
        assert_eq!(with_sqlite, with_postgres, "{}", dir.display());
    });
    let [rows, exists, not_allowed, failed, _] = &kinds[..] else {
        unreachable!()
    };
    println!(
        "{count} programs do the same, with {rows:?} rows, {exists:?} times `Exists`, {not_allowed:?} times `NotAllowed` and {failed:?} times `Failed`"
    );
    for (kind, least) in [(rows, 20), (exists, 3), (not_allowed, 0)] {
        assert!(kind.load(Ordering::Relaxed) > least * count);
    }
}

// Values and errors.

const TYPES_PROGRAM: &str = r#"
struct Row: sql.Row {
    int: Int, small: Int, float: Float, real: Float, yes: Bool, text: String, short: String,
    number: Decimal, day: Date, at: Time, json: Json, id: String, mood: Mood
}
enum Mood: sql.Row { Fine, Bad as "very bad" }

fn show<T: ToJson>(what: String, found: Result<Option<T>, sql.Error>) {
    match found {
        Ok(found) => print("${what}: ${to_json(found)}")
        Err(error) => print("${what}: ${kind(error)} ${error}")
    }
}

fn number(text: String) -> Decimal { return match text.parse_decimal() { Some(n) => n, None => to_decimal(-1) } }
fn time(text: String) -> Time { return match text.parse_time() { Some(time) => time, None => Time.from_unix(0) } }

fn work(db: sql.Database) -> Result<Int, sql.Error> {
    let small = [-9223372036854775807 - 1, -32768]
    let large = [9223372036854775807, 32767]
    let json: List<Json> = [to_json(["a\"b", "\\", "ü😀"]), Json.Null]
    let _ = db.run(sql"insert into every values (${small[0]}, ${small[1]}, ${-1.7976931348623157e308}, ${0.5}, ${false},
        ${""}, ${"abc"}, ${number("-0.000000000000000000000001")}, ${Date.new(1, 1, 1)}, ${time("0001-01-01T00:00:00Z")}, ${json[0]},
        ${"a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"}, ${Mood.Fine})")?
    let _ = db.run(sql"insert into every values (${large[0]}, ${large[1]}, ${5e-324}, ${-0.25}, ${true},
        ${"'; drop table every; --\\ \$1 ü😀\n"}, ${"é"}, ${number("12345678901234567890.12345")}, ${Date.new(9999, 12, 31)},
        ${time("9999-12-31T23:59:59.999999Z")}, ${json[1]}, ${"A0EEBC999C0B4EF8BB6D6BB9BD380A12"}, ${Mood.Bad})")?
    let rows: List<Row> = db.all(sql"select * from every order by int")?
    for row in rows {
        print("${row.int} ${row.small} ${row.float} ${row.real} ${row.yes} ${to_json(row.text)} ${row.short}")
        print("${row.number} ${row.day} ${row.at} ${row.json} ${row.id}")
    }
    print(rows[0].int == small[0] && rows[1].int == large[0])
    print(rows[0].at == time("0001-01-01T00:00:00Z") && rows[1].at == time("9999-12-31T23:59:59.999999Z"))
    // Each of them finds its row as well, and a List of them.
    for row in rows {
        print(count(db, sql"select count(*) from every where int = ${row.int} and small = ${row.small} and float = ${row.float}
            and yes = ${row.yes} and text = ${row.text} and short = ${row.short} and number = ${row.number} and day = ${row.day}
            and at = ${row.at} and json = ${row.json} and id = ${row.id} and mood = ${row.mood}"))
        print(count(db, sql"select count(*) from every where int in ${[row.int]} and float in ${[row.float, 1.0]}
            and yes in (${[row.yes]}) and text in ${[row.text, "a"]} and number in ${[row.number]} and day in ${[row.day]}
            and at in ${[row.at]} and id in ${[row.id]} and mood in ${[row.mood]}"))
    }
    let texts: List<String> = db.all(sql"select '1 day 2 hours'::interval::text union all select '{1,2}'::int[]::text")?
    for text in texts { print(text) }
    return Ok(0)
}

fn day(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Date>, sql.Error> = db.first(query)
    show(what, found)
}
fn time_of(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Time>, sql.Error> = db.first(query)
    show(what, found)
}
fn decimal(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Decimal>, sql.Error> = db.first(query)
    show(what, found)
}
fn int(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Int>, sql.Error> = db.first(query)
    show(what, found)
}
fn float(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Float>, sql.Error> = db.first(query)
    match found {
        Ok(found) => match found { Some(n) => print("${what}: ${n}"), None => print("${what}: nothing") }
        Err(error) => print("${what}: ${kind(error)} ${error}")
    }
}
fn text(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<String>, sql.Error> = db.first(query)
    show(what, found)
}

fn main() {
    let db = sql.connect(url("DATABASE_URL"), [
        sql"create type mood as enum ('Fine', 'very bad')",
        sql"create table every (int bigint, small smallint, float float8, real real, yes boolean, text text, short varchar(3), number numeric,
            day date, at timestamptz, json jsonb, id uuid, mood mood)",
    ])
    match db {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            match work(db) { Ok(_) => {}, Err(error) => print("${kind(error)} ${error}") }
            day(db, "endless day", sql"select 'infinity'::date")
            day(db, "late day", sql"select '12026-01-01'::date")
            day(db, "early day", sql"select '0044-03-15 BC'::date")
            time_of(db, "endless time", sql"select '-infinity'::timestamptz")
            time_of(db, "late time", sql"select '12026-01-01T00:00Z'::timestamptz")
            time_of(db, "time without a zone", sql"select '2026-12-24 09:30'::timestamp")
            decimal(db, "no number", sql"select 'NaN'::numeric")
            decimal(db, "whole number", sql"select 7::bigint")
            int(db, "sum", sql"select 7::numeric")
            int(db, "not whole", sql"select 7.5")
            int(db, "too large", sql"select 9223372036854775808")
            float(db, "no float", sql"select 'NaN'::float8")
            float(db, "float", sql"select 1.5")
            text(db, "zero", sql"select ${"a\0b"}::text")
            text(db, "nothing", sql"select null")
            text(db, "bytes", sql"select '\\x00ff'::bytea")
        }
    }
}
"#;

#[test]
fn every_type_comes_back_as_it_was() {
    let Some(server) = server() else { return };
    let database = server.database("types");
    let printed = run(&folder("types", TYPES_PROGRAM), &database.url());
    let expected = r#"
-9223372036854775808 -32768 -1.7976931348623157e308 0.5 false "" abc
-0.000000000000000000000001 0001-01-01 0001-01-01T00:00:00Z ["a\"b","\\","ü😀"] a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11
9223372036854775807 32767 5e-324 -0.25 true "'; drop table every; --\\ $1 ü😀\n" é
12345678901234567890.12345 9999-12-31 9999-12-31T23:59:59.999999Z null a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a12
true
true
1
1
1
1
1 day 02:00:00
{1,2}
endless day: Failed expected a date such as 2026-12-24, found another text
late day: Failed expected a date such as 2026-12-24, found another text
early day: Failed expected a date such as 2026-12-24, found another text
endless time: Failed expected a time such as 2026-12-24T09:30:00Z, found another text
late time: Failed expected a time such as 2026-12-24T09:30:00Z, found another text
time without a zone: Failed expected a time such as 2026-12-24T09:30:00Z, found another text
no number: Failed expected an exact number, found a text
whole number: 7
sum: 7
not whole: Failed expected a whole number, found another exact number
too large: Failed expected a whole number, found another exact number
no float: NaN
float: 1.5
zero: Failed PostgreSQL cannot keep a text with a NUL character
nothing: Failed expected a text, found null
bytes: Failed bytea: bytes cannot be read yet
"#;
    assert_eq!(printed.trim(), expected.trim());
    // What is really there, in the words of the server.
    let stored = database.psql(
        "set timezone = 'UTC';
         select small, float, yes, text, number, day, at, json, mood from every order by int",
    );
    let expected = r#"
-32768|-1.7976931348623157e+308|f||-0.000000000000000000000001|0001-01-01|0001-01-01 00:00:00+00|["a\"b", "\\", "ü😀"]|Fine
32767|5e-324|t|'; drop table every; --\ $1 ü😀
|12345678901234567890.12345|9999-12-31|9999-12-31 23:59:59.999999+00|null|very bad
"#;
    assert_eq!(stored.trim(), expected.trim());
}

const ERRORS: &str = r#"
fn show(what: String, result: Result<Int, sql.Error>) {
    match result { Ok(n) => print("${what}: ${n}"), Err(error) => print("${what}: ${kind(error)}: ${error}") }
}

fn rows(db: sql.Database, query: Sql) -> Result<Int, sql.Error> {
    let all: List<String> = db.all(query)?
    return Ok(all.len())
}

fn main() {
    let steps = [
        sql"create table users (id bigint primary key, name text not null unique, age smallint check (age > 0), team text, place int, unique (team, place))",
        sql"create table notes (writer bigint not null references users (id), text varchar(5))",
        sql"create function refuse() returns trigger language plpgsql as 'begin raise exception ''no notes on Sundays''; end'",
        sql"create trigger refuses before delete on notes for each row execute function refuse()",
    ]
    match sql.connect(url("DATABASE_URL"), steps) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            let secret = "hunter2"
            show("user", db.run(sql"insert into users values (1, ${secret}, 30, ${secret}, 1)"))
            show("same key", db.run(sql"insert into users values (1, 'b')"))
            show("same name", db.run(sql"insert into users values (2, ${secret})"))
            show("same place", db.run(sql"insert into users values (2, 'b', 3, ${secret}, 1)"))
            show("check", db.run(sql"insert into users values (3, ${secret}, -5)"))
            show("not null", db.run(sql"insert into users (id) values (${4})"))
            show("nobody", db.run(sql"insert into notes values (${5}, ${"hunt2"})"))
            show("too long", db.run(sql"insert into notes values (1, ${secret})"))
            show("note", db.run(sql"insert into notes values (1, 'a')"))
            show("refused", db.run(sql"delete from notes"))
            show("used", db.run(sql"delete from users"))
            show("not a number", db.run(sql"update users set id = ${secret}"))
            show("in the text", db.run(sql"update users set id = 'hunter2'"))
            show("too large", db.run(sql"update users set age = ${100000}"))
            show("not a day", rows(db, sql"select ${secret}::date::text"))
            show("not a time", rows(db, sql"select ${secret}::timestamptz::text"))
            show("not JSON", rows(db, sql"select ${secret}::jsonb::text"))
            show("not an id", rows(db, sql"select ${secret}::uuid::text"))
            show("by zero", rows(db, sql"select (${1} / ${0})::text"))
            show("a pattern", rows(db, sql"select 'a' where 'a' ~ ${"hunter2("}"))
            show("no type", rows(db, sql"select 'a' where ${secret} is null"))
            show("syntax", db.run(sql"selec ${secret}"))
            show("no table", db.run(sql"delete from missing"))
            show("no column", db.run(sql"update users set missing = 1"))
            show("two", db.run(sql"delete from notes; delete from users"))
            show("empty", db.run(sql" -- nothing"))
            show("begin", db.run(sql"begin"))
            show("setting", db.run(sql"set timezone = 'Africa/Nairobi'"))
            show("vacuum", db.run(sql"vacuum"))
            show("copy", db.run(sql"copy users to stdout"))
            show("rows for run", db.run(sql"insert into users values (9, 'i') returning id"))
            show("rows for run again", db.run(sql"insert into users values (9, 'i') returning id"))
            show("no rows", rows(db, sql"insert into users values (9, 'i')"))
            show("a locked row", rows(db, sql"select name from users where id = 1 for update"))
            show("an int", rows(db, sql"select id from users"))
            show("users", Ok(count(db, sql"select count(*) from users")))
        }
    }
}
"#;

#[test]
fn errors_say_what_is_wrong_but_no_values() {
    let Some(server) = server() else { return };
    let database = server.database("errors");
    let printed = run(&folder("errors", ERRORS), &database.url());
    assert!(!printed.contains("hunt"), "{printed}");
    let expected = r#"
user: 1
same key: Exists: there is already one with the same users.id
same name: Exists: there is already one with the same users.name
same place: Exists: there is already one with the same users.team, users.place
check: NotAllowed: this is not allowed: new row for relation "users" violates check constraint "users_age_check"
not null: NotAllowed: this is not allowed: null value in column "name" of relation "users" violates not-null constraint
nobody: NotAllowed: this is not allowed: insert or update on table "notes" violates foreign key constraint "notes_writer_fkey"
too long: Failed: a text is too long for its column
note: 1
refused: NotAllowed: this is not allowed: no notes on Sundays
used: NotAllowed: this is not allowed: update or delete on table "users" violates foreign key constraint "notes_writer_fkey" on table "notes"
not a number: Failed: a value does not fit for its type
in the text: Failed: a value does not fit for its type
too large: Failed: a number is out of range
not a day: Failed: a date or time is not valid
not a time: Failed: a date or time is not valid
not JSON: Failed: a value does not fit for its type
not an id: Failed: a value does not fit for its type
by zero: Failed: division by zero
a pattern: Failed: a value cannot be used like this (error 2201B of PostgreSQL)
no type: Failed: PostgreSQL cannot tell the type of value 1 in this query; for a String, write `${...}::text`
syntax: Failed: syntax error at or near "selec"
no table: Failed: relation "missing" does not exist
no column: Failed: column "missing" of relation "users" does not exist
two: Failed: this is more than one query
empty: Failed: there is no query in it
begin: Failed: `begin`, `commit` and the like cannot be used in a query; for a transaction, there is `db.begin()`
setting: Failed: `set` is for one connection, but the next query can have another one
vacuum: Failed: VACUUM cannot run inside a transaction block
copy: Failed: `copy` cannot be used here
rows for run: Failed: this query gives rows, so it needs `all` or `first`
rows for run again: Failed: this query gives rows, so it needs `all` or `first`
no rows: Failed: this query gives no rows, so it needs `run`
a locked row: 1
an int: Failed: expected a text, found a whole number
users: 1
"#;
    assert_eq!(printed.trim(), expected.trim());
}

// Steps.

const STEPS: &str = r#"
fn main() {
    let how = url("STEPS")
    var steps = [
        sql"create table t (n bigint)",
        sql"insert into t select 1 from pg_sleep(0.3)",
    ]
    if how == "older" { let _ = steps.pop() }
    if how == "changed" { steps[1] = sql"insert into t select 2" }
    if how == "newer" || how == "failing" { steps.push(sql"create table u (n bigint)") }
    if how == "failing" { steps.push(sql"insert into missing values (1)") }
    match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => print(count(db, sql"select count(*) from t"))
        Err(error) => print("${kind(error)}: ${error}")
    }
}
"#;

#[test]
fn only_one_program_at_a_time_carries_out_the_steps() {
    let Some(server) = server() else { return };
    let database = server.database("steps");
    let (dir, url) = (folder("steps", STEPS), database.url());
    let start = |how| {
        let mut command = command(&dir, &url);
        command.env("STEPS", how).stderr(Stdio::piped());
        command.stdout(Stdio::piped()).spawn().unwrap()
    };
    let run = |how| printed(start(how).wait_with_output().unwrap());
    // They all find an empty database.
    let all: Vec<_> = (0..8).map(|_| start("")).collect();
    for one in all {
        assert_eq!(printed(one.wait_with_output().unwrap()), "1\n");
    }
    let state = || {
        database.psql(
            "select (select count(*) from t), (select count(*) from cns_steps), to_regclass('u')",
        )
    };
    assert_eq!(state(), "1|2|");
    for (how, why) in [
        (
            "older",
            "this database has had 2 steps, but the program only knows 1, so the program is too \
             old for it",
        ),
        (
            "changed",
            "step 2 is not the one that this database has had; to change something, add a new \
             step at the end",
        ),
        ("failing", "step 4: relation \"missing\" does not exist"),
    ] {
        assert_eq!(run(how), format!("Failed: {why}\n"));
    }
    assert_eq!(state(), "1|2|");
    assert_eq!(run("newer"), "1\n");
    assert_eq!(state(), "1|3|u");
}

// Many tasks.

const TRANSFERS: &str = r#"
fn text(n: Option<Int>) -> Int { return match n { Some(n) => n, None => -1 } }

fn move(db: sql.Database, source: Int, target: Int, amount: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let left: Option<Int> = change.first(sql"select amount from accounts where id = ${source}")?
    let _ = change.run(sql"update accounts set amount = ${text(left) - amount} where id = ${source}")?
    let had: Option<Int> = change.first(sql"select amount from accounts where id = ${target}")?
    let _ = change.run(sql"update accounts set amount = ${text(had) + amount} where id = ${target}")?
    let _ = change.run(sql"insert into moves values (${source}, ${target}, ${amount})")?
    return change.commit()
}

// A single query never has to be repeated by the program.
fn adder(db: sql.Database, me: Int) {
    for i in 0..50 {
        match db.run(sql"update counts set n = n + 1 where id = ${(me + i) % 100}") {
            Ok(n) => assert(n == 1)
            Err(error) => print("add: ${kind(error)} ${error}")
        }
    }
}

fn mover(db: sql.Database, me: Int, done: Channel<Int>) {
    var again = 0
    for i in 0..5 {
        var is_done = false
        while !is_done {
            match move(db, (me * 7 + i) % 20, (me * 3 + i * 11 + 1) % 20, me + i) {
                Ok(_) => is_done = true
                Err(error) => {
                    if kind(error) != "Again" { print("move: ${kind(error)} ${error}") }
                    again += 1
                    sleep(Duration.milliseconds((me + again) % 7))
                }
            }
        }
    }
    done.send(again)
}

fn watcher(db: sql.Database) {
    for _ in 0..50 {
        let sum = count(db, sql"select sum(amount) from accounts")
        if sum != 20000 { print("the sum is ${sum}") }
        let connections = count(db, sql"select count(*) from pg_stat_activity where datname = current_database() and backend_type = 'client backend'")
        if connections > 10 { print("there are ${connections} connections") }
        sleep(Duration.milliseconds(2))
    }
}

fn main() {
    let steps = [
        sql"create table accounts (id bigint primary key, amount bigint not null)",
        sql"create table moves (source bigint, target bigint, amount bigint)",
        sql"insert into accounts select n, 1000 from generate_series(0, 19) n",
        sql"create table counts (id bigint primary key, n bigint not null)",
        sql"insert into counts select n, 0 from generate_series(0, 99) n",
    ]
    match sql.connect(url("DATABASE_URL"), steps) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            let done: Channel<Int> = Channel.new(100)
            scope {
                for me in 0..40 { spawn mover(db, me, done) }
                for _ in 0..3 { spawn watcher(db) }
                for me in 0..40 { spawn adder(db, me) }
            }
            done.close()
            var again = 0
            for n in done { again += n }
            print("again: ${again}")
        }
    }
}
"#;

#[test]
fn transfers_keep_the_sum() {
    let Some(server) = server() else { return };
    let database = server.database("transfers");
    let (dir, url) = (folder("transfers", TRANSFERS), database.url());
    let printed = run(&dir, &url);
    let again = printed.trim().strip_prefix("again: ").expect(&printed);
    println!("{again} transactions had to start again");
    assert_ne!(again, "0");
    let query = "select sum(amount), (select count(*) from moves), (select sum(n) from counts)
                 from accounts";
    assert_eq!(database.psql(query), "20000|200|2000");
}

const STOPPED: &str = r#"
fn sleeps(db: sql.Database) -> Int { return count(db, sql"select 1 from pg_sleep(60)") }

fn adds(db: sql.Database) -> Result<Int, sql.Error> { return db.run(sql"insert into t select 1 from pg_sleep(60)") }

fn changes(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (2)")?
    let _ = change.run(sql"insert into t select 3 from pg_sleep(60)")?
    return change.commit()
}

fn holds(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (4)")?
    sleep(Duration.minutes(1))
    return change.commit()
}

fn rows(db: sql.Database) -> Int { return count(db, sql"select count(*) from generate_series(1, 100000000000)") }

fn attempt(db: sql.Database, how: Int) {
    if how == 0 { let _ = sleeps(db) }
    if how == 1 { let _ = rows(db) }
    if how == 2 { let _ = adds(db) }
    if how == 3 { let _ = changes(db) }
    if how == 4 { let _ = holds(db) }
    print("${how} came to an end")
}

fn clients(db: sql.Database) -> Int {
    return count(db, sql"select count(*) from pg_stat_activity where datname = current_database() and backend_type = 'client backend'")
}

// How many queries still do something, except for the one that asks.
fn left(db: sql.Database) -> Int {
    return count(db, sql"select count(*) from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid()
        and state <> 'idle' and backend_type = 'client backend'")
}

fn main() {
    match sql.connect(url("DATABASE_URL"), [sql"create table t (n bigint)"]) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            for round in 0..3 {
                // More than there are connections, so some of them are still in line.
                scope {
                    for i in 0..15 { spawn attempt(db, (i + round) % 5) }
                    sleep(Duration.milliseconds(400))
                    continue
                }
            }
            // The server needs a moment until it notices that somebody is gone.
            let start = Time.now()
            while left(db) > 0 || clients(db) > 10 { sleep(Duration.milliseconds(10)) }
            print(Time.now() - start < Duration.seconds(20))
            print(count(db, sql"select count(*) from t"))
        }
    }
}
"#;

#[test]
fn a_stopped_task_stops_its_query() {
    let Some(server) = server() else { return };
    let database = server.database("stopped");
    let start = Instant::now();
    let printed = run(&folder("stopped", STOPPED), &database.url());
    assert_eq!(printed, "true\n0\n");
    assert!(start.elapsed() < Duration::from_secs(50));
}

const BUSY: &str = r#"
fn asks_outside(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (0)")?
    sleep(Duration.milliseconds(500))
    // Every connection has a transaction, so this waits for one of them to end.
    let _: Option<Int> = db.first(sql"select 1")?
    return change.commit()
}

fn holds(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"update u set n = n + 1")?
    sleep(Duration.seconds(12))
    return change.commit()
}

fn show(what: String, start: Time, result: Result<Int, sql.Error>) {
    let waited = (Time.now() - start).in_seconds()
    let is_right = waited >= 9 && waited <= 16
    match result {
        Ok(_) => print("${what}: ok ${is_right}")
        Err(error) => print("${what}: ${kind(error)} ${error} ${is_right}")
    }
}

fn outside(db: sql.Database) { show("outside", Time.now(), asks_outside(db)) }
fn hold(db: sql.Database) { show("holds", Time.now(), holds(db)) }
fn update(db: sql.Database) {
    sleep(Duration.milliseconds(500))
    show("update", Time.now(), db.run(sql"update u set n = n + 1"))
}

fn main() {
    let steps = [sql"create table t (n bigint)", sql"create table u (n bigint)", sql"insert into u values (0)"]
    match sql.connect(url("DATABASE_URL"), steps) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => match sql.connect("${url("DATABASE_URL")}?sslmode=prefer", steps) {
            Err(error) => print("cannot open: ${error}")
            Ok(other) => {
                scope {
                    for _ in 0..10 { spawn outside(db) }
                    spawn hold(other)
                    spawn update(other)
                }
            }
        }
    }
}
"#;

#[test]
fn nobody_waits_for_longer_than_ten_seconds() {
    let Some(server) = server() else { return };
    let database = server.database("busy");
    let printed = run(&folder("busy", BUSY), &database.url());
    let mut lines: Vec<&str> = printed.lines().collect();
    lines.sort();
    lines.dedup();
    let others = "others were in the way:";
    let busy = format!(
        "outside: Again {others} the database was busy with something else for 10 seconds true"
    );
    // As soon as one of them has given up, there is a connection for the others.
    assert_eq!(lines.len(), 4, "{printed}");
    assert_eq!(lines[0], "holds: ok true");
    assert_eq!(lines[1], busy);
    assert_eq!(lines[2], "outside: ok true");
    let locked = format!("update: Again {others} something was locked for 10 seconds true");
    assert_eq!(lines[3], locked);
}

// Connections that end.

const ENDED: &str = r#"
// Ends all other connections to this database.
fn end_others(db: sql.Database) {
    let ended: Result<List<Int>, sql.Error> = db.all(sql"select case when pg_terminate_backend(pid) then pid else 0 end from pg_stat_activity where datname = current_database()
        and backend_type = 'client backend' and pid <> pg_backend_pid()")
    match ended {
        Ok(ended) => {
            while count(db, sql"select count(*) from pg_stat_activity where pid in ${ended}") > 0 { sleep(Duration.milliseconds(1)) }
        }
        Err(error) => print("cannot end them: ${error}")
    }
}

fn asks(db: sql.Database) { let _ = count(db, sql"select 1 from pg_sleep(0.2)") }

fn add(db: sql.Database, n: Int) {
    match db.run(sql"insert into t values (${n})") { Ok(_) => {}, Err(error) => print("${n}: ${kind(error)} ${error}") }
}

fn change(db: sql.Database, all: sql.Database, before: Bool) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (100)")?
    if before { end_others(all) }
    let _ = change.run(sql"insert into t values (101)")?
    end_others(all)
    return change.commit()
}

fn show(result: Result<Int, sql.Error>) {
    match result { Ok(n) => print(n), Err(error) => print("${kind(error)}: ${error}") }
}

fn main() {
    // The URL is not the same, so neither are the connections.
    let steps = [sql"create table t (n bigint)"]
    match sql.connect(url("DATABASE_URL"), steps) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => match sql.connect("${url("DATABASE_URL")}?sslmode=prefer", steps) {
            Err(error) => print("cannot open: ${error}")
            Ok(other) => {
                for round in 0..5 {
                    // Now there are ten that have nothing to do.
                    scope { for _ in 0..10 { spawn asks(db) } }
                    end_others(other)
                    // Nobody notices that they are gone.
                    scope { for n in 0..10 { spawn add(db, round * 10 + n) } }
                }
                print(count(db, sql"select count(*) from t"))
                show(change(db, other, true))
                show(change(db, other, false))
                print(count(db, sql"select count(*) from t"))
            }
        }
    }
}
"#;

#[test]
fn a_connection_that_has_ended_is_replaced() {
    let Some(server) = server() else { return };
    let database = server.database("ended");
    let printed = run(&folder("ended", ENDED), &database.url());
    let why = "NotSent: this could not be sent: \
               terminating connection due to administrator command";
    assert_eq!(printed, format!("50\n{why}\n{why}\n50\n"));
}

/// What happens to the bytes of a connection.
#[derive(Clone, Copy)]
struct Fate {
    /// It breaks after this many to the server, or this many from there.
    breaks: [usize; 2],
    /// After how many from the server another one is changed, and how.
    changes: Option<(usize, u8)>,
}

/// Goes to a server, but what gets there and back depends on the number of the connection. Gives its
/// address, and how many there were.
fn proxy(to: &str, fate: impl Fn(usize) -> Fate + Send + 'static) -> (String, Arc<AtomicUsize>) {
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

const BROKEN: &str = r#"
fn change(db: sql.Database, id: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (${id}, 1)")?
    let _ = change.run(sql"insert into t values (${id}, 2)")?
    return change.commit()
}

fn add(db: sql.Database, id: Int) -> Result<Int, sql.Error> {
    let added: Option<Int> = db.first(sql"insert into t values (${id}, 1), (${id}, 2) returning id")?
    return Ok(match added { Some(id) => id, None => -1 })
}

fn work(db: sql.Database, me: Int) {
    for i in 0..COUNT {
        let id = me * 100000 + i
        var result: Result<Int, sql.Error> = Ok(0)
        if i % 3 == 0 { result = db.run(sql"insert into t values (${id}, 1), (${id}, 2)") }
        if i % 3 == 1 { result = add(db, id) }
        if i % 3 == 2 { result = change(db, id) }
        match result { Ok(_) => print("${id} Ok"), Err(error) => print("${id} ${kind(error)} ${error}") }
    }
}

fn main() {
    for _ in 0..1000 {
        match sql.connect(url("DATABASE_URL"), [sql"create table t (id bigint, part bigint, primary key (id, part))"]) {
            Err(error) => { if url("SHOW") != "" { print("open ${kind(error)} ${error}") } }
            Ok(db) => {
                scope { for me in 0..10 { spawn work(db, me) } }
                return
            }
        }
    }
    print("it never opens")
}
"#;

/// Waits until nobody else uses the database, so that everything that happens has happened.
fn wait_until_quiet(database: &Database) {
    let query = "select count(*) from pg_stat_activity where datname = current_database()
                 and backend_type = 'client backend' and pid <> pg_backend_pid()";
    let end = Instant::now() + Duration::from_secs(30);
    while database.psql(query) != "0" {
        assert!(Instant::now() < end, "somebody still uses it");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_program_knows_what_has_happened_when_a_connection_breaks() {
    /// More than what is needed to sign in and do a few things.
    const MOST: usize = 1_900;
    let Some(server) = server() else { return };
    let database = server.database("broken");
    // The steps are there already. Otherwise it would take long until one connection is enough.
    let steps = BROKEN.replace("COUNT", "0");
    assert_eq!(run(&folder("broken_steps", &steps), &database.url()), "");

    let (at, connections) = proxy(&server.at, |n| {
        let mut breaks = [usize::MAX; 2];
        // All of them, but not one after the other: some have to work early.
        breaks[n % 2] = 1 + n / 2 * 701 % MOST;
        Fate {
            breaks,
            changes: None,
        }
    });
    let dir = folder("broken", &BROKEN.replace("COUNT", "1100"));
    let printed = run(&dir, &database.url_at(&at));
    let connections = connections.load(Ordering::Relaxed);
    wait_until_quiet(&database);

    let there = database.psql("select id, count(*) from t group by id order by id");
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
    assert_eq!(seen.values().sum::<usize>(), 11_000);
    assert!(connections > 2 * MOST, "{connections}");
    for what in [
        ("Ok", "2"),
        ("NotSent", "0"),
        ("NoAnswer", "0"),
        ("NoAnswer", "2"),
    ] {
        assert!(seen.contains_key(&what), "{what:?}");
    }
}

#[test]
fn a_program_survives_whatever_a_server_says() {
    let Some(server) = server() else { return };
    let database = server.database("changed");
    let steps = BROKEN.replace("COUNT", "0");
    assert_eq!(run(&folder("changed_steps", &steps), &database.url()), "");

    let (at, connections) = proxy(&server.at, |n| {
        let mut random = Random((n as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let changes = Some((1 + random.below(3_000), 1 + random.below(255) as u8));
        Fate {
            breaks: [usize::MAX; 2],
            changes,
        }
    });
    let dir = folder("changed", &BROKEN.replace("COUNT", "400"));
    // It ends as always, with some result for each.
    let printed = run(&dir, &database.url_at(&at));
    assert_eq!(printed.lines().count(), 4_000, "{printed}");
    let connections = connections.load(Ordering::Relaxed);
    println!("{connections} connections with changed bytes");
    assert!(connections > 100);
}

// Who the server is, and who the program.

/// Says what comes of the attempt to connect.
const CONNECTS: &str = r#"
fn main() {
    let start = Time.now()
    match sql.connect(url("DATABASE_URL"), []) {
        Ok(db) => print(count(db, sql"select 6 * 7"))
        Err(error) => print("${kind(error)} ${error}")
    }
    if Time.now() - start > Duration.seconds(8) { print("it took long") }
}
"#;

/// What the program says after this name and password, database, place and settings.
fn connects(url: &str) -> String {
    static DIR: LazyLock<PathBuf> = LazyLock::new(|| folder("connects", CONNECTS));
    let said = run(&DIR, url).replace("this could not be sent: ", "");
    said.trim_end().to_string()
}

#[test]
fn wrong_names_are_errors() {
    let Some(server) = server() else { return };
    let (at, who) = (&server.at, &server.who);
    let port = at.rsplit_once(':').unwrap().1;
    let place = format!("cannot connect to the database at 127.0.0.1, port {port}: ");
    let at = format!("127.0.0.1:{port}");
    let connects = |url: String| {
        let said = connects(&url);
        assert!(!said.contains("hunter2"), "{said}");
        said.replace(&place, "")
    };
    assert_eq!(connects(format!("postgres://{who}@{at}/postgres")), "42");
    let user = who.split_once(':').unwrap().0;
    assert_eq!(
        connects(format!("postgres://{user}:hunter2@{at}/postgres")),
        format!("Failed password authentication failed for user \"{user}\"")
    );
    assert_eq!(
        connects(format!("postgres://{user}@{at}/postgres")),
        "Failed it wants a password"
    );
    assert_eq!(
        connects(format!("postgres://{who}@{at}/missing")),
        "Failed database \"missing\" does not exist"
    );
    assert_eq!(
        connects(format!("postgres://nobody:hunter2@{at}/postgres")),
        "Failed password authentication failed for user \"nobody\""
    );
    // Nobody listens there any more.
    let free = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let said = connects(format!("postgres://{who}@{free}/postgres"));
    assert!(
        said.starts_with("NotSent ") && said.contains("refused"),
        "{said}"
    );
}

/// Talks to one program. Gives everything that it has said.
fn false_server(talk: impl FnOnce(&mut TcpStream, &mut Vec<u8>) + Send) -> (String, Vec<u8>) {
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
        let said = connects(&format!("postgres://me:hunter2@{at}/shop"));
        let place = format!(
            "cannot connect to the database at 127.0.0.1, port {}: ",
            at.port()
        );
        (said.replace(&place, ""), heard.join().unwrap())
    })
}

/// Waits until something comes, and reads all of that. Nothing comes when the program is gone.
fn hear(stream: &mut TcpStream, heard: &mut Vec<u8>) {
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

fn message(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let inside = parts.concat();
    let size = (inside.len() as u32 + 4).to_be_bytes();
    [&[kind][..], &size, &inside].concat()
}

/// Asks for the password in the usual way, and gives what the program chose.
fn ask_for_password(stream: &mut TcpStream, heard: &mut Vec<u8>) -> String {
    hear(stream, heard);
    let ways = message(b'R', &[&10_u32.to_be_bytes(), b"SCRAM-SHA-256\0\0"]);
    stream.write_all(&ways).unwrap();
    hear(stream, heard);
    let text = String::from_utf8_lossy(heard);
    let (_, nonce) = text.rsplit_once("r=").unwrap();
    nonce.to_string()
}

#[test]
fn a_false_server_learns_nothing() {
    let Some(_) = server() else { return };
    const RIGHT: &[u8] = &[0; 4];
    const SALT: &str = "W22ZaJ0SNY7soEsUEjb6gQ==";
    let done = [message(b'R', &[RIGHT]), message(b'Z', &[b"I"])].concat();
    let unknown = "Failed it does not know the password, so it can be another server";
    let strange = "NotSent it does not speak the language of PostgreSQL";
    let first = |stream: &mut TcpStream, text: &str| {
        let answer = message(b'R', &[&11_u32.to_be_bytes(), text.as_bytes()]);
        stream.write_all(&answer).unwrap();
    };
    let mut all = Vec::new();

    // It says that the password was right, before and after it had to know it.
    all.push(false_server(|stream, heard| {
        ask_for_password(stream, heard);
        stream.write_all(&done).unwrap();
    }));
    assert_eq!(all.last().unwrap().0, strange);
    all.push(false_server(|stream, heard| {
        let nonce = ask_for_password(stream, heard);
        first(stream, &format!("r={nonce}more,s={SALT},i=4096"));
        hear(stream, heard);
        stream.write_all(&done).unwrap();
    }));
    assert_eq!(all.last().unwrap().0, strange);
    // It shows something wrong.
    for proof in [
        "v=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "v=",
        "e=no",
        "",
    ] {
        all.push(false_server(|stream, heard| {
            let nonce = ask_for_password(stream, heard);
            first(stream, &format!("r={nonce}more,s={SALT},i=4096"));
            hear(stream, heard);
            let last = message(b'R', &[&12_u32.to_be_bytes(), proof.as_bytes()]);
            stream.write_all(&[last, done.clone()].concat()).unwrap();
        }));
        assert_eq!(all.last().unwrap().0, unknown);
    }
    // Something that others have said before, or that would take forever.
    for text in [
        format!("r=abc,s={SALT},i=4096"),
        format!("r=NONCE,s={SALT},i=4096"),
        format!("r=NONCEmore,s={SALT},i=4294967295"),
        format!("r=NONCEmore,s={SALT},i=0"),
        "r=NONCEmore,s=?,i=4096".to_string(),
        "e=other-error".to_string(),
        String::new(),
    ] {
        all.push(false_server(|stream, heard| {
            let nonce = ask_for_password(stream, heard);
            first(stream, &text.replace("NONCE", &nonce));
        }));
        assert_eq!(all.last().unwrap().0, unknown, "{text}");
    }
    // Other ways to ask for it.
    let plain = message(b'R', &[&3_u32.to_be_bytes()]);
    let old = message(b'R', &[&5_u32.to_be_bytes(), b"salt"]);
    let other = message(b'R', &[&10_u32.to_be_bytes(), b"SCRAM-SHA-512\0\0"]);
    let newer = message(b'R', &[&99_u32.to_be_bytes()]);
    for (bytes, why) in [
        (plain, "Failed it wants the password itself"),
        (old, "Failed it wants the password in an old way (`md5`)"),
        (
            other,
            "Failed it wants to check the password in an unknown way",
        ),
        (
            newer,
            "Failed it wants to check who this is in an unknown way",
        ),
        // Not PostgreSQL at all, or not in the mood.
        (b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec(), strange),
        (b"E\x7f\xff\xff\xff".to_vec(), strange),
        (b"R\0\0\0\0".to_vec(), strange),
        (message(b'R', &[]), strange),
        (
            message(
                b'E',
                &[b"SFATAL\0VFATAL\0C53300\0Msorry, too many clients already\0\0"],
            ),
            "NotSent sorry, too many clients already",
        ),
        (Vec::new(), "NotSent the server has closed the connection"),
    ] {
        all.push(false_server(|stream, heard| {
            hear(stream, heard);
            stream.write_all(&bytes).unwrap();
            if bytes.is_empty() {
                stream.shutdown(Shutdown::Both).unwrap();
            }
        }));
        let said = &all.last().unwrap().0;
        assert!(said.starts_with(why), "{said}");
    }
    // It never says anything.
    all.push(false_server(|stream, heard| {
        hear(stream, heard);
    }));
    assert_eq!(
        all.last().unwrap().0,
        "NotSent it does not answer\nit took long"
    );
    for (_, heard) in all {
        let heard = String::from_utf8_lossy(&heard);
        assert!(heard.contains("user\0me\0database\0shop\0"), "{heard}");
        // Neither the password, nor what comes after it has worked.
        assert!(
            !heard.contains("hunter2") && !heard.contains("select"),
            "{heard}"
        );
    }
}

// Secure connections.

/// What somebody in front of the server does if a program wants a secure connection.
enum Secure {
    /// There is none.
    No,
    /// Something else comes together with the answer, from somebody who is in between.
    WithMore,
    With(Arc<rustls::ServerConfig>),
}

/// Stands in front of a server that has nothing secure of its own.
fn in_front(to: &str, how: Secure) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (to, how) = (to.to_string(), Arc::new(how));
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let (mut client, to, how) = (client.unwrap(), to.clone(), Arc::clone(&how));
            std::thread::spawn(move || {
                let mut wish = [0; 8];
                client.read_exact(&mut wish).unwrap();
                assert_eq!(wish, [0, 0, 0, 8, 4, 210, 22, 47]);
                match &*how {
                    Secure::No => client.write_all(b"N").unwrap(),
                    Secure::WithMore => {
                        let more = message(b'E', &[b"VFATAL\0C28000\0Mread this\0\0"]);
                        client.write_all(&[b"S".to_vec(), more].concat()).unwrap();
                    }
                    Secure::With(config) => {
                        client.write_all(b"S").unwrap();
                        relay_secure(client, config, TcpStream::connect(to).unwrap());
                    }
                }
            });
        }
    });
    format!("localhost:{port}")
}

fn relay_secure(client: TcpStream, config: &Arc<rustls::ServerConfig>, mut server: TcpStream) {
    let soon = Some(Duration::from_millis(1));
    server.set_read_timeout(soon).unwrap();
    let mut client = certificates::secure(client, config);
    if client.conn.complete_io(&mut client.sock).is_err() {
        // It does not trust this certificate.
        return;
    }
    client.sock.set_read_timeout(soon).unwrap();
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

#[test]
fn a_secure_connection_is_only_for_the_right_server() {
    let Some(server) = server() else { return };
    let signs = Certificate::new("Tests", &SIGNS, None);
    let dir = start::place().join("trusted");
    std::fs::create_dir_all(&dir).unwrap();
    let trusted = dir.join("signs.pem");
    std::fs::write(&trusted, signs.text()).unwrap();
    let trusted = format!("sslrootcert={}", trusted.display());
    let connects = |at: &str, settings: &str| {
        let said = connects(&format!(
            "postgres://{}@{at}/postgres?{settings}",
            server.who
        ));
        let (_, port) = at.rsplit_once(':').unwrap();
        said.replace(
            &format!("cannot connect to the database at localhost, port {port}: "),
            "",
        )
    };
    let with = |certificate: &Certificate, versions| {
        in_front(
            &server.at,
            Secure::With(certificates::server(&[certificate], versions)),
        )
    };
    let good = Certificate::new("Server", &GOOD, Some(&signs));
    let versions = [&rustls::version::TLS13, &rustls::version::TLS12];
    for version in &versions {
        let at = with(&good, std::slice::from_ref(version));
        assert_eq!(connects(&at, &trusted), "42");
        // Nobody on this computer knows who has signed it.
        let said = connects(&at, "sslmode=require");
        assert!(
            said.starts_with("NotSent ") && said.contains("certificate"),
            "{said}"
        );
    }
    let old = Contents {
        years: (2001, 2002),
        ..GOOD
    };
    let other = Contents {
        hosts: &["example.com"],
        ..GOOD
    };
    let unknown = Certificate::new("Tests", &SIGNS, None);
    for certificate in [
        Certificate::new("Server", &old, Some(&signs)),
        Certificate::new("Server", &other, Some(&signs)),
        Certificate::new("Server", &GOOD, Some(&unknown)),
        Certificate::new("Server", &GOOD, None),
    ] {
        let said = connects(&with(&certificate, &versions), &trusted);
        println!("{said}");
        assert!(
            said.starts_with("NotSent ") && said.contains("certificate"),
            "{said}"
        );
    }
    let said = connects(&in_front(&server.at, Secure::No), &trusted);
    assert_eq!(said, "NotSent it has no TLS");
    // Whoever is in between can add something that is not secure. Nobody believes it.
    let said = connects(&in_front(&server.at, Secure::WithMore), &trusted);
    assert!(
        said.starts_with("NotSent ") && !said.contains("read this"),
        "{said}"
    );
    println!("{said}");

    // Stopping a query needs another connection, which is as secure.
    let database = server.database("secure");
    let at = with(&good, &versions);
    let printed = run(
        &folder("stopped_securely", STOPPED),
        &format!("{}?{trusted}", database.url_at(&at)),
    );
    assert_eq!(printed, "true\n0\n");
}

/// The address that this computer has for others, if there is one. Nothing goes out for this.
fn address_for_others() -> Option<std::net::IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

#[test]
fn a_server_on_another_computer_needs_a_secure_connection() {
    let Some(_) = server() else { return };
    let Some(address) = address_for_others() else {
        println!("this computer has no address for others");
        return;
    };
    let listener = TcpListener::bind((address, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    // It never comes to a password, whatever the URL says.
    for settings in ["", "?sslmode=disable", "?sslmode=prefer"] {
        std::thread::scope(|scope| {
            let heard = scope.spawn(|| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut heard = [0; 8];
                stream.read_exact(&mut heard).unwrap();
                stream.write_all(b"N").unwrap();
                let mut rest = heard.to_vec();
                hear(&mut stream, &mut rest);
                rest
            });
            let url = format!("postgres://me:hunter2@{address}:{port}/shop{settings}");
            let why = format!(
                "NotSent cannot connect to the database at {address}, port {port}: it has no TLS"
            );
            assert_eq!(connects(&url), why);
            assert_eq!(heard.join().unwrap(), [0, 0, 0, 8, 4, 210, 22, 47]);
        });
    }
}

/// The server itself gets a certificate.
#[test]
fn postgresql_can_be_secure_itself() {
    let Some(server) = server() else { return };
    // Nothing is different in native programs, and the server can only have one certificate.
    if env!("CARGO_CRATE_NAME").starts_with("native_") {
        return;
    }
    let certificate = Certificate::new("Server", &GOOD, None);
    // `|` stands for a new line.
    let [text, key] =
        [certificate.text(), certificate.key_text()].map(|text| text.replace('\n', "|"));
    let write = |text, file| {
        format!("copy (select '{text}') to program 'umask 077; tr \"|\" \"\\n\" > {file}';\n")
    };
    let settings = "alter system set ssl_cert_file = 'tests.pem';
                    alter system set ssl_key_file = 'tests.key';
                    alter system set ssl = on;
                    select pg_reload_conf()";
    server.psql(
        "postgres",
        &(write(text, "tests.pem") + &write(key, "tests.key") + settings),
    );

    let dir = folder(
        "secure",
        r#"
fn main() {
    match sql.connect(url("DATABASE_URL"), []) {
        Ok(db) => print(count(db, sql"select count(*) from pg_stat_ssl where pid = pg_backend_pid() and ssl"))
        Err(error) => print("${kind(error)} ${error}")
    }
}
"#,
    );
    let trusted = dir.join("trusted.pem");
    std::fs::write(&trusted, certificate.text()).unwrap();
    let place = format!("postgres://{}@{}/postgres", server.who, server.at);
    let secure = format!("{place}?sslrootcert={}", trusted.display());
    // It takes a moment until the server has read its new settings.
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let said = run(&dir, &secure);
        if said == "1\n" {
            break;
        }
        assert!(Instant::now() < end, "{said}");
        std::thread::sleep(Duration::from_millis(50));
    }
    // On the same computer, nobody has to ask for it.
    assert_eq!(run(&dir, &place), "0\n");
}

// Results that are too large.

const LARGE: &str = r#"
fn texts(db: sql.Database, most: Int) -> Result<Int, sql.Error> {
    let all: List<String> = db.all(sql"select repeat('x', 1000) from generate_series(1, ${most})")?
    return Ok(all.len())
}

fn main() {
    match sql.connect(url("DATABASE_URL"), []) {
        Ok(db) => {
            // Only one of these comes here.
            let one: Result<Option<String>, sql.Error> = db.first(sql"select repeat('x', 1000) from (select generate_series(1, 100000000)) n")
            print(match one { Ok(one) => match one { Some(text) => text.len(), None => 0 }, Err(_) => -1 })
            for most in [10, 500, 5000, 50000] { match texts(db, most) { Ok(n) => print(n), Err(error) => print(error) } }
        }
        Err(error) => print(error)
    }
}
"#;

#[test]
fn a_result_cannot_be_larger_than_the_memory() {
    let Some(server) = server() else { return };
    let database = server.database("large");
    let dir = folder("large", LARGE);
    let mut command = start::cns(&dir, &["run", "--memory", "10", "main.cns"]);
    let output = command
        .env("DATABASE_URL", database.url())
        .output()
        .unwrap();
    assert_eq!(as_text(&output.stdout), "1000\n10\n500\n5000\n");
    let why = as_text(&output.stderr);
    assert!(
        output.status.code() == Some(3) && why.contains("R0010"),
        "{why}"
    );
}
