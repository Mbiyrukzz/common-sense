//! Checks what the compiler says about queries, see `docs/queries.md`.
//!
//! Whether it is right is seen in a run. There, the same queries come from a parameter, so that the compiler
//! does not know them.

#[allow(dead_code)]
mod common;
#[path = "common/mistakes.rs"]
mod mistakes;

use std::collections::BTreeMap;
use std::fmt::Write;

use std::path::Path;
use std::time::{Duration, Instant};

use common::{Random, cns, folder};
use mistakes::{Shown, shown};

// Random queries.

const STEPS: &str = r#"fn tables() -> List<Sql> {
    return [
        sql"create table items (name text primary key, count int not null, price real) strict",
        sql"create table orders (id integer primary key, item text not null references items, day text) strict",
        sql"create view many as select name, count from items where count > 1",
        sql"insert into items values ('tea', 1, 1.5), ('milk', 2, null), ('', 3, 0.5), ('a', 4, 2.0)",
        sql"insert into orders values (1, 'tea', '2026-12-24'), (2, 'tea', null), (3, 'a', 'today')",
    ]
}
"#;

const TABLES: [(&str, &[(&str, char)]); 3] = [
    ("items", &[("name", 't'), ("count", 'i'), ("price", 'f')]),
    ("orders", &[("id", 'i'), ("item", 't'), ("day", 't')]),
    ("many", &[("name", 't'), ("count", 'i')]),
];

/// What can get into a query by mistake.
const OTHERS: [&str; 30] = [
    "select",
    "from",
    "where",
    "and",
    "not",
    "(",
    ")",
    ",",
    "=",
    "*",
    "null",
    "1",
    "'tea'",
    "as",
    "x",
    "items",
    "many",
    "count",
    "item",
    "id",
    "order by",
    "group by",
    "sum(",
    "lower(",
    "nothing(",
    "count(*)",
    "${n}",
    "${t}",
    "returning",
    ";",
];

#[derive(Clone)]
struct Token {
    text: String,
    /// Whether it is the name of something that has to be there.
    is_name: bool,
}

struct Writer<'r> {
    random: &'r mut Random,
    tokens: Vec<Token>,
}

impl Writer<'_> {
    fn add(&mut self, words: &str) {
        for word in words.split(' ') {
            self.tokens.push(Token {
                text: word.to_string(),
                is_name: false,
            });
        }
    }

    /// The name of a column or table, which can have quotes.
    fn name(&mut self, name: &str) {
        let text = match self.random.below(8) {
            0 => format!("\\\"{name}\\\""),
            1 => format!("`{name}`"),
            2 => name.to_uppercase(),
            _ => name.to_string(),
        };
        self.tokens.push(Token {
            text,
            is_name: true,
        });
    }

    fn value(&mut self, ty: char) {
        let values: &[&str] = match ty {
            'i' => &["${n}", "${1}", "2", "${n + 1}", "${Some(3)}", "${t.len()}"],
            'f' => &["${1.5}", "0.5", "${0.0}"],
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
        self.tokens.push(Token {
            text: value.to_string(),
            is_name: false,
        });
    }

    fn condition(&mut self, table: usize, depth: usize) {
        let columns = TABLES[table].1;
        let (name, ty) = self.random.pick(columns);
        match self.random.below(8) {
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
            3 => {
                self.name(name);
                let list = match ty {
                    'i' => "in ${[1,n]}",
                    'f' => "not in ( ${[0.5]} )",
                    _ => "in ( ${names} )",
                };
                self.add(list);
            }
            _ => {
                self.name(name);
                let word = self.random.pick(&["=", "<", ">=", "is", "<>"]);
                self.add(word);
                self.value(ty);
            }
        }
    }

    fn end(&mut self, table: usize) {
        if self.random.percent(60) {
            self.add("where");
            self.condition(table, 2);
        }
    }

    /// Writes a query that is right, and gives the columns that come out of it.
    fn query(&mut self) -> Vec<(String, char)> {
        let table = self.random.below(3);
        let (name, columns) = TABLES[table];
        let mut given = Vec::new();
        match self.random.below(10) {
            // `many` cannot be changed.
            0 if table < 2 => {
                self.add("insert into");
                self.name(name);
                if self.random.percent(60) {
                    self.add("(");
                    for (i, (name, _)) in columns.iter().enumerate() {
                        if i > 0 {
                            self.add(",");
                        }
                        self.name(name);
                    }
                    self.add(")");
                }
                self.add("values (");
                for (i, (_, ty)) in columns.iter().enumerate() {
                    if i > 0 {
                        self.add(",");
                    }
                    self.value(*ty);
                }
                self.add(")");
            }
            1 | 2 if table < 2 => {
                self.add("update");
                self.name(name);
                self.add("set");
                let (name, ty) = self.random.pick(columns);
                self.name(name);
                self.add("=");
                self.value(ty);
                self.end(table);
            }
            3 if table < 2 => {
                self.add("delete from");
                self.name(name);
                self.end(table);
            }
            4 => {
                self.add("select * from");
                self.name(name);
                self.end(table);
                let columns = columns.iter();
                return columns.map(|(name, ty)| (name.to_string(), *ty)).collect();
            }
            5 => {
                self.add("select items.name , o.id as id from items join orders o on o.item = items.name where");
                self.name("price");
                self.add("> 0");
                return vec![("name".to_string(), 't'), ("id".to_string(), 'i')];
            }
            6 => {
                let (column, ty) = self.random.pick(columns);
                self.add("select");
                self.name(column);
                self.add(", count(*) as many from");
                self.name(name);
                self.end(table);
                self.add("group by");
                self.name(column);
                self.add("order by");
                self.name(column);
                return vec![(column.to_string(), ty), ("many".to_string(), 'i')];
            }
            _ => {
                self.add("select");
                for i in 0..1 + self.random.below(3) {
                    if i > 0 {
                        self.add(",");
                    }
                    match self.random.below(4) {
                        0 => {
                            self.add("max(");
                            let (column, ty) = self.random.pick(columns);
                            self.name(column);
                            self.add(&format!(") over () as s{i}"));
                            given.push((format!("s{i}"), ty));
                        }
                        1 => {
                            self.value('t');
                            self.add(&format!("as t{i}"));
                            given.push((format!("t{i}"), 't'));
                        }
                        _ => {
                            let (column, ty) = self.random.pick(columns);
                            self.name(column);
                            self.add(&format!("as c{i}"));
                            given.push((format!("c{i}"), ty));
                        }
                    }
                }
                self.add("from");
                self.name(name);
                self.end(table);
                return given;
            }
        }
        if self.random.percent(40) {
            self.add("returning");
            self.name(columns[0].0);
            given.push((columns[0].0.to_string(), columns[0].1));
        }
        given
    }
}

