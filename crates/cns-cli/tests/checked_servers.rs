//! What the compiler says about queries for PostgreSQL and MySQL, see `docs/queries.md`.
//!
//! `tests/postgres/run.sh` and `tests/mysql/run.sh` start one, and say where it is. Without it, there is
//! nothing to do here. In a run, nobody checks these queries, so the same program shows whether the compiler
//! is right.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "common/certificates.rs"]
mod certificates;
#[allow(dead_code)]
mod common;
#[path = "common/mistakes.rs"]
mod mistakes;
#[allow(dead_code)]
#[path = "common/servers.rs"]
mod servers;
#[allow(dead_code)]
#[path = "common/start.rs"]
mod start;

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::{Random, cns, folder};
use mistakes::{Shown, shown};
use servers::{Running, Server, alone_with_each, programs_with_databases, wait_for, with_each};

fn check(dir: &Path, server: &Server) -> (i32, String, String) {
    cns(dir, &["check", "main.cns", "--database", &server.url()])
}

fn name(server: &Server, name: &str) -> String {
    format!("{}-{name}", server.kind.scheme())
}

// Random queries.

/// The name of a column, the letter of its type, and whether it can be `null`.
type Column = (&'static str, char, bool);

const TABLES: [(&str, &[Column]); 3] = [
    (
        "items",
        &[
            ("id", 'i', false),
            ("name", 't', false),
            ("count", 'i', false),
            ("price", 'f', true),
            ("sold", 'n', false),
            ("since", 'd', true),
            ("seen", 'm', false),
            ("fine", 'b', false),
            ("extra", 'j', true),
        ],
    ),
    (
        "orders",
        &[
            ("nr", 'i', false),
            ("item", 't', false),
            ("amount", 'i', true),
            ("note", 't', true),
            ("paid", 'b', true),
        ],
    ),
    (
        "many",
        &[
            ("name", 't', false),
            ("count", 'i', false),
            ("price", 'f', true),
        ],
    ),
];

/// Each column that can be `null` is that in one row, and not in another.
const ROWS: &str = r#"
        sql"insert into items values (1, 'tea', 2, 1.5, 0.10, null, '2026-12-24 09:30:00', true, null)",
        sql"insert into items values (2, 'milk', 3, null, 12.00, '2026-12-24', '2026-12-25 10:00:00', false, '[1]')",
        sql"insert into items values (3, 'a', 4, 0.5, 3.00, '2026-01-02', '2026-12-26 11:00:00', true, '{}')",
        sql"insert into orders values (1, 'tea', null, 'soon', null), (2, 'tea', 3, null, true), (3, 'gone', 4, 'x', false)"
"#;

fn steps(server: &Server) -> String {
    let price = server.pick("double precision", "double");
    let seen = server.pick("timestamptz", "datetime(6)");
    let extra = server.pick("jsonb", "json");
    format!(
        "sql\"create table items (id int primary key, name varchar(50) not null, count bigint not null, \
         price {price}, sold decimal(10, 2) not null, since date, seen {seen} not null, \
         fine boolean not null, extra {extra})\",
        sql\"create table orders (nr int primary key, item varchar(50) not null, amount int, note text, paid boolean)\",
        sql\"create view many as select name, count, price from items where count > 1\""
    )
}

struct Token {
    text: String,
    is_name: bool,
}

struct Writer<'a> {
    random: &'a mut Random,
    is_mysql: bool,
    tokens: Vec<Token>,
}

/// What comes out of a query.
struct Out {
    name: String,
    ty: char,
    can_be_null: bool,
    /// Whether it is a column as it is.
    is_plain: bool,
}

