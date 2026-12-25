//! Makes random programs that do the same with SQLite and with another database.
//!
//! Each of them has two versions, which only differ in the words that the databases know.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::common::Random;
use super::queries::{self, composed, escaped};
use super::servers::{Kind, Server, command, folder, in_parallel, printed, run};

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

    /// In SQLite and in the other database.
    fn columns(self, kind: Kind) -> [&'static str; 2] {
        let [sqlite, postgres, mysql] = match self {
            Type::Int => ["int", "bigint", "bigint"],
            Type::Float => ["real", "float8", "double"],
            Type::Bool => ["int", "boolean", "boolean"],
            // This is how long a text can be if it has to be different in each row.
            Type::Text => ["text", "text", "varchar(768)"],
            Type::Date => ["text", "date", "date"],
            Type::Time => ["text", "timestamptz", "datetime(6)"],
            Type::Decimal => ["text", "numeric", "decimal(40, 3)"],
        };
        match kind {
            Kind::Postgres => [sqlite, postgres],
            Kind::Mysql => [sqlite, mysql],
        }
    }
}

/// A query, with values as they are in a program.
type Query = Vec<Part>;

#[derive(Clone)]
enum Part {
    /// For SQLite, and for the other one.
    Sql([String; 2]),
    Source(String),
}

/// `$` in `form` stands for the next one of these.
fn fill(form: &str, with: impl IntoIterator<Item = Query>) -> Query {
    fill_both([form, form], with)
}

/// The same if the databases have different words for it.
fn fill_both(forms: [&str; 2], with: impl IntoIterator<Item = Query>) -> Query {
    let mut with = with.into_iter();
    let mut all = Query::new();
    let [sqlite, other] = forms.map(|form| form.split('$').collect::<Vec<_>>());
    assert_eq!(sqlite.len(), other.len(), "{forms:?}");
    for (i, (sqlite, other)) in sqlite.into_iter().zip(other).enumerate() {
        if i > 0 {
            all.extend(with.next().expect("one for each `$`"));
        }
        all.push(Part::Sql([sqlite, other].map(str::to_string)));
    }
    all
}

fn joined(queries: Vec<Query>) -> Query {
    fill(&vec!["$"; queries.len()].join(", "), queries)
}

/// How MySQL compares texts in the same way as the others. Usually, `a` is the same as `A`.
const EXACT: &str = "(concat($, '') collate utf8mb4_0900_bin)";

/// How MySQL says what SQLite says like this.
fn in_mysql(form: &str) -> String {
    match form {
        "length($)" => "char_length($)".to_string(),
        "($ / 2)" => "($ div 2)".to_string(),
        "($ || $)" => "concat($, $)".to_string(),
        "($ || 'x')" => "concat($, 'x')".to_string(),
        _ => form.to_string(),
    }
}

/// Makes queries that mean the same in SQLite and in the other database.
struct Program {
    kind: Kind,
    random: Random,
    tables: Vec<Vec<Type>>,
    /// The columns in which no value can be twice.
    unique: Vec<Vec<bool>>,
    /// Both versions.
    source: [String; 2],
    count: usize,
}