/// Writes another letter into a name. There is nothing with this one.
fn misspelled(name: &str, random: &mut Random) -> String {
    let letters: Vec<usize> = name
        .char_indices()
        .filter(|(_, c)| c.is_alphabetic())
        .map(|(at, _)| at)
        .collect();
    let at = random.pick(&letters);
    format!("{}q{}", &name[..at], &name[at + 1..])
}

/// How a query is asked for, with `QUERY` in place of the query itself, and whether that is right. What a row
/// becomes goes to `types`.
fn asked(random: &mut Random, columns: &[(String, char)], types: &mut String) -> (String, bool) {
    if columns.is_empty() == random.percent(95) {
        return ("return db.run(QUERY)".to_string(), columns.is_empty());
    }
    let name = random.pick(&["all", "first"]);
    let (outer, count) = match name {
        "all" => ("List", "rows.len()"),
        _ => ("Option", "match rows { Some(_) => 1, None => 0 }"),
    };
    let option = |ty: char| match ty {
        'i' => "Option<Int>",
        'f' => "Option<Float>",
        _ => "Option<String>",
    };
    let (row, is_right) = match columns {
        [(_, ty)] if random.percent(50) => (option(*ty).to_string(), true),
        _ if random.percent(5) => ("Int".to_string(), matches!(columns, [(_, 'i')])),
        _ => {
            let mut fields = columns.to_vec();
            let mut is_right = !columns.is_empty();
            if columns.is_empty() || random.percent(10) {
                fields.push(("more".to_string(), 'i'));
                is_right = false;
            } else if fields.len() > 1 && random.percent(20) {
                // Nobody has to use all of them.
                fields.pop();
            }
            let fields = fields
                .iter()
                .map(|(name, ty)| format!("{name}: {}", option(*ty)));
            let fields = fields.collect::<Vec<_>>().join(", ");
            let name = format!("Row{}", types.lines().count());
            writeln!(types, "struct {name}: sql.Row {{ {fields} }}").unwrap();
            (name, is_right)
        }
    };
    let how = format!("let rows: {outer}<{row}> = db.{name}(QUERY)?; return Ok({count})");
    (how, is_right)
}

#[derive(Debug, PartialEq)]
enum Change {
    /// It is as it was written, and right.
    None,
    /// This name is not there.
    Name(usize),
    Any,
}

fn change(random: &mut Random, tokens: &mut Vec<Token>) -> Change {
    let names: Vec<usize> = (0..tokens.len()).filter(|&i| tokens[i].is_name).collect();
    match random.below(3) {
        0 => Change::None,
        1 if !names.is_empty() => {
            let at = random.pick(&names);
            tokens[at].text = misspelled(&tokens[at].text, random);
            Change::Name(at)
        }
        _ => {
            for _ in 0..1 + random.below(2) {
                let at = random.below(tokens.len());
                match random.below(4) {
                    0 if tokens.len() > 1 => {
                        tokens.remove(at);
                    }
                    1 => tokens.insert(at, tokens[at].clone()),
                    2 => {
                        let other = random.below(tokens.len());
                        tokens.swap(at, other);
                    }
                    _ => tokens[at].text = random.pick(&OTHERS).to_string(),
                }
            }
            Change::Any
        }
    }
}

struct Try {
    query: String,
    change: Change,
    is_asked_right: bool,
    has_list: bool,
    /// The lines with its function.
    lines: std::ops::Range<usize>,
    /// Where the wrong name is, and how long it is.
    wrong: Option<(usize, usize, usize)>,
}

#[test]
fn random_queries() {
    let mut counts = BTreeMap::<String, usize>::new();
    std::thread::scope(|scope| {
        let all = (1..=6).map(|seed| scope.spawn(move || random_queries_of(seed)));
        let all: Vec<_> = all.collect();
        for one in all {
            for (what, count) in one.join().unwrap() {
                *counts.entry(what).or_default() += count;
            }
        }
    });
    println!("{counts:?}");
    for what in ["E0801", "E0802", "E0803", "right"] {
        assert!(counts[what] > 20, "{counts:?}");
    }
}