impl Writer<'_> {
    fn add(&mut self, text: &str) {
        for text in text.split(' ') {
            self.tokens.push(Token {
                text: text.to_string(),
                is_name: false,
            });
        }
    }

    fn name(&mut self, name: &str) {
        self.tokens.push(Token {
            text: name.to_string(),
            is_name: true,
        });
    }

    fn value(&mut self, ty: char) {
        let values: &[&str] = match ty {
            'i' => &["${n}", "${1}", "2", "${n + 1}", "${Some(3)}", "${t.len()}"],
            'f' => &["${1.5}", "0.5", "${0.0}", "${n}"],
            'n' => &["${2.50d}", "1.25", "${n}"],
            'd' => &["${day}", "'2026-12-24'"],
            'm' => &["${now}", "'2026-12-24 10:00:00'"],
            'b' => &["${true}", "false", "${n > 1}"],
            'j' => &["'[2]'"],
            _ => &[
                "${t}",
                "${\"tea\"}",
                "'tea'",
                "'é ü'",
                "${\"it's ${t}\"}",
                "${Some(\"a\")}",
                "'-- x'",
            ],
        };
        let value = self.random.pick(values);
        // A String is not a number for PostgreSQL. MySQL makes something of it.
        let value = match ty {
            'i' | 'b' if self.random.percent(8) => "${t}",
            _ => value,
        };
        // It can have spaces in it.
        self.tokens.push(Token {
            text: value.to_string(),
            is_name: false,
        });
    }

    fn condition(&mut self, table: usize, depth: usize) {
        let (name, ty, _) = self.random.pick(TABLES[table].1);
        match self.random.below(7) {
            0 if depth > 0 => {
                self.add("(");
                self.condition(table, depth - 1);
                let word = self.random.pick(&["and", "or", "and not"]);
                self.add(word);
                self.condition(table, depth - 1);
                self.add(")");
            }
            1 if depth > 0 => {
                let other = self.random.below(3);
                self.add("exists ( select 1 from");
                self.name(TABLES[other].0);
                self.add("where");
                self.condition(other, depth - 1);
                self.add(")");
            }
            2 => {
                self.name(name);
                self.add("is not null");
            }
            3 if ty == 'i' || ty == 't' => {
                self.name(name);
                self.add(if ty == 'i' {
                    "in ${[1,n]}"
                } else {
                    "in ( ${names} )"
                });
            }
            _ if ty == 'j' => self.add("1 = 1"),
            _ => {
                self.name(name);
                let word = self.random.pick(&["=", "<", ">=", "<>"]);
                self.add(word);
                self.value(ty);
            }
        }
    }

    fn end(&mut self, table: usize) {
        if self.random.percent(50) {
            self.add("where");
            self.condition(table, 2);
        }
    }

    /// One thing that a `select` gives.
    fn expression(&mut self, columns: &[Column], i: usize) -> Out {
        let (column, ty, can_be_null) = self.random.pick(columns);
        let kind = self.random.below(9);
        let mut out = Out {
            name: format!("c{i}"),
            ty,
            can_be_null,
            is_plain: false,
        };
        match kind {
            0 => {
                self.add("count(*)");
                (out.ty, out.can_be_null) = ('i', false);
            }
            1 if matches!(ty, 'i' | 'f' | 'n') => {
                self.name(column);
                self.add("+ 1");
            }
            2 if ty == 't' => {
                self.add("upper(");
                self.name(column);
                self.add(")");
            }
            3 if ty != 'j' => {
                self.add("coalesce(");
                self.name(column);
                self.add(",");
                self.value(ty);
                self.add(")");
            }
            4 => {
                self.add("null");
                out.can_be_null = true;
            }
            5 => {
                self.add("case when");
                self.name(column);
                self.add("is null then 1 else 0 end");
                (out.ty, out.can_be_null) = ('i', false);
            }
            6 if ty != 'j' => {
                self.add("(");
                self.name(column);
                self.add("=");
                self.value(ty);
                self.add(")");
                out.ty = 'b';
            }
            _ => {
                self.name(column);
                out.is_plain = true;
            }
        }
        self.add(&format!("as c{i}"));
        out
    }

    /// Writes a query that is right, and gives what comes out of it.
    fn query(&mut self) -> Vec<Out> {
        let table = self.random.below(3);
        let (name, columns) = TABLES[table];
        let out = |(name, ty, can_be_null): &Column| Out {
            name: name.to_string(),
            ty: *ty,
            can_be_null: *can_be_null,
            is_plain: true,
        };
        match self.random.below(12) {
            0 if table == 1 => {
                self.add("insert into");
                self.name(name);
                self.add("(");
                for (i, (name, ..)) in columns.iter().enumerate() {
                    if i > 0 {
                        self.add(",");
                    }
                    self.name(name);
                }
                // There is none with this number.
                self.add(") values ( ${n+7}");
                for (_, ty, _) in &columns[1..] {
                    self.add(",");
                    self.value(*ty);
                }
                self.add(")");
            }
            1 if table < 2 => {
                self.add("update");
                self.name(name);
                self.add("set");
                let (name, ty, _) = self.random.pick(&columns[1..]);
                self.name(name);
                self.add("=");
                self.value(ty);
                self.end(table);
            }
            2 if table < 2 => {
                self.add("delete from");
                self.name(name);
                self.end(table);
            }
            3 => {
                self.add("select * from");
                self.name(name);
                self.end(table);
                return columns.iter().map(out).collect();
            }
            4 | 5 => {
                let join = self.random.pick(&["join", "left join"]);
                self.add("select items.name , o.amount as amount , o.nr as nr from items");
                self.add(join);
                self.add("orders o on o.item =");
                self.name("items.name");
                if self.random.percent(30) {
                    self.add("where");
                    self.name("o.paid");
                }
                let is_left = join == "left join";
                return vec![
                    out(&("name", 't', false)),
                    out(&("amount", 'i', true)),
                    out(&("nr", 'i', is_left)),
                ];
            }
            6 | 7 => {
                let number = self.random.pick(&["id", "count", "price", "sold"]);
                let ty = TABLES[0]
                    .1
                    .iter()
                    .find(|(name, ..)| *name == number)
                    .unwrap()
                    .1;
                let word = self.random.pick(&["sum", "max", "min", "avg"]);
                self.add(&format!("select {word}("));
                self.name(number);
                self.add(") as c0 from items");
                self.end(0);
                let ty = match (word, ty) {
                    ("sum" | "avg", 'i') => 'n',
                    _ => ty,
                };
                return vec![Out {
                    name: "c0".to_string(),
                    ty,
                    can_be_null: true,
                    is_plain: false,
                }];
            }
            8 => {
                let (column, ty, can_be_null) = self.random.pick(columns);
                self.add("select");
                self.name(column);
                self.add(", count(*) as many from");
                self.name(name);
                self.end(table);
                self.add("group by");
                self.name(column);
                let many = Out {
                    is_plain: false,
                    ..out(&("many", 'i', false))
                };
                return vec![out(&(column, ty, can_be_null)), many];
            }
            9 if !self.is_mysql && table < 2 => {
                self.add("delete from");
                self.name(name);
                self.end(table);
                self.add("returning");
                let column = self.random.pick(columns);
                self.name(column.0);
                return vec![out(&column)];
            }
            _ => {
                self.add("select");
                // With `count(*)`, all of them would have to be one for all rows.
                let count = 1 + self.random.below(3);
                let mut given = Vec::new();
                for i in 0..count {
                    if i > 0 {
                        self.add(",");
                    }
                    let start = self.tokens.len();
                    let mut one = self.expression(columns, i);
                    if self.tokens[start].text == "count(*)" && count > 1 {
                        self.tokens[start].text = "7".to_string();
                        one.ty = 'i';
                    }
                    given.push(one);
                }
                self.add("from");
                self.name(name);
                self.end(table);
                return given;
            }
        }
        Vec::new()
    }
}