impl Program {
    /// Fills a form for a value or a condition. With `is_text`, texts are compared in it.
    fn fill(&self, form: &str, is_text: bool, with: impl IntoIterator<Item = Query>) -> Query {
        let other = match self.kind {
            Kind::Postgres => form.to_string(),
            Kind::Mysql if is_text => in_mysql(form).replacen('$', EXACT, 1),
            Kind::Mysql => in_mysql(form),
        };
        fill_both([form, &other], with)
    }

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
            // SQLite forgets the sign of a -0.0.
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
                let column = self.random.pick(&columns);
                return fill(&column, []);
            }
            // MySQL makes a Float out of `null + 1`, but not if the null is from a column.
            return match (self.kind, ty) {
                (Kind::Mysql, Type::Int) => self.some(ty),
                _ => self.value(ty),
            };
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
                match self.kind {
                    Kind::Postgres => ("upper($)", &[Type::Text]),
                    // It also knows letters such as `é`, and SQLite does not.
                    Kind::Mysql => ("($ || 'x')", &[Type::Text]),
                },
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
        self.fill(&form.replace('#', "$"), form == "($ = $)", inner)
    }

    fn condition(&mut self, table: usize, depth: usize) -> Query {
        // As a text, a Decimal has another order.
        let ty = self.random.pick(&TYPES[..6]);
        match self.random.below(if depth == 0 { 6 } else { 9 }) {
            0 | 1 => {
                let form = self.random.pick(&["$ = $", "$ < $", "$ >= $", "$ <> $"]);
                let both = [self.expr(ty, table, 1), self.expr(ty, table, 1)];
                self.fill(form, ty == Type::Text, both)
            }
            // Also finds `null`.
            2 => {
                let form = self.random.pick(&["($ is $)", "($ is not $)"]);
                let both = [self.expr(ty, table, 1), self.value(ty)];
                if ty != Type::Text || self.kind == Kind::Mysql {
                    return self.fill(form, ty == Type::Text, both);
                }
                // If both sides are values and one is `null`, PostgreSQL does not know their type.
                fill(&form.replacen('$', "($ || '')", 1), both)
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
                let both = [self.expr(ty, table, 1), vec![Part::Source(list)]];
                self.fill(form, ty == Type::Text, both)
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
        let order = order.map(|(ty, i)| {
            let other = match (self.kind, ty) {
                (Kind::Postgres, _) => format!("{i} nulls first, "),
                (Kind::Mysql, Type::Text) => {
                    format!("{}, ", EXACT.replace('$', &format!("r{}", i - 1)))
                }
                (Kind::Mysql, _) => format!("{i}, "),
            };
            [format!("{i} nulls first, "), other]
        });
        let order: Vec<[String; 2]> = order.collect();
        let order = [0, 1].map(|which| order.iter().map(|both| &*both[which]).collect::<String>());
        let filter = self.condition(table, 2);
        let limit = match self.random.percent(30) {
            true => vec![Part::Source(self.random.below(5).to_string())],
            false => vec![Part::Source("1000".to_string())],
        };
        let forms =
            order.map(|order| format!("select $ from t{table} where $ order by {order}id limit $"));
        let forms = forms.each_ref().map(String::as_str);
        (fill_both(forms, [columns, filter, limit]), types)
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
                // MySQL has something similar for both, but nothing that is the same.
                let is_postgres = self.kind == Kind::Postgres;
                let end = self.random.pick(&["", "", " on conflict do nothing"]);
                let end = if is_postgres { end } else { "" };
                let gives = self.random.percent(25) && is_postgres;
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
        let (gives, call) = match rows {
            None => ("Int".to_string(), "run"),
            Some(types) => {
                let fields = types.iter().enumerate();
                let fields = fields.map(|(i, ty)| format!("r{i}: Option<{}>", ty.name()));
                let fields = fields.collect::<Vec<_>>().join(", ");
                self.write(&format!("struct R{n}: sql.Row + ToJson {{ {fields} }}\n"));
                match self.random.percent(25) {
                    true => (format!("Option<R{n}>"), "first"),
                    false => (format!("List<R{n}>"), "all"),
                }
            }
        };
        // It is put together in the same way in both versions.
        let mut random = Random(self.random.next());
        let seed = random.0;
        for (which, source) in self.source.iter_mut().enumerate() {
            random.0 = seed;
            let query = composed(&mut random, query, &|_, piece| match piece {
                Part::Sql(both) => both[which].clone(),
                Part::Source(source) => format!("${{{source}}}"),
            });
            writeln!(
                source,
                "fn q{n}(db: sql.{of}) -> Bool {{\n    \
                     let result: Result<{gives}, sql.Error> = db.{call}({query})\n    \
                     return match result {{\n        \
                         Ok(found) => {{\n            print(to_json(found))\n            return true\n        }}\n        \
                         Err(error) => {{\n            print(kind(error))\n            return false\n        }}\n    }}\n}}"
            )
            .unwrap();
        }
        n
    }

    /// Adds something to both versions.
    fn write(&mut self, text: &str) {
        for source in &mut self.source {
            *source += text;
        }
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

    /// Both versions of a program.
    fn random(kind: Kind, seed: u64) -> [String; 2] {
        let mut program = Program {
            kind,
            random: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            tables: Vec::new(),
            unique: Vec::new(),
            source: Default::default(),
            count: 0,
        };
        program.write(
            "fn stops() -> Bool { return true }\n\
            fn date(n: Int) -> Date { return Time.from_unix(0).date().add_days(n * 400) }\n\
            fn time(n: Int) -> Time { return Time.from_unix(0) + Duration.milliseconds(n) }\n\
            fn decimal(text: String) -> Decimal { return match text.parse_decimal() { Some(n) => n, None => to_decimal(0) } }\n",
        );
        for ty in TYPES {
            let name = ty.name();
            program.write(&format!(
                "fn no_{name}() -> Option<{name}> {{ return None }}\n\
                 fn empty_{name}() -> List<{name}> {{ return [] }}\n"
            ));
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
                let mut create = format!("id {} primary key", Type::Int.columns(kind)[which]);
                let mut rest = String::new();
                for (i, (ty, rule)) in columns.iter().zip(&rules).enumerate() {
                    write!(create, ", c{i} {}", ty.columns(kind)[which]).unwrap();
                    // MySQL only knows these for a whole table. Or it reads them, and does nothing.
                    match rule.strip_prefix(" references") {
                        Some(to) => write!(rest, ", foreign key (c{i}) references{to}").unwrap(),
                        None if rule.starts_with(" check") => write!(rest, ",{rule}").unwrap(),
                        None => create += rule,
                    }
                }
                let end = ["strict", ""][which];
                steps.push(format!(
                    "sql\"create table t{table} ({create}{rest}) {end}\""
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
            program.write(&format!(
                "fn b{i}(db: sql.Database) -> Result<Int, sql.Error> {{\n    \
                 let change = db.begin()?\n{all}    {end}\n    return Ok(0)\n}}\n"
            ));
            writeln!(
                main,
                "    match b{i}(db) {{ Ok(_) => {{}}, Err(error) => print(kind(error)) }}"
            )
            .unwrap();
        }
        let [sqlite, other] = steps.map(|steps| steps.join(", "));
        let opens = [
            format!("sql.memory([{sqlite}])"),
            format!("sql.connect(url(\"DATABASE_URL\"), [{other}])"),
        ];
        let mut opens = opens.iter();
        program.source.map(|source| {
            let open = opens.next().unwrap();
            format!(
                "{source}fn work(db: sql.Database) {{\n{main}}}\n\
                 fn main() {{\n    match {open} {{\n        \
                 Ok(db) => work(db)\n        \
                 Err(error) => print(\"cannot open: ${{error}}\")\n    }}\n}}\n"
            )
        })
    }
}

/// Runs programs with SQLite and with this server, and compares what they print.
pub fn check(server: &'static Server) {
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
        let programs = Program::random(server.kind, seed as u64);
        let database = server.database(&format!("random_{seed}"));
        let [sqlite, other] = &programs;
        let with_sqlite = run(&folder(&format!("random_{seed}_sqlite"), sqlite), "");
        let dir = folder(&format!("random_{seed}"), other);
        let with_other = run(&dir, &database.url());
        for (count, kind) in kinds
            .iter()
            .zip(["{", "Exists", "NotAllowed", "Failed", "[]"])
        {
            count.fetch_add(with_sqlite.matches(kind).count(), Ordering::Relaxed);
        }
        // A query can be wrong in two ways, and MySQL looks for them in another order.
        let alike = |text: String| match server.kind {
            Kind::Postgres => text,
            Kind::Mysql => text.replace("NotAllowed", "Exists"),
        };
        let (with_sqlite, with_other) = (alike(with_sqlite), alike(with_other));
        for (i, (sqlite, other)) in with_sqlite.lines().zip(with_other.lines()).enumerate() {
            assert_eq!(sqlite, other, "line {} of {}", i + 1, dir.display());
        }
        assert_eq!(with_sqlite, with_other, "{}", dir.display());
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

/// Finds rows with `is ${...}`, where any of the two can be `null`.
const IS: &str = r#"
fn ids(db: sql.Database, query: Sql) -> String {
    let ids: Result<List<Int>, sql.Error> = db.all(sql"select id from t where ${query} order by id")
    return match ids { Ok(ids) => to_string(to_json(ids)), Err(error) => "${error}" }
}

fn main() {
    let table = sql"create table t (id int primary key, n int, name text)"
    let rows = sql"insert into t values (1, 5, 'a'), (2, null, null), (3, 6, 'b')"
    let opened = match Env.get("DATABASE_URL") {
        Some(url) => sql.connect(url, [table, rows])
        None => sql.memory([sql"${table} strict", rows])
    }
    match opened {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            let numbers: List<Option<Int>> = [Some(5), None, Some(7)]
            for n in numbers {
                print("${ids(db, sql"n is ${n}")} ${ids(db, sql"n is not ${n}")} ${ids(db, sql"not (n IS ${n}) and id > 1")}")
            }
            let names: List<Option<String>> = [Some("a"), None, Some("c")]
            for name in names { print("${ids(db, sql"name is ${name}")} ${ids(db, sql"name is not ${name} or id = 1")}") }
        }
    }
}
"#;

pub fn check_is(server: &'static Server) {
    let dir = folder("is", IS);
    let expected = "[1] [2,3] [2,3]\n[2] [1,3] [3]\n[] [1,2,3] [2,3]\n\
                    [1] [1,2,3]\n[2] [1,3]\n[] [1,2,3]\n";
    assert_eq!(run(&dir, &server.database("is").url()), expected);
    let mut with_sqlite = command(&dir, "");
    with_sqlite.env_remove("DATABASE_URL");
    assert_eq!(printed(with_sqlite.output().unwrap()), expected);
}