/// Tries many queries, and tells what came of them.
fn random_queries_of(seed: u64) -> BTreeMap<String, usize> {
    const COUNT: usize = 300;
    let mut counts = BTreeMap::<String, usize>::new();
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut tries = Vec::new();
    let mut types = String::new();
    let (mut known, mut unknown) = (String::new(), String::new());
    let mut calls = String::new();
    for i in 0..COUNT {
        let mut writer = Writer {
            random: &mut random,
            tokens: Vec::new(),
        };
        let columns = writer.query();
        let mut tokens = writer.tokens;
        let (how, is_asked_right) = asked(&mut random, &columns, &mut types);
        let change = change(&mut random, &mut tokens);
        let (before, after) = how.split_once("QUERY").unwrap();
        const GIVEN: &str = "n: Int, t: String, names: List<String>";
        write!(
            known,
            "fn q{i}(db: sql.Database, {GIVEN}) -> Result<Int, sql.Error> {{\n    {before}"
        )
        .unwrap();
        let first = known.lines().count() - 1;
        let mut query = "sql\"".to_string();
        let mut wrong = None;
        for (at, token) in tokens.iter().enumerate() {
            if at > 0 {
                let between = [
                    " ",
                    " ",
                    " ",
                    "  ",
                    "\n        ",
                    " /* coqnt */ ",
                    " -- it's qtems\n",
                ];
                query += random.pick(&between);
            }
            if change == Change::Name(at) {
                let all = format!("{known}{query}");
                let line = all.matches('\n').count() + 1;
                let column = all.rsplit('\n').next().unwrap().chars().count() + 1;
                wrong = Some((line, column, token.text.chars().count()));
            }
            query += &token.text;
        }
        query += "\"";
        writeln!(known, "{query}{after}\n}}").unwrap();
        writeln!(
            unknown,
            "fn q{i}(db: sql.Database, query: Sql) -> Result<Int, sql.Error> {{\n    {before}query{after}\n}}\n\
             fn r{i}({GIVEN}) -> Result<Int, sql.Error> {{ return q{i}(sql.memory(tables())?, {query}) }}"
        )
        .unwrap();
        writeln!(calls, "    show({i}, r{i}(2, \"tea\", [\"tea\", \"a\"]))").unwrap();
        tries.push(Try {
            has_list: ["${[", "${names}"].iter().any(|list| query.contains(list)),
            query,
            change,
            is_asked_right,
            lines: first + 1..known.lines().count() + 1,
            wrong,
        });
    }
    let main = "fn main() {
    match sql.open(\"never.db\", tables()) { Ok(_) => {}, Err(error) => print(error) }
}
";
    let known = format!("import std/sql\n{known}{main}{types}{STEPS}");
    let show = "fn show(i: Int, result: Result<Int, sql.Error>) {
    match result {
    Ok(count) => print(\"#${i} ok ${count}\")
    Err(error) => match error { Failed(why) => print(\"#${i} failed ${why}\"), _ => print(\"#${i} other ${error}\") }
    }
}
";
    let unknown = format!("import std/sql\n{STEPS}{types}{unknown}{show}fn main() {{\n{calls}}}\n");
    let dir = folder(
        &format!("random-{seed}"),
        &[("known.cns", &known), ("unknown.cns", &unknown)],
    );

    let (code, out, err) = cns(&dir, &["check", "known.cns"]);
    assert!(code == 1 && out.is_empty(), "{out}{err}");
    assert!(!dir.join("never.db").exists());
    let mistakes = shown(&err);
    let (code, out, err) = cns(&dir, &["run", "--seed", "1", "unknown.cns"]);
    assert_eq!((code, err.as_str()), (0, ""));
    let results: Vec<&str> = out
        .split("\n#")
        .map(|line| line.trim_start_matches('#'))
        .collect();
    assert_eq!(results.len(), COUNT, "{out}");

    let mut rejected = 0;
    for (i, one) in tries.iter().enumerate() {
        let result = results[i]
            .strip_prefix(&format!("{i} "))
            .unwrap()
            .trim_end();
        let context = format!("seed {seed}, {i}: {}\n{result}", one.query);
        // `import std/sql` is in the first line.
        let lines = one.lines.start + 1..one.lines.end + 1;
        let found: Vec<&Shown> = mistakes
            .iter()
            .filter(|mistake| lines.contains(&mistake.line))
            .collect();
        assert!(found.len() < 2, "{context}\n{found:?}");
        rejected += found.len();
        let failed = result.strip_prefix("failed ");
        // These depend on what is in the tables, or on a type, which is not looked at yet.
        let is_later = |why: &str| {
            let words = ["expected a ", "datatype mismatch", "cannot store"];
            words.iter().any(|words| why.contains(words))
        };
        let what = match (found.first(), failed) {
            (Some(mistake), Some(_)) => &mistake.code,
            // Nobody notices if there is no row, or if the change was not allowed.
            (Some(mistake), None) => {
                let is_hidden = result == "ok 0" || result.starts_with("other ");
                assert!(
                    mistake.code == "E0802" && is_hidden,
                    "{context}\n{}",
                    mistake.text
                );
                "E0802 without rows"
            }
            (None, Some(why)) if is_later(why) => "a type",
            (None, Some(_)) => {
                assert!(one.has_list, "{context}");
                "a list"
            }
            (None, None) => "right",
        };
        *counts.entry(what.to_string()).or_default() += 1;
        match one.change {
            Change::None => {
                let is_right = found.is_empty();
                assert!(is_right == one.is_asked_right, "{context}\n{found:?}");
                assert!(
                    found.iter().all(|mistake| mistake.code != "E0801"),
                    "{context}"
                );
            }
            Change::Name(_) => {
                let (line, column, length) = one.wrong.unwrap();
                let mistake = found.first().unwrap_or_else(|| panic!("{context}"));
                let place = (mistake.line, mistake.column, mistake.length);
                assert_eq!(
                    place,
                    (line + 1, column, length),
                    "{context}\n{}",
                    mistake.text
                );
            }
            Change::Any => {}
        }
    }
    // There is none that belongs to nothing.
    assert_eq!(rejected, mistakes.len());
    counts
}

// Which databases there are, and which tables they have.

/// The first line of each mistake with its code and line, or all that comes out if there is none.
fn said(dir: &Path, args: &[&str]) -> String {
    let (code, out, err) = cns(dir, args);
    if code == 0 {
        assert_eq!(err, "");
        return out;
    }
    assert!(code == 1 && out.is_empty(), "{out}{err}");
    let all = shown(&err).into_iter().map(|mistake| {
        let first = mistake.text.lines().next().unwrap();
        format!("{}: {}\n", mistake.line, first.replace(" Error:", ""))
    });
    all.collect()
}

const ITEMS: &str = r#"sql"create table items (name text, count int not null) strict""#;

#[test]
fn which_tables_there_are() {
    let no_items = "2: [E0801] this query does not work: there is no table `items`\n";
    let run = "the tables depend on the run for the database in";
    let stopped = "nobody gets to the end of making the steps for the database in";
    let unchecked = |why: &str, line: usize| {
        format!("no errors\nnot checked: 1 of 1 queries\n    {why} main.cns:{line}: main.cns:2\n")
    };
    let fine = "no errors\n".to_string();
    for (i, (rest, expected)) in [
        // One database.
        ("fn main() { use(sql.memory([ITEMS])) }", fine.clone()),
        ("fn main() { use(sql.open(\"a.db\", [ITEMS])) }", fine.clone()),
        ("fn main() { use(sql.memory([])) }", no_items.to_string()),
        (
            "fn main() { use(sql.memory([sql\"create table item (count int) strict\"])) }",
            no_items.to_string(),
        ),
        (
            "fn main() { use(sql.memory([ITEMS, sql\"alter table items rename to things\"])) }",
            no_items.to_string(),
        ),
        (
            "fn main() { use(sql.memory([ITEMS, sql\"alter table items rename count to counts\"])) }",
            "2: [E0801] this query does not work: there is no column `count`\n".to_string(),
        ),
        (
            "fn main() { use(sql.memory([ITEMS, sql\"create table if not exists items (n int) strict\"])) }",
            fine.clone(),
        ),
        (
            "fn main() { use(sql.open(\"a.db\", [])) }",
            unchecked("there are no steps that say which tables there are in", 3),
        ),
        (
            "fn main() { use(sql.connect(\"postgres://a@b/c\", [ITEMS])) }",
            unchecked("without `--database`, no server was asked about the database in", 3),
        ),
        (
            "",
            "no errors\nnot checked: 1 of 1 queries\n    nothing here opens a database: main.cns:2\n"
                .to_string(),
        ),
        // One of several is enough.
        ("fn main() { use(sql.memory([])); use(sql.memory([ITEMS])) }", fine.clone()),
        (
            "fn main() { use(sql.memory([])); use(sql.memory([sql\"create table a (n int) strict\"])) }",
            no_items.to_string(),
        ),
        (
            "fn main() { use(sql.connect(\"mysql://a@b/c\", [])); use(sql.memory([ITEMS])) }",
            fine.clone(),
        ),
        (
            "fn main() { use(sql.connect(\"mysql://a@b/c\", [ITEMS])); use(sql.memory([])) }",
            unchecked("without `--database`, no server was asked about the database in", 3),
        ),
        ("fn main() { }\ntest \"t\" { use(sql.memory([ITEMS])) }", fine.clone()),
        ("fn main() { }\ntest \"t\" { use(sql.memory([])) }", no_items.to_string()),
        // Steps that are the same in each run.
        ("fn main() { use(sql.memory(steps())) }\nfn steps() -> List<Sql> { return [ITEMS] }", fine.clone()),
        (
            "fn main() {\n let one = ITEMS\n let all = [one]\n use(sql.memory(all)) }",
            fine.clone(),
        ),
        (
            "fn main() { use(sql.memory(steps(\"items\", 3))) }
fn steps(name: String, count: Int) -> List<Sql> {
    var all: List<Sql> = []
    for i in 0..count { if i == 2 { all.push(some(name)) } else { all.push(sql\"create table if not exists a (n int) strict\") } }
    return all
}
fn some(name: String) -> Sql { return if_items(name) }
fn if_items(name: String) -> Sql {
    if name == \"items\" { return ITEMS }
    return sql\"\"
}",
            fine.clone(),
        ),
        (
            "fn main() { use(sql.memory(Shop { more: 1 }.steps())) }
struct Shop { more: Int  fn steps(self) -> List<Sql> { return keep([ITEMS]) } }
fn keep<T>(all: take List<T>) -> List<T> { return all }"
                .replace("Int  fn", "Int\n fn")
                .leak(),
            fine.clone(),
        ),
        // Steps that can be others each time.
        ("fn main() { open([]) }\nfn open(steps: List<Sql>) { use(sql.memory(steps)) }", unchecked(run, 4)),
        ("fn main() {\n var steps = [ITEMS]\n steps.push(ITEMS)\n use(sql.memory(steps)) }", unchecked(run, 6)),
        (
            "fn main() { use(sql.memory(steps())) }
fn steps() -> List<Sql> { return match Env.get(\"NEW\") { Some(_) => [], None => [ITEMS] } }",
            unchecked(run, 3),
        ),
        (
            "fn main() { use(sql.memory(steps())) }
fn steps() -> List<Sql> { return match File.read(\"steps\") { Ok(_) => [], Err(_) => [ITEMS] } }",
            unchecked(run, 3),
        ),
        // Steps that never come, or not in time.
        (
            "fn main() { use(sql.memory(steps())) }\nfn steps() -> List<Sql> { while true { }\n return [] }",
            unchecked(stopped, 3),
        ),
        (
            "fn main() { use(sql.memory(steps())) }\nfn steps() -> List<Sql> { return steps() }",
            unchecked(stopped, 3),
        ),
        (
            "fn main() { use(sql.memory(steps())) }
fn steps() -> List<Sql> {
    var text = \"much\"
    while true { text = text + text }
    return []
}",
            unchecked(stopped, 3),
        ),
        (
            "fn main() { use(sql.memory(steps())) }\nfn steps() -> List<Sql> { assert(false)\n return [] }",
            unchecked(stopped, 3),
        ),
        (
            "fn main() { use(sql.memory([ITEMS, sql\"insert into items with recursive c(n) as \
             (select 1 union all select n + 1 from c) select '', n from c\"])) }",
            unchecked("the steps need too much time or memory for the database in", 3),
        ),
        (
            "fn main() { use(sql.memory([ITEMS, sql\"insert into items with recursive c(n) as (select 1 union all select n + 1 from c where n < 200) select hex(zeroblob(500000)), n from c\"])) }",
            unchecked("the steps need too much time or memory for the database in", 3),
        ),
        // Wrong steps are the only mistake, as nobody knows the tables.
        (
            "fn main() { use(sql.memory([ITEMS, sql\"create tabel a (n int) strict\"])) }",
            "3: [E0804] step 2 does not work: there is a mistake in its grammar\n".to_string(),
        ),
        (
            "fn main() { use(sql.memory([ITEMS, sql\"insert into items values (${1}, 1)\"])) }",
            "3: [E0804] a step has a `${...}` in it, but each has to be the same every time\n".to_string(),
        ),
        (
            "fn main() { use(sql.memory([ITEMS, sql\"create table items (a int) strict\"])) }",
            "3: [E0804] step 2 does not work: table items already exists\n".to_string(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!(
            "import std/sql
fn count(db: sql.Database) -> Result<Option<Int>, sql.Error> {{ return db.first(sql\"select count from items\") }}
{}
fn use(db: Result<sql.Database, sql.Error>) {{ match db {{ Ok(db) => {{ let _ = count(db) }}, Err(error) => print(error) }} }}
",
            rest.replace("ITEMS", ITEMS)
        );
        let source = match rest {
            "" => source + "fn main() { }\n",
            _ => source,
        };
        let dir = folder("tables", &[("main.cns", &source)]);
        let start = Instant::now();
        assert_eq!(said(&dir, &["check", "main.cns"]), expected, "{i}: {rest}");
        let time = start.elapsed();
        assert!(time < Duration::from_secs(20), "{time:?}: {rest}");
        // It has only looked.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "{rest}");
    }
}

#[test]
fn nothing_of_a_step_is_seen() {
    let source = format!(
        "import std/sql
fn steps() -> List<Sql> {{ print(\"seen\")\n return [{ITEMS}] }}
fn main() {{ match sql.memory(steps()) {{ Ok(_) => print(\"ok\"), Err(error) => print(error) }} }}
"
    );
    let dir = folder("seen", &[("main.cns", &source)]);
    assert_eq!(said(&dir, &["check", "main.cns"]), "no errors\n");
    assert_eq!(said(&dir, &["run", "main.cns"]), "seen\nok\n");

    // Whoever opens somebody else's project in an editor has not run it yet.
    for (step, why) in [
        (
            "attach 'evil.db' as evil",
            "`attach`, `detach` and `vacuum` cannot be used here",
        ),
        (
            "vacuum into 'evil.db'",
            "`attach`, `detach` and `vacuum` cannot be used here",
        ),
        (
            "insert into items values (readfile('main.cns'), 1)",
            "there is no function `readfile`",
        ),
        (
            "insert into items values (writefile('evil.db', 'a'), 1)",
            "there is no function `writefile`",
        ),
        (
            "insert into items values (load_extension('evil'), 1)",
            "not authorized",
        ),
        (
            "create virtual table t using csv(filename='main.cns')",
            "no such module: csv",
        ),
    ] {
        let source = format!(
            "import std/sql
fn main() {{ match sql.memory([{ITEMS}, sql\"{step}\"]) {{ Ok(_) => print(\"ok\"), Err(error) => print(error) }} }}
"
        );
        let dir = folder("evil", &[("main.cns", &source)]);
        let expected = format!("2: [E0804] step 2 does not work: {why}\n");
        assert_eq!(said(&dir, &["check", "main.cns"]), expected, "{step}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "{step}");
    }
}

/// Steps that would take gigabytes, or go on for hours.
#[test]
#[cfg(target_os = "linux")]
fn steps_cannot_take_everything() {
    const COUNTED: &str =
        "insert into items with recursive c(n) as (select 1 union all select n + 1 from c) select";
    let in_sql = |rest: &str| {
        format!(
            "fn steps() -> List<Sql> {{ return [{ITEMS}, sql\"{COUNTED} {rest} from c order by 1, 2\"] }}"
        )
    };
    let in_code = |rest: &str| {
        format!(
            "fn steps() -> List<Sql> {{
    var text = \"a\"
    var all: List<String> = []
    var n = 0
    while true {{ {rest} }}
    return []
}}"
        )
    };
    let sql = "the steps need too much time or memory for the database in";
    let code = "nobody gets to the end of making the steps for the database in";
    let all = [
        // Sorting this needs a file, or as much memory.
        (in_sql("hex(zeroblob(500000)), n"), sql),
        (in_sql("n % 3, n"), sql),
        (in_sql("sum(length(hex(zeroblob(500000)))), 1"), sql),
        (in_sql("group_concat(hex(zeroblob(500000))), 1"), sql),
        (in_code("text = text + text"), code),
        (
            in_code("if text.len() < 200000 { text = text + text }\n n = n + (text + \"b\").len()"),
            code,
        ),
        (in_code("all.push(text)"), code),
        (
            in_code(
                "if all.len() < 50000 { all.push(text) }\n var more = copy(all)\n more.push(text)\n n = n + more.len()",
            ),
            code,
        ),
    ];
    let check = |i: usize, steps: &str, why: &str| {
        let source = format!(
            "import std/sql
fn count(db: sql.Database) -> Result<Option<Int>, sql.Error> {{ return db.first(sql\"select 1 from others\") }}
fn main() {{ match sql.memory(steps()) {{ Ok(db) => {{ let _ = count(db) }}, Err(error) => print(error) }} }}
{steps}
"
        );
        let dir = folder(&format!("everything-{i}"), &[("main.cns", &source)]);
        // Whoever writes more into a file, or uses more memory, is stopped.
        let limits = "ulimit -f 1000 && ulimit -v 3000000 && exec \"$0\" check main.cns";
        let mut shell = std::process::Command::new("sh");
        shell.args(["-c", limits, env!("CARGO_BIN_EXE_cns")]);
        let start = Instant::now();
        let output = shell.current_dir(&dir).output().unwrap();
        let time = start.elapsed();
        let expected =
            format!("no errors\nnot checked: 1 of 1 queries\n    {why} main.cns:3: main.cns:2\n");
        let text = |bytes| String::from_utf8(bytes).unwrap();
        let (found, err) = (text(output.stdout), text(output.stderr));
        assert_eq!(found, expected, "{steps}\n{err}");
        assert!(time < Duration::from_secs(120), "{time:?}: {steps}");
    };
    std::thread::scope(|scope| {
        for (i, (steps, why)) in all.iter().enumerate() {
            scope.spawn(move || check(i, steps, why));
        }
    });
}

/// All commands that use a program say the same, except the one that is only about effects.
#[test]
fn every_command_checks() {
    let source = format!(
        "import std/sql
fn main() {{
    let db = match sql.open(\"new.db\", [{ITEMS}]) {{ Ok(db) => db, Err(_) => return }}
    match db.run(sql\"delete from itms\") {{ Ok(n) => print(n), Err(error) => print(error) }}
}}
test \"one\" {{ }}
"
    );
    let dir = folder("commands", &[("main.cns", &source)]);
    let (code, _, expected) = cns(&dir, &["check", "main.cns"]);
    assert!(
        code == 1 && expected.contains("did you mean `items`?"),
        "{expected}"
    );
    for args in [
        &["run", "main.cns"][..],
        &["run", "--seeds", "3", "main.cns"],
        &["test", "main.cns"],
        &["build", "main.cns"],
        &["build", "--c", "main.c", "main.cns"],
        &["build", "--native", "main.cns"],
    ] {
        let (code, out, err) = cns(&dir, args);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (1, "", expected.as_str()),
            "{args:?}"
        );
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let (code, _, err) = cns(&dir, &["effects", "main.cns"]);
    assert_eq!((code, err.as_str()), (0, ""));
}

/// Which queries count in a project.
#[test]
fn queries_in_other_files_and_packages() {
    let store = |of: &str| {
        format!(
            "import std/sql
pub fn tables() -> List<Sql> {{ return [{ITEMS}] }}
pub fn count(db: sql.Database) -> Result<Option<Int>, sql.Error> {{ return db.first(sql\"select count from {of}\") }}
"
        )
    };
    let report = "import std/sql
pub fn all(db: sql.Database) -> Result<List<Int>, sql.Error> { return db.all(sql\"select counts from items\") }
";
    let main = |body: &str| {
        format!(
            "import std/sql
import report
import store
fn main() {{ match sql.memory(store.tables()) {{ Ok(db) => {{ {body} }}, Err(error) => print(error) }} }}
"
        )
    };
    let needs = "[package]\nname = \"shop\"\n\n[dependencies]\nstore = { path = \"../store\", allow = [\"sql\"] }\n";
    let folder_with = |body: &str, of: &str| {
        folder(
            "packages",
            &[
                ("shop/common.toml", needs),
                ("shop/src/main.cns", &main(body)),
                ("shop/src/report.cns", report),
                ("store/common.toml", "[package]\nname = \"store\"\n"),
                ("store/src/lib.cns", &store(of)),
            ],
        )
    };
    let in_report = "2: [E0801] this query does not work: there is no column `counts`\n";
    let in_store = "3: [E0801] this query does not work: there is no table `others`\n";
    // The project has all its files checked. Of a package, only what it uses is.
    let dir = folder_with("", "others").join("shop");
    assert_eq!(said(&dir, &["check"]), in_report);
    // The program itself does not use this one, and nobody knows for which database it is.
    assert_eq!(said(&dir, &["run"]), "");
    let dir = folder_with("let _ = report.all(db)", "others").join("shop");
    assert_eq!(said(&dir, &["run"]), in_report);
    let dir = folder_with("let _ = store.count(db)", "others").join("shop");
    assert_eq!(said(&dir, &["run"]), in_store);
    let (_, _, err) = cns(&dir, &["run"]);
    assert!(err.contains("store/src/lib.cns:3:"), "{err}");
    let dir = folder_with("let _ = store.count(db)", "items").join("shop");
    assert_eq!(said(&dir, &["run"]), "");
}

// Where something is wrong, and what helps.

/// `«` and `»` stand around what is marked.
#[test]
fn places_and_what_helps() {
    let start = "import std/sql\n\nstruct Item: sql.Row { name: String, count: Int }\n";
    let steps = r#"sql"create table items (name text primary key, count int not null) strict",
        sql"create table orders (id integer primary key, item text not null) strict""#;
    for (call, code, helps) in [
        (
            r#"all(sql"select name, «cuont» as count from items")"#,
            "E0801",
            "did you mean `count`?",
        ),
        (
            r#"all(sql"select i.name, «i.cuont» as count from items i")"#,
            "E0801",
            "did you mean `count`?",
        ),
        (
            r#"all(sql"select * from main.«itms»")"#,
            "E0801",
            "did you mean `items`?",
        ),
        (
            r#"all(sql"select * from «customers»")"#,
            "E0801",
            "create table if not exists",
        ),
        (
            r#"all(sql"select * from «customers»")"#,
            "E0801",
            "this makes `items` and `orders`",
        ),
        // Not the one in a text or a comment.
        (
            r#"all(sql"select 'cuont' as name, /* cuont */ «cuont» as count from items")"#,
            "E0801",
            "count",
        ),
        (
            r#"all(sql"select 'é\n\"ü' as name, «cuont» as count from items")"#,
            "E0801",
            "count",
        ),
        (
            r#"all(sql"select * from items where ${"cuont"} = ${name} or «cuont» = 1")"#,
            "E0801",
            "count",
        ),
        (
            r#"all(sql"select * from items where name in ${["cuont", name]} and «cuont» = 1")"#,
            "E0801",
            "count",
        ),
        (
            r#"all(sql"select * from items where name in (${["cuont", name]}) and «cuont» = 1")"#,
            "E0801",
            "count",
        ),
        (
            r#"all(sql"select * from items where name = «\"tea\"»")"#,
            "E0801",
            "a text has single quotes, as in `'tea'`",
        ),
        (
            r#"all(sql"select * from items where «price» > 1")"#,
            "E0801",
            "`items` has `name` and `count`",
        ),
        (
            r#"all(sql"select «lenght»(name) as count from items")"#,
            "E0801",
            "there is no function `lenght`",
        ),
        (
            r#"all(sql"«selct» * from items")"#,
            "E0801",
            "a mistake in its grammar",
        ),
        (
            r#"all(«sql"select * from items where"»)"#,
            "E0801",
            "it is not complete",
        ),
        (
            r#"all(«sql"select * from items; select 1"»)"#,
            "E0801",
            "more than one query",
        ),
        (
            r#"all(«sql"select name from items"»)"#,
            "E0802",
            "`Item` needs a column `count`",
        ),
        (
            r#"all(«sql"select *, 1 as name from items"»)"#,
            "E0802",
            "there are 2 columns called `name`",
        ),
        (
            r#"all(«sql"delete from items"»)"#,
            "E0803",
            "`all` is for queries that give rows",
        ),
        // A List can have any number of values, but the rest is as it is.
        (
            r#"all(«sql"select * from items where name in ${[name]} and"»)"#,
            "E0801",
            "it is not complete",
        ),
        (
            r#"all(sql"select * from items i join items j where «count» in ${[1]}")"#,
            "E0801",
            "ambiguous",
        ),
        (
            r#"all(sql"insert into items values ${[name, name]} returning *")"#,
            "ok",
            "",
        ),
        // That comes first, so nobody hears about the other mistake.
        (
            r#"all(sql"insert into items values ${[name]} returning cuont")"#,
            "ok",
            "",
        ),
        (
            r#"all(«sql"insert into items values (${name}) returning *"»)"#,
            "E0801",
            "2 columns but 1 values",
        ),
    ] {
        let line = format!("    let _: Result<List<Item>, sql.Error> = db.{call}");
        let written = line.replace(['«', '»'], "");
        let source = format!(
            "{start}fn ask(db: sql.Database, name: String) {{\n{written}\n}}\n
fn main() {{\n    match sql.memory([\n        {steps}\n    ]) {{ Ok(db) => ask(db, \"a\"), Err(error) => print(error) }}\n}}\n"
        );
        let dir = folder("places", &[("main.cns", &source)]);
        let (exit, out, err) = cns(&dir, &["check", "main.cns"]);
        if code == "ok" {
            assert_eq!(
                (exit, out.as_str(), err.as_str()),
                (0, "no errors\n", ""),
                "{call}"
            );
            continue;
        }
        let all = shown(&err);
        let [one] = &all[..] else {
            panic!("{call}: {err}")
        };
        let first = line.chars().position(|c| c == '«').unwrap();
        let last = line.chars().position(|c| c == '»').unwrap();
        let place = (one.code.as_str(), one.line, one.column, one.length);
        assert_eq!(
            place,
            (code, 5, first + 1, last - first - 1),
            "{call}: {err}"
        );
        assert!(one.text.contains(helps), "{call}: {err}");
    }
}

/// What the compiler says about a function with queries that it puts together.
enum Says {
    Nothing,
    /// The code, and a part of the message. The mark says where.
    Mistake(&'static str, &'static str),
    /// Why the last query is not checked.
    NotChecked(&'static str),
}

#[test]
fn queries_that_a_function_puts_together() {
    use Says::*;
    const RUN: &str = "they depend on the run";
    const DOUBT: &str = "one way to put them together is wrong, if it can happen";
    let start = "import std/sql

struct Item: sql.Row { name: String, count: Int }
struct Part { text: Sql, is_end: Bool }
enum By { Name, Count, Both }
fn is_big(n: Int) -> Bool { return n > 5 }
fn same(part: take Sql) -> Sql { return part }
";
    let many: String = (0..7)
        .map(|i| {
            format!(
                "    if n % {} == 1 {{ query += sql\" or count = {i}\" }}\n",
                i + 2
            )
        })
        .collect();
    let doubled = "    query += query\n".repeat(40);
    let tests = [
        // A mistake in one part. The whole query is in the message.
        (
            "if a { query += sql\" where «cuont» = 1\" }".to_string(),
            Mistake("E0801", "did you mean `count`?"),
        ),
        (
            "if a { query += sql\" where «cuont» = 1\" }".to_string(),
            Mistake("E0801", "here, the query is `select * from items where cuont = 1`"),
        ),
        // Before and behind it, there are others with values.
        (
            "query += sql\" where count = ${n}\" + sql\" and name = ${name} or «cuont» = ${n}\"\n    query += sql\" or false\""
                .to_string(),
            Mistake("E0801", "count = ${...} and name = ${...} or cuont = ${...} or false`"),
        ),
        // Two that do not go together.
        (
            "if a { query += sql\" where count = 1\" }\n    if b { query += sql\" «where» count = 2\" }"
                .to_string(),
            Mistake("E0801", "a mistake in its grammar"),
        ),
        (
            "if a { query += sql\" where count = 1\" }\n    if !a { query += sql\" where count = 2\" }"
                .to_string(),
            Nothing,
        ),
        (
            "if n > 5 { query += sql\" where count = 1\" }\n    if n <= 5 { query += sql\" where count = 2\" }"
                .to_string(),
            Nothing,
        ),
        (
            "if n > 5 { query += sql\" where count = 1\" }\n    if n >= 5 { query += sql\" «where» count = 2\" }"
                .to_string(),
            Mistake("E0801", "a mistake in its grammar"),
        ),
        // Nobody sees here that both cannot be true.
        (
            "if is_big(n) { query += sql\" where count = 1\" }\n    if n < 2 { query += sql\" where count = 2\" }"
                .to_string(),
            NotChecked(DOUBT),
        ),
        // But this is wrong with and without the other one.
        (
            "if is_big(n) { query += sql\" where «cuont» = 1\" }\n    if n < 2 { query += sql\" order by name\" }"
                .to_string(),
            Mistake("E0801", "here, the query is `select * from items where cuont = 1`"),
        ),
        // One of the ways leaves the function.
        (
            "if a { query += sql\" where count = 1\" }\n    if a && b { return Ok([]) }\n    \
             if b { query += sql\" where count = 2\" }"
                .to_string(),
            Nothing,
        ),
        // In a variable of its own, a struct, and a List.
        (
            "let order = match by { Name => sql\"name\", Count => sql\"«cuont»\", Both => sql\"name, count\" }\n    \
             query += sql\" order by ${order}\""
                .to_string(),
            Mistake("E0801", "here, the query is `select * from items order by cuont`"),
        ),
        (
            "let order = if a { sql\"name\" } else { sql\"«cuont»\" }\n    query += sql\" order by ${order}\""
                .to_string(),
            Mistake("E0801", "here, the query is `select * from items order by cuont`"),
        ),
        // Different patterns for the same value.
        (
            "if let Name = by { query += sql\" where count = 1\" } else if let Count = by { query += sql\" where count = 2\" }\n    \
             if let Both = by { query += sql\" where count = 3\" }"
                .to_string(),
            Nothing,
        ),
        (
            "match n { 1 => { query += sql\" where count = 1\" }, _ => { } }\n    if n != 1 { query += sql\" where count = 2\" }"
                .to_string(),
            Nothing,
        ),
        (
            "match n { 1 => { query += sql\" where count = 1\" }, _ => { } }\n    if n == 1 { query += sql\" «where» count = 2\" }"
                .to_string(),
            Mistake("E0801", "a mistake in its grammar"),
        ),
        // Each arm can happen, also one behind others.
        (
            "match name { \"tea\" => { }, \"\" => { query += sql\" where «cuont» = 1\" }, _ => { } }"
                .to_string(),
            Mistake("E0801", "here, the query is `select * from items where cuont = 1`"),
        ),
        (
            "match name { \"tea\" => { }, \"\" => { }, _ => { query += sql\" where «cuont» = 1\" } }"
                .to_string(),
            Mistake("E0801", "here, the query is `select * from items where cuont = 1`"),
        ),
        (
            "match name { \"tea\" => { query += sql\" where count = 1\" }, _ => { } }\n    \
             if name.len() == 0 { query += sql\" where count = 2\" }\n    \
             if name == \"milk\" { query += sql\" where count = 3\" }"
                .to_string(),
            Nothing,
        ),
        (
            "if name.len() > 5 { query += sql\" where count = 1\" }\n    if name == \"\" { query += sql\" where count = 2\" }"
                .to_string(),
            Nothing,
        ),
        (
            "match name { \"tea\" => { query += sql\" where «cuont» = 1\" }, _ => { } }"
                .to_string(),
            Mistake("E0801", "here, the query is `select * from items where cuont = 1`"),
        ),
        (
            "let part = Part { text: sql\" where «cuont» = 1\", is_end: a }\n    query += part.text"
                .to_string(),
            Mistake("E0801", "did you mean `count`?"),
        ),
        (
            "var parts: List<Sql> = [sql\"count = 1\"]\n    if a { parts.push(sql\"«cuont» = 2\") }\n    \
             query += sql\" where false\"\n    for part in parts { query += sql\" or ${part}\" }"
                .to_string(),
            Mistake("E0801", "where false or count = 1 or cuont = 2`"),
        ),
        // Loops: with nothing in the List, with one, and with two.
        (
            "query = sql\"insert into items values \"\n    \
             for i, one in names { if i > 0 { query += sql\", \" }\n query += sql\"(${one}, 1)\" }\n    \
             query += sql\" «returning» *\""
                .to_string(),
            Mistake("E0801", "here, the query is `insert into items values returning *`"),
        ),
        (
            "if names.len() == 0 { return Ok([]) }\n    query = sql\"insert into items values \"\n    \
             for i, one in names { if i > 0 { query += sql\", \" }\n query += sql\"(${one}, 1)\" }\n    \
             query += sql\" returning *\""
                .to_string(),
            Nothing,
        ),
        (
            "if names.len() == 0 { return Ok([]) }\n    query = sql\"insert into items values \"\n    \
             for one in names { query += sql\"«(»${one}, 1)\" }\n    query += sql\" returning *\""
                .to_string(),
            Mistake("E0801", "values (${...}, 1)(${...}, 1) returning *`"),
        ),
        // Too many of them, too long, and a part from somebody else.
        (many.trim().to_string(), NotChecked(RUN)),
        (doubled.trim().to_string(), NotChecked(RUN)),
        ("query += more".to_string(), NotChecked(RUN)),
        ("query += same(sql\" where cuont = 1\")".to_string(), NotChecked(RUN)),
        ("if a { query += same(sql\"\") }".to_string(), NotChecked(RUN)),
        // Through a value, it is the same.
        ("let part = same\n    query += part(sql\" where cuont = 1\")".to_string(), NotChecked(RUN)),
    ];
    for (body, says) in tests {
        let end = "    return db.all(query)";
        let written = format!("    {body}\n{end}").replace(['«', '»'], "");
        let source = format!(
            "{start}
fn ask(db: sql.Database, a: Bool, b: Bool, n: Int, name: String, by: By, names: List<String>, more: Sql) -> Result<List<Item>, sql.Error> {{
    var query = sql\"select * from items\"
{written}
}}

fn main() {{
    match sql.memory([sql\"create table items (name text primary key, count int not null) strict\"]) {{
        Ok(_) => print(\"ok\")
        Err(error) => print(error)
    }}
}}
"
        );
        let dir = folder("parts", &[("main.cns", &source)]);
        let started = Instant::now();
        let (exit, out, err) = cns(&dir, &["check", "main.cns"]);
        assert!(started.elapsed() < Duration::from_secs(5), "{body}");
        let first = source
            .lines()
            .position(|line| line.starts_with("    var query"))
            .unwrap()
            + 2;
        let (code, what) = match says {
            Nothing => {
                assert_eq!((exit, out.as_str()), (0, "no errors\n"), "{body}\n{err}");
                continue;
            }
            NotChecked(why) => {
                let line = first + body.lines().count();
                let expected =
                    format!("no errors\nnot checked: 1 of 1 queries\n    {why}: main.cns:{line}\n");
                assert_eq!((exit, out), (0, expected), "{body}\n{err}");
                continue;
            }
            Mistake(code, what) => (code, what),
        };
        let all = shown(&err);
        let [one] = &all[..] else {
            panic!("{body}: {err}")
        };
        assert!(one.text.contains(what), "{body}: {err}");
        assert_eq!(one.code, code, "{body}");
        // Without a mark, it is about the query as a whole.
        let marked = format!("    {body}");
        let place = marked.lines().enumerate().find_map(|(at, line)| {
            let start = line.chars().position(|c| c == '«')?;
            let end = line.chars().position(|c| c == '»')?;
            (end > start + 1).then_some((first + at, start + 1, end - start - 1))
        });
        let query = (
            first + body.lines().count(),
            end.find("query").unwrap() + 1,
            5,
        );
        assert_eq!(
            (one.line, one.column, one.length),
            place.unwrap_or(query),
            "{body}: {err}"
        );
    }
}