const TYPES: [(char, &str); 9] = [
    ('i', "Int"),
    ('t', "String"),
    ('f', "Float"),
    ('n', "Decimal"),
    ('d', "Date"),
    ('m', "Time"),
    ('b', "Bool"),
    ('j', "Json"),
    ('c', "Color"),
];

/// How a query is asked for, with `QUERY` in place of the query itself. What a row becomes goes to `types`.
fn asked(random: &mut Random, given: &[Out], types: &mut String) -> String {
    if given.is_empty() != random.percent(3) {
        return "return db.run(QUERY)".to_string();
    }
    let (name, outer, count) = random.pick(&[
        ("all", "List", "rows.len()"),
        ("first", "Option", "match rows { Some(_) => 1, None => 0 }"),
    ]);
    let mut fields = Vec::new();
    for out in given {
        let ty = match random.percent(12) {
            true => random.pick(&TYPES).1,
            false => TYPES.iter().find(|(ty, _)| *ty == out.ty).unwrap().1,
        };
        let is_option = out.can_be_null != random.percent(12);
        let ty = if is_option {
            format!("Option<{ty}>")
        } else {
            ty.to_string()
        };
        fields.push(format!("{}: {ty}", out.name));
    }
    let row = match &fields[..] {
        [one] if random.percent(50) => one.split_once(": ").unwrap().1.to_string(),
        _ => {
            if fields.is_empty() || random.percent(4) {
                fields.push("more: Int".to_string());
            } else if fields.len() > 1 && random.percent(20) {
                fields.pop();
            }
            let name = format!("Row{}", types.lines().count());
            writeln!(types, "struct {name}: sql.Row {{ {} }}", fields.join(", ")).unwrap();
            name
        }
    };
    format!("let rows: {outer}<{row}> = db.{name}(QUERY)?; return Ok({count})")
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    None,
    /// This name is not there.
    Name(usize),
    Any,
}

fn change(random: &mut Random, tokens: &mut Vec<Token>) -> Change {
    let names: Vec<usize> = (0..tokens.len()).filter(|&i| tokens[i].is_name).collect();
    match random.below(5) {
        0..=2 => Change::None,
        3 if !names.is_empty() => {
            let at = random.pick(&names);
            let text = &tokens[at].text;
            tokens[at].text = format!("{}q", &text[..text.len() - 1]);
            Change::Name(at)
        }
        _ => {
            const OTHERS: [&str; 16] = [
                ",", "(", ")", "=", "'x'", "null", "1", "where", "select", "from", "and", "id",
                "items", "${n}", "${t}", "x",
            ];
            let at = random.below(tokens.len());
            match random.below(4) {
                0 if tokens.len() > 1 => {
                    tokens.remove(at);
                }
                1 => {
                    let text = tokens[at].text.clone();
                    tokens.insert(
                        at,
                        Token {
                            text,
                            is_name: false,
                        },
                    );
                }
                2 => {
                    let other = random.below(tokens.len());
                    tokens.swap(at, other);
                }
                _ => tokens[at].text = random.pick(&OTHERS).to_string(),
            }
            Change::Any
        }
    }
}

struct Try {
    query: String,
    how: String,
    change: Change,
    lines: std::ops::Range<usize>,
    /// Where the wrong name is, and how long it is.
    wrong: Option<(usize, usize, usize)>,
    are_all_plain: bool,
    has_condition: bool,
}

#[test]
fn random_queries() {
    with_each(|server| {
        let mut counts = BTreeMap::<String, usize>::new();
        std::thread::scope(|scope| {
            let all = (1..=4).map(|seed| scope.spawn(move || random_queries_of(server, seed)));
            let all: Vec<_> = all.collect();
            for one in all {
                for (what, count) in one.join().unwrap() {
                    *counts.entry(what).or_default() += count;
                }
            }
        });
        println!("{:?}: {counts:?}", server.kind);
        for what in ["E0801", "E0802", "E0803", "right"] {
            assert!(counts[what] > 10, "{what}: {counts:?}");
        }
        assert!(server.is_mysql() || counts["E0805"] > 5, "{counts:?}");
    });
}

/// Tries many queries, and tells what came of them.
fn random_queries_of(server: &Server, seed: u64) -> BTreeMap<String, usize> {
    const COUNT: usize = 300;
    const GIVEN: &str = "n: Int, t: String, names: List<String>, day: Date, now: Time";
    let mut counts = BTreeMap::<String, usize>::new();
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut tries = Vec::new();
    let mut types = "enum Color: sql.Row { Red, Green }\n".to_string();
    let mut calls = String::new();
    let mut source = "import std/sql\n".to_string();
    for i in 0..COUNT {
        let mut writer = Writer {
            random: &mut random,
            is_mysql: server.is_mysql(),
            tokens: Vec::new(),
        };
        let given = writer.query();
        let mut tokens = writer.tokens;
        let how = asked(&mut random, &given, &mut types);
        let change = change(&mut random, &mut tokens);
        let (before, after) = how.split_once("QUERY").unwrap();
        write!(
            source,
            "fn q{i}(db: sql.Transaction, {GIVEN}) -> Result<Int, sql.Error> {{\n    {before}sql\""
        )
        .unwrap();
        let first = source.lines().count();
        let start = source.len();
        let mut wrong = None;
        for (at, token) in tokens.iter().enumerate() {
            if at > 0 {
                source += random.pick(&[
                    " ",
                    " ",
                    " ",
                    "  ",
                    "\n        ",
                    " /* coqnt */ ",
                    " -- it's qtems\n",
                ]);
            }
            if change == Change::Name(at) {
                let line = source.matches('\n').count() + 1;
                let column = source.rsplit('\n').next().unwrap().chars().count() + 1;
                wrong = Some((line, column, token.text.chars().count()));
            }
            source += &token.text;
        }
        let query = source[start..].to_string();
        writeln!(source, "\"{after}\n}}").unwrap();
        let lines = first..source.lines().count() + 1;
        // All of them in one function would take long to compile.
        writeln!(
            source,
            "fn r{i}(full: sql.Database, empty: sql.Database, day: Date, now: Time) {{"
        )
        .unwrap();
        writeln!(calls, "    r{i}(full, empty, day, now)").unwrap();
        for db in ["full", "empty"] {
            writeln!(source, "    match {db}.begin() {{ Ok(db) => {{ show({i}, q{i}(db, 2, \"tea\", [\"tea\", \"a\"], day, now)); end(db, false) }}, Err(error) => print(error) }}").unwrap();
        }
        writeln!(source, "}}").unwrap();
        tries.push(Try {
            query,
            how,
            change,
            lines,
            wrong,
            are_all_plain: given.iter().all(|out| out.is_plain),
            has_condition: tokens
                .iter()
                .any(|token| ["where", "join", "returning"].contains(&token.text.as_str())),
        });
    }
    let steps = steps(server);
    write!(
        source,
        "{types}
fn show(i: Int, result: Result<Int, sql.Error>) {{
    match result {{
    Ok(count) => print(\"#${{i}} ok ${{count}}\")
    Err(error) => match error {{ Failed(why) => print(\"#${{i}} failed ${{why}}\"), _ => print(\"#${{i}} other ${{error}}\") }}
    }}
}}
// Each query starts with the same rows.
fn end(db: take sql.Transaction, stays: Bool) {{
    if stays {{ let _ = db.commit() }}
}}
fn tables() -> List<Sql> {{
    return [{steps}]
}}
fn full_tables() -> List<Sql> {{
    return [{steps}, {ROWS}]
}}
fn main() {{
    let now = Time.now()
    match sql.connect(\"{0}://a@b/full\", full_tables()) {{
        Ok(full) => match sql.connect(\"{0}://a@b/empty\", tables()) {{
            Ok(empty) => ask(full, empty, now.date(), now)
            Err(error) => print(error)
        }}
        Err(error) => print(error)
    }}
}}
fn ask(full: sql.Database, empty: sql.Database, day: Date, now: Time) {{
{calls}}}
",
        server.kind.scheme()
    )
    .unwrap();
    let dir = folder(
        &name(server, &format!("random-{seed}")),
        &[("main.cns", &source)],
    );
    let (code, out, err) = check(&dir, server);
    assert!(code == 1 && out.is_empty(), "{out}{err}");
    let mistakes = shown(&err);
    let (code, out, err) = cns(
        &dir,
        &[
            "run",
            "main.cns",
            "--seed",
            "1",
            "--database",
            &server.url(),
        ],
    );
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let results: Vec<&str> = out
        .split("\n#")
        .map(|line| line.trim_start_matches('#').trim_end())
        .collect();
    assert_eq!(results.len(), 2 * COUNT, "{out}");

    let mut rejected = 0;
    for (i, one) in tries.iter().enumerate() {
        let results = [0, 1].map(|other| {
            let result = results[2 * i + other].strip_prefix(&format!("{i} "));
            result.unwrap_or_else(|| panic!("{results:?}"))
        });
        let context = format!(
            "{:?} seed {seed}, {i}: {}\n{}\n{results:#?}",
            server.kind, one.query, one.how
        );
        let found: Vec<&Shown> = mistakes
            .iter()
            .filter(|mistake| one.lines.contains(&mistake.line))
            .collect();
        assert!(found.len() < 2, "{context}\n{found:?}");
        rejected += found.len();
        let failed = results
            .iter()
            .find_map(|result| result.strip_prefix("failed "));
        let what = match (found.first(), failed) {
            (Some(mistake), Some(_)) => mistake.code.as_str(),
            // Without a row, nobody notices what a column is.
            (Some(mistake), None) => {
                let is_null = mistake.text.contains("can be null");
                // Nobody sees what a column is if there is no row, or only `null` in it, and `first` only looks at one.
                let is_hidden = one.how.contains("db.first")
                    || !is_null
                        && (one.has_condition
                            || results.iter().all(|result| result.starts_with("other ")));
                assert!(
                    mistake.code == "E0802" && is_hidden,
                    "{context}\n{}",
                    mistake.text
                );
                "E0802 that nobody sees"
            }
            (None, Some(why)) => {
                assert!(one.wrong.is_none(), "{context}");
                let is_null = why.contains("null");
                let is_type = why.contains("expected ") && !is_null;
                // Such as a text that is no date.
                let is_value = ["found another ", "an exact number, found a text"]
                    .iter()
                    .any(|words| why.contains(words));
                // Without a condition, all is known about the columns of tables.
                let is_known =
                    one.are_all_plain && (is_type && !is_value || is_null && !one.has_condition);
                let is_view = one.query.contains("many");
                assert!(
                    !is_known || is_view && is_null || one.change == Change::Any,
                    "{context}"
                );
                match () {
                    () if is_null => "not seen: null",
                    () if is_value => "a value",
                    () if is_type => "not seen: a type",
                    () if ["${names}", "${[1,n]}"]
                        .iter()
                        .any(|list| one.query.contains(list)) =>
                    {
                        "a list"
                    }
                    () => {
                        println!("{context}");
                        "not seen"
                    }
                }
            }
            (None, None) => "right",
        };
        *counts.entry(what.to_string()).or_default() += 1;
        if let (Some(place), Some(mistake)) = (one.wrong, found.first()) {
            let found = (mistake.line, mistake.column, mistake.length);
            assert_eq!(found, place, "{context}\n{}", mistake.text);
        }
    }
    // There is none that belongs to nothing.
    assert_eq!(rejected, mistakes.len());
    counts
}

// Certain queries.

/// A program that opens a database there, and gives it to `ask`. The step starts in line 3, the calls in line 8.
fn program(server: &Server, steps: &str, calls: &str) -> String {
    format!(
        "import std/sql
fn steps() -> List<Sql> {{
    return [{steps}]
}}
struct Item: sql.Row {{ name: String, count: Int }}
struct Order: sql.Row {{ id: Int, day: Option<Date>, at: Time }}
fn ask(db: sql.Database, name: String, count: Int) {{
{calls}
}}
fn main() {{
    match sql.connect(\"{}://a@b/c\", steps()) {{ Ok(db) => ask(db, \"a\", 1), Err(error) => print(error) }}
}}
",
        server.kind.scheme()
    )
}

/// The first line of each mistake with its code and line, or all that comes out if there is none.
fn said(dir: &Path, args: &[&str]) -> String {
    let (code, out, err) = cns(dir, args);
    if code == 0 {
        assert_eq!(err, "");
        return out;
    }
    assert!(code == 1 && out.is_empty(), "{code} {out}{err}");
    let all = shown(&err).into_iter().map(|mistake| {
        let first = mistake.text.lines().next().unwrap();
        format!("{}: {}\n", mistake.line, first.replace(" Error:", ""))
    });
    all.collect()
}

#[test]
fn places_and_what_helps() {
    /// The call, the code, and a part of what helps, for PostgreSQL and for MySQL. The marks say where.
    type Case = (&'static str, &'static str, &'static str, &'static str);
    const CASES: [Case; 36] = [
        // Names.
        (
            r#"all<Item>(sql"select name, «cuont» as count from items")"#,
            "E0801",
            "did you mean `count`?",
            "=",
        ),
        (
            r#"all<Item>(sql"select o.id as count, «i.id» as name from items i, orders o")"#,
            "E0801",
            "there is no column `i.id`",
            "=",
        ),
        (
            r#"all<Item>(sql"select o.id as name, «count» from orders o")"#,
            "E0801",
            "there is no column `count`",
            "=",
        ),
        (
            r#"all<Item>(sql"select 'cuont' as name, /* cuont */ «cuont» as count from items")"#,
            "E0801",
            "did you mean `count`?",
            "=",
        ),
        (
            r#"all<Item>(sql"select 'é\n\"ü' as name, «cuont» as count from items")"#,
            "E0801",
            "count",
            "=",
        ),
        (
            r#"all<Item>(sql"select * from items where name in ${["cuont", name]} and «cuont» = 1")"#,
            "E0801",
            "count",
            "=",
        ),
        (
            r#"all<Item>(sql"select * from items where name = ${name} and count = ${count} and «cuont» = 1")"#,
            "E0801",
            "count",
            "=",
        ),
        (
            r#"all<Item>(sql"select * from «itms»")"#,
            "E0801",
            "did you mean `items`?",
            "=",
        ),
        (
            r#"all<Item>(sql"select * from «customers»")"#,
            "E0801",
            "this makes `items` and `orders`",
            "=",
        ),
        (
            r#"all<Item>(sql"select name, «lenght»(name) as count from items")"#,
            "E0801",
            "there is no function `lenght`",
            "=",
        ),
        // Grammar.
        (
            r#"all<Item>(sql"«selct» * from items")"#,
            "E0801",
            "PostgreSQL does not understand this",
            "MySQL does not understand this",
        ),
        (
            r#"all<Item>(sql"select * from items where name = ${name} order «name»")"#,
            "E0801",
            "a mistake in its grammar",
            "=",
        ),
        (
            r#"all<Item>(«sql"select * from items where"»)"#,
            "E0801",
            "it is not complete",
            "=",
        ),
        (
            r#"all<Item>(sql"select * from items i join orders o on true where name = 'a'")"#,
            "E0801",
            "ambiguous",
            "=",
        ),
        // Rows.
        (
            r#"all<Item>(«sql"select name from items"»)"#,
            "E0802",
            "`Item` needs a column `count`",
            "=",
        ),
        (
            r#"all<Item>(«sql"select *, 1 as name from items"»)"#,
            "E0802",
            "there are 2 columns called `name`",
            "=",
        ),
        (
            r#"run(«sql"select name from items"»)"#,
            "E0803",
            "use `all` or `first`",
            "=",
        ),
        (
            r#"all<Item>(«sql"delete from items"»)"#,
            "E0803",
            "`all` is for queries that give rows",
            "=",
        ),
        // Types.
        (
            r#"all<Order>(«sql"select id, day, day as at from orders"»)"#,
            "E0802",
            "a Time comes from a column with the type `timestamptz`",
            "a Time comes from a column with the type `datetime(6)`",
        ),
        (
            r#"first<Int>(«sql"select name from items"»)"#,
            "E0802",
            "comes from a column with the type `int` or `bigint`",
            "=",
        ),
        (
            r#"first<String>(«sql"select count(*) from items where name = ${name}"»)"#,
            "E0802",
            "this column is a whole number, but it has to be a String",
            "=",
        ),
        (
            r#"first<Float>(«sql"select upper(name) from items"»)"#,
            "E0802",
            "`real` or `double precision`",
            "`float` or `double`",
        ),
        (
            r#"first<Decimal>(sql"select sum(count) + 1 from items where count > ${count}")"#,
            "ok",
            "",
            "=",
        ),
        (
            r#"first<String>(«sql"select raw from orders"»)"#,
            "E0802",
            "this column is made of bytes, but it has to be a String",
            "=",
        ),
        (
            r#"first<Bytes>(sql"select raw from orders where raw = ${"x".to_bytes()}")"#,
            "ok",
            "",
            "=",
        ),
        (
            r#"first<Bytes>(«sql"select name from orders"»)"#,
            "E0802",
            "`bytea`",
            "`varbinary` or `blob`",
        ),
        // `null`.
        (
            r#"first<Date>(«sql"select day from orders"»)"#,
            "E0802",
            "the column `orders.day` allows null",
            "=",
        ),
        (
            r#"first<Date>(sql"select day from orders where day is not null")"#,
            "ok",
            "",
            "=",
        ),
        (
            r#"first<Int>(«sql"select sum(id) from orders where id > ${count}"»)"#,
            "E0802",
            "this is null if there are no rows",
            "=",
        ),
        (
            r#"first<Int>(sql"select coalesce(sum(id), 0) from orders where id > ${count}")"#,
            "ok",
            "",
            "=",
        ),
        (
            r#"all<Order>(«sql"select o.id, o.day, o.at from items i left join orders o on o.name = i.name"»)"#,
            "",
            "ok",
            "it is null if there is nothing for it in `orders`",
        ),
        // Values. MySQL makes something of nearly all of them.
        (
            r#"run(sql"delete from items where count = «${name}»")"#,
            "E0805",
            "PostgreSQL needs a `bigint` here",
            "ok",
        ),
        (
            r#"run(sql"delete from items where name = ${name} and count > «${name}»")"#,
            "E0805",
            "a String does not fit here",
            "ok",
        ),
        (
            r#"run(sql"delete from items where count = ${name}::int")"#,
            "ok",
            "",
            "grammar",
        ),
        (
            r#"run(sql"delete from items where name = ${name} and count in ${[1, count]}")"#,
            "ok",
            "",
            "=",
        ),
        // What only one of them has.
        (
            r#"run(sql"replace into items values (${name}, 1)")"#,
            "E0801",
            "a mistake in its grammar",
            "ok",
        ),
    ];
    with_each(|server| {
        let steps = server.pick(
            r#"sql"create table items (name varchar(50) primary key, count bigint not null)",
sql"create table orders (id int primary key, name varchar(50) not null, day date, at timestamptz not null, raw bytea)""#,
            r#"sql"create table items (name varchar(50) primary key, count bigint not null)",
sql"create table orders (id int primary key, name varchar(50) not null, day date, at datetime(6) not null, raw blob)""#,
        );
        let lines = CASES.map(|(call, ..)| {
            let (how, query) = call.split_once('(').unwrap();
            let (name, ty) = how.split_once('<').unwrap_or((how, "Int>"));
            let ty = ty.trim_end_matches('>');
            let ty = match name {
                "all" => format!("List<{ty}>"),
                "first" => format!("Option<{ty}>"),
                _ => ty.to_string(),
            };
            format!("    let _: Result<{ty}, sql.Error> = db.{name}({query}")
        });
        let calls = lines.join("\n");
        let source = program(server, steps, &calls.replace(['«', '»'], ""));
        let dir = folder(&name(server, "places"), &[("main.cns", &source)]);
        let (code, out, err) = check(&dir, server);
        assert!(code == 1 && out.is_empty(), "{out}{err}");
        let mistakes = shown(&err);
        let start = source
            .lines()
            .position(|line| line.starts_with("fn ask"))
            .unwrap()
            + 2;
        let mut wrong = String::new();
        for (i, (line, (call, code, first, second))) in lines.iter().zip(CASES).enumerate() {
            let helps = if server.is_mysql() && second != "=" {
                second
            } else {
                first
            };
            let found: Vec<&Shown> = mistakes
                .iter()
                .filter(|mistake| mistake.line == start + i)
                .collect();
            let place = |mark| line.chars().position(|c| c == mark);
            let is_right = match &found[..] {
                [] => code == "ok" || helps == "ok",
                [one] => {
                    let is_there = place('«').is_none_or(|first| {
                        (one.column, one.length) == (first + 1, place('»').unwrap() - first - 1)
                    });
                    let is_code = one.code == code || code.is_empty() || helps == "grammar";
                    helps != "ok" && is_there && is_code && one.text.contains(helps)
                }
                _ => false,
            };
            if !is_right {
                writeln!(wrong, "{call}: {code} {helps}\n{found:#?}").unwrap();
            }
        }
        assert!(wrong.is_empty(), "{:?}: {wrong}", server.kind);
    });
}

#[test]
fn no_query_runs() {
    with_each(|server| {
        let step = r#"sql"create table items (name varchar(50) not null, count int not null)""#;
        let calls = server.pick(
            r#"    let _: Result<List<Int>, sql.Error> = db.all(sql"select 1 from pg_sleep(60)")
    let _: Result<List<Item>, sql.Error> = db.all(sql"select * from items where count = ${count} or pg_sleep(60) is null")
    let _: Result<List<Int>, sql.Error> = db.all(sql"select 1 / 0")
    let _ = db.run(sql"do $$ begin perform pg_sleep(60); end $$")"#,
            r#"    let _: Result<List<Int>, sql.Error> = db.all(sql"select sleep(60)")
    let _: Result<List<Item>, sql.Error> = db.all(sql"select * from items where count = ${count} or sleep(60) = 1")
    let _ = db.run(sql"insert into items select 'a', sleep(60)")
    let _ = db.run(sql"do sleep(60)")"#,
        );
        let source = program(server, step, calls);
        let dir = folder(&name(server, "asleep"), &[("main.cns", &source)]);
        let start = Instant::now();
        assert_eq!(
            check(&dir, server),
            (0, "no errors\n".to_string(), String::new())
        );
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{:?}",
            start.elapsed()
        );
    });
}

#[test]
fn steps_that_are_wrong() {
    with_each(|server| {
        const ITEMS: &str =
            r#"sql"create table items (name varchar(50) not null, count int not null)""#;
        const ASK: &str =
            r#"    let _: Result<List<Item>, sql.Error> = db.all(sql"select * from items")"#;
        for (i, (steps, expected)) in [
            (ITEMS.to_string(), "no errors\n"),
            // It is in the second line, and nobody says anything about the queries.
            (
                format!("{ITEMS},\nsql\"alter table itms add price int\""),
                server.pick(
"4: [E0804] step 2 does not work: relation \"itms\" does not exist\n",
"4: [E0804] step 2 does not work: there is no table `itms`\n",
),
            ),
            (
                format!("{ITEMS},\nsql\"alter tble items add price int\""),
                "4: [E0804] step 2 does not work: there is a mistake in its grammar\n",
            ),
            (format!("{ITEMS},\nsql\"alter table items add price int not null\""), "no errors\n"),
            (
                format!("{ITEMS},\nsql\"alter table items drop column count\""),
                "7: [E0802] `Item` needs a column `count`\n",
            ),
            // What is in the tables counts for the steps, and only for them.
            (
                format!("{ITEMS},\nsql\"insert into items values ('a', 1)\",\nsql\"insert into items values (null, 1)\""),
                "5: [E0804]",
            ),
            (
                String::new(),
                "no errors\nnot checked: 1 of 1 queries\n    there are no steps that say which tables there are in \
                 main.cns:11: main.cns:8\n",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let source = program(server, &steps, ASK);
            let dir = folder(&name(server, &format!("steps-{i}")), &[("main.cns", &source)]);
            let found = said(&dir, &["check", "main.cns", "--database", &server.url()]);
            let line = source.lines().position(|line| line.contains("db.all")).unwrap() + 1;
            let expected = match expected.split_once(": ") {
                Some((_, rest)) if rest.starts_with("[E0802]") => format!("{line}: {rest}"),
                _ => expected.to_string(),
            };
            let is_right = found == expected || expected.ends_with(']') && found.starts_with(&expected);
            assert!(is_right, "{:?} {steps}: {found}{expected}", server.kind);
        }
    });
}

#[test]
fn every_command_that_knows_a_server() {
    with_each(|server| {
        let step = r#"sql"create table items (name varchar(50) not null, count int not null)""#;
        let ask = |column: &str| {
            let calls = format!(
                "    let all: Result<List<Item>, sql.Error> = db.all(sql\"select name, {column} from items\")
    print(match all {{ Ok(all) => \"${{all.len()}}\", Err(error) => \"${{error}}\" }})"
            );
            let test = format!(
                "test \"t\" {{ match sql.connect(\"{}://a@b/c\", steps()) {{ Ok(db) => ask(db, \"\", 1), Err(_) => assert(false) }} }}\n",
                server.kind.scheme()
            );
            program(server, step, &calls) + &test
        };
        let (right, wrong) = (ask("count"), ask("cuont"));
        let dir = folder(
            &name(server, "commands"),
            &[("main.cns", &right), ("wrong.cns", &wrong)],
        );
        let url = &server.url();
        let line = right
            .lines()
            .position(|line| line.contains("db.all"))
            .unwrap()
            + 1;
        let mistake =
            format!("{line}: [E0801] this query does not work: there is no column `cuont`\n");
        let on_server = |command, file| said(&dir, &[command, file, "--database", url]);
        assert_eq!(on_server("check", "main.cns"), "no errors\n");
        assert_eq!(on_server("check", "wrong.cns"), mistake);
        assert_eq!(on_server("test", "wrong.cns"), mistake);
        assert!(
            on_server("test", "main.cns").contains("1 test"),
            "{}",
            on_server("test", "main.cns")
        );
        // Without one, nobody knows. It does not start any slower because of that.
        let unknown = format!(
            "no errors\nnot checked: 1 of 1 queries\n    without `--database`, no server was asked about the database in wrong.cns:{}: wrong.cns:{line}\n",
            line + 4
        );
        let found = said(&dir, &["check", "wrong.cns"]);
        let found: Vec<&str> = found.lines().take(3).collect();
        let place = found[2].split(", wrong.cns").next().unwrap().to_string();
        assert!(
            unknown.contains(&found[..2].join("\n")) && place.contains("without `--database`"),
            "{found:?}"
        );
        let run = cns(
            &dir,
            &["run", "wrong.cns", "--seed", "1", "--database", url],
        );
        assert!(run.0 == 0 && run.1.contains("cuont"), "{run:?}");
    });
}

#[test]
fn sqlite_and_a_server() {
    with_each(|server| {
        let source = |here: &str, there: &str, query: &str| {
            format!(
                "import std/sql
fn ask(db: sql.Database) -> Result<List<Int>, sql.Error> {{ return db.all(sql\"{query}\") }}
fn use(db: Result<sql.Database, sql.Error>) {{ match db {{ Ok(db) => {{ let _ = ask(db) }}, Err(error) => print(error) }} }}
fn main() {{
    use(sql.memory([sql\"{here}\"]))
    use(sql.connect(\"{}://a@b/c\", [sql\"{}\"]))
}}
",
                server.kind.scheme(),
                // Only SQLite has these.
                there.trim_end_matches(" strict")
            )
        };
        let table = "create table items (n int not null) strict";
        let other = "create table others (n int not null) strict";
        // What is right for one of them is right.
        let sum = server.pick(
            "select n::int from items",
            "select n from items where n <=> 1",
        );
        for (i, (here, there, query, expected)) in [
            (table, table, "select n from items", "no errors\n"),
            (other, table, "select n from items", "no errors\n"),
            (table, other, "select n from items", "no errors\n"),
            (
                other,
                other,
                "select n from items",
                "2: [E0801] this query does not work: there is no table `items`\n",
            ),
            (table, table, sum, "no errors\n"),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = folder(
                &name(server, &format!("both-{i}")),
                &[("main.cns", &source(here, there, query))],
            );
            let found = said(&dir, &["check", "main.cns", "--database", &server.url()]);
            assert_eq!(found, expected, "{:?} {here} {there} {query}", server.kind);
        }
    });
}

#[test]
fn some_things_only_work_in_a_transaction() {
    with_each(|server| {
        if !server.is_mysql() {
            return;
        }
        let step = r#"sql"create table items (name varchar(50) not null, count int not null)""#;
        let calls = r#"    let _: Result<Option<Int>, sql.Error> = db.first(sql"select last_insert_id()")
    match db.begin() {
        Ok(all) => {
            let _: Result<Option<Int>, sql.Error> = all.first(sql"select last_insert_id()")
            let _ = all.commit()
        }
        Err(error) => print(error)
    }"#;
        let dir = folder(
            &name(server, "transaction"),
            &[("main.cns", &program(server, step, calls))],
        );
        let found = said(&dir, &["check", "main.cns", "--database", &server.url()]);
        assert!(
            found.starts_with("8: [E0801]") && found.lines().count() == 1,
            "{found}"
        );
    });
}

#[test]
fn a_server_that_does_not_answer() {
    with_each(|server| {
        let step = r#"sql"create table items (name varchar(50) not null, count int not null)""#;
        let calls =
            r#"    let _: Result<List<Item>, sql.Error> = db.all(sql"select * from items")"#;
        let dir = folder(
            &name(server, "gone"),
            &[("main.cns", &program(server, step, calls))],
        );
        let scheme = server.kind.scheme();
        for url in [
            format!("{scheme}://a:b@127.0.0.1:1"),
            server.url_for("cns_tests:wrong", &server.at),
            "sqlite://a".to_string(),
        ] {
            for command in ["check", "test"] {
                let (code, out, err) = cns(&dir, &[command, "main.cns", "--database", &url]);
                assert!(
                    code == 2 && out.is_empty() && err.starts_with("error: "),
                    "{url}: {code} {out}{err}"
                );
                assert!(!err.contains("wrong") && !err.contains("a:b"), "{err}");
            }
        }
    });
}

/// It removes what it has made, also after mistakes, and what one that was killed has left there.
#[test]
fn nothing_is_left_behind() {
    alone_with_each(|server| {
        let before = programs_with_databases(server);
        let ours = || programs_with_databases(server).difference(&before).count();
        let step = r#"sql"create table items (name varchar(50) not null, count int not null)""#;
        let calls =
            r#"    let _: Result<List<Item>, sql.Error> = db.all(sql"select * from «items»")"#;
        for (i, (step, table, code)) in [
            (step, "items", 0),
            (step, "itms", 1),
            (
                r#"sql"create table items (name varchar(50)) nonsense""#,
                "items",
                1,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let source = program(server, step, &calls.replace("«items»", table));
            let dir = folder(
                &name(server, &format!("left-{i}")),
                &[("main.cns", &source)],
            );
            assert_eq!(check(&dir, server).0, code);
            assert_eq!(ours(), 0);
        }

        // A step can take long, so there is time to kill it.
        let slow = server.pick(
            r#"sql"select pg_sleep(60)""#,
            r#"sql"create table slow as select sleep(60) as n""#,
        );
        let source = program(server, slow, "    let _ = db.run(sql\"delete from items\")");
        let long = folder(&name(server, "killed"), &[("main.cns", &source)]);
        let mut command = start::cns(&long, &["check", "main.cns", "--database", &server.url()]);
        let running = Running(
            command
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        wait_for("it makes a database", || ours() == 1);
        drop(running);
        let short = folder(
            &name(server, "after"),
            &[(
                "main.cns",
                &program(server, step, "    let _ = db.run(sql\"delete from items\")"),
            )],
        );
        wait_for("the next one removes it", || {
            assert_eq!(check(&short, server).0, 0);
            ours() == 0
        });
    });
}
