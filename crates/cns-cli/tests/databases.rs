//! Runs programs that use databases, all in simulated runs.
//!
//! Random queries have to give what Python gets from its own SQLite. Then there are databases
//! in files: they stay as they are, whatever state they are in, and nothing is left behind.

#[allow(dead_code)]
mod common;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use common::{Random, cns, folder};
use rusqlite::Connection;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Type {
    Int,
    Float,
    Text,
}

/// A value on its way to the database.
#[derive(Clone, Debug)]
enum Value {
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
    Nothing(Type),
}

/// A piece of a query. Quotes and brackets that belong together are in the same one, so a
/// program can put a query together from any of them.
#[derive(Clone, Debug)]
enum Piece {
    Text(String),
    Value(Value),
    List(Type, Vec<Value>),
}

type Query = Vec<Piece>;

const TEXTS: [&str; 16] = [
    "",
    "a",
    "b",
    "tea",
    "TEA",
    "'",
    "''; drop table t0; --",
    "\"",
    "${x} $",
    ":cns1 ? ?1 $1 @a",
    "/* */ -- \\",
    "a\0b",
    "\n\t",
    "ü😀e\u{301}",
    "%_",
    "null",
];

const INTS: [i64; 12] = [
    0,
    1,
    2,
    3,
    4,
    5,
    -1,
    -7,
    100,
    1 << 40,
    i64::MAX,
    i64::MIN + 1,
];

const FLOATS: [f64; 6] = [0.5, -2.25, 3.0, 0.1, 1234.5, -0.0];

fn text(text: impl Into<String>) -> Query {
    vec![Piece::Text(text.into())]
}

fn joined(queries: impl IntoIterator<Item = Query>, between: &str) -> Query {
    let mut all = Query::new();
    for (i, query) in queries.into_iter().enumerate() {
        if i > 0 {
            all.extend(text(between));
        }
        all.extend(query);
    }
    all
}

/// `$` in `form` stands for the next one of these.
fn fill(form: &str, with: impl IntoIterator<Item = Query>) -> Query {
    let mut with = with.into_iter();
    let mut all = Query::new();
    for (i, part) in form.split('$').enumerate() {
        if i > 0 {
            all.extend(with.next().expect("one for each `$`"));
        }
        if !part.is_empty() {
            all.extend(text(part));
        }
    }
    all
}

impl Type {
    fn name(self) -> &'static str {
        match self {
            Type::Int => "Int",
            Type::Float => "Float",
            Type::Text => "String",
        }
    }
}

struct Program {
    random: Random,
    /// The columns of each table, after the one with its key.
    tables: Vec<Vec<Type>>,
    /// The declarations of the program so far.
    source: String,
    /// How many functions there are that ask the database something.
    count: usize,
    /// What Python has to do.
    script: Vec<String>,
}

impl Program {
    fn any_type(&mut self) -> Type {
        self.random
            .pick(&[Type::Int, Type::Int, Type::Text, Type::Text, Type::Float])
    }

    fn value(&mut self, ty: Type) -> Value {
        if self.random.percent(8) {
            return Value::Nothing(ty);
        }
        match ty {
            Type::Int if self.random.percent(10) => Value::Bool(self.random.percent(50)),
            Type::Int if self.random.percent(80) => Value::Int(INTS[self.random.below(8)]),
            Type::Int => Value::Int(self.random.pick(&INTS)),
            Type::Float => Value::Float(self.random.pick(&FLOATS)),
            Type::Text if self.random.percent(15) => {
                let length = self.random.below(30);
                let chars = std::iter::from_fn(|| {
                    let n = (self.random.next() as u32 % 0x11_0000) >> (4 * self.random.below(5));
                    Some(char::from_u32(n).filter(|c| !c.is_control()).unwrap_or('x'))
                });
                Value::Text(chars.take(length).collect())
            }
            Type::Text => Value::Text(self.random.pick(&TEXTS).to_string()),
        }
    }

    /// Something of this type in a query about these tables.
    fn expr(&mut self, ty: Type, tables: &[usize], depth: usize) -> Query {
        let mut columns = Vec::new();
        for &table in tables {
            let of_table = self.tables[table].iter().enumerate();
            let of_table = of_table.filter(|(_, column)| **column == ty);
            columns.extend(of_table.map(|(i, _)| format!("t{table}.c{i}")));
            if ty == Type::Int {
                columns.push(format!("t{table}.id"));
            }
        }
        let simple = depth == 0 || self.random.percent(50);
        if simple && !columns.is_empty() && self.random.percent(65) {
            return text(self.random.pick(&columns));
        }
        if simple {
            return vec![Piece::Value(self.value(ty))];
        }
        let forms: &[(&str, &[Type])] = match ty {
            Type::Int => &[
                ("$ % 1000 + $ % 10", &[Type::Int, Type::Int]),
                ("length($)", &[Type::Text]),
                ("($ / 2)", &[Type::Int]),
                ("coalesce($, $)", &[Type::Int, Type::Int]),
                ("instr($, $)", &[Type::Text, Type::Text]),
                ("($ is null)", &[Type::Float]),
                ("cast($ as int)", &[Type::Float]),
            ],
            Type::Float => &[
                ("($ + 0.5)", &[Type::Float]),
                ("max($, $)", &[Type::Float, Type::Float]),
                ("coalesce($, 1.5)", &[Type::Float]),
            ],
            Type::Text => &[
                ("($ || $)", &[Type::Text, Type::Text]),
                ("upper($)", &[Type::Text]),
                ("substr($, 1, 3)", &[Type::Text]),
                ("replace($, 'a', $)", &[Type::Text, Type::Text]),
                ("coalesce($, 'it''s')", &[Type::Text]),
                ("quote($)", &[Type::Int]),
                ("hex($)", &[Type::Text]),
            ],
        };
        let (form, types) = self.random.pick(forms);
        let inner: Vec<Query> = types
            .iter()
            .map(|&ty| self.expr(ty, tables, depth - 1))
            .collect();
        fill(form, inner)
    }

    fn condition(&mut self, tables: &[usize], depth: usize) -> Query {
        let ty = self.any_type();
        let kind = self.random.below(if depth == 0 { 5 } else { 9 });
        let expr = |program: &mut Self| program.expr(ty, tables, 1);
        match kind {
            0 | 1 => {
                let form = self
                    .random
                    .pick(&["$ = $", "$ < $", "$ >= $", "$ <> $", "$ is $"]);
                fill(form, [expr(self), expr(self)])
            }
            2 => fill("$ is not null", [expr(self)]),
            3 => fill("$ between $ and $", [expr(self), expr(self), expr(self)]),
            4 | 5 => {
                let count = self.random.below(4);
                let values = (0..count).map(|_| self.value(ty)).collect();
                let list = vec![Piece::List(ty, values)];
                let form = self.random.pick(&["$ in $", "$ not in ($)", "$ in ( $ )"]);
                fill(form, [expr(self), list])
            }
            6 => fill("not ($)", [self.condition(tables, depth - 1)]),
            7 => {
                let table = self.random.below(self.tables.len());
                let inner = self.condition(&[table], 0);
                let form = format!("exists (select 1 from t{table} where $)");
                fill(&form, [inner])
            }
            _ => {
                let form = self.random.pick(&["($ and $)", "($ or $)"]);
                let both = [
                    self.condition(tables, depth - 1),
                    self.condition(tables, depth - 1),
                ];
                fill(form, both)
            }
        }
    }

    /// A query with rows, and the types of its columns, which are called `r0` and so on.
    fn select(&mut self) -> (Query, Vec<Type>) {
        let table = self.random.below(self.tables.len());
        let mut tables = vec![table];
        let mut from = text(format!(" from t{table}"));
        if self.random.percent(30) {
            let other = self.random.below(self.tables.len());
            if other != table {
                tables.push(other);
                from.extend(text(format!(" join t{other} on ")));
                let on = self.condition(&tables, 0);
                from.extend(on);
            }
        }
        let filter = self.condition(&tables, 2);
        from.extend(fill(" where $", [filter]));
        let count = 1 + self.random.below(4);
        let types: Vec<Type> = (0..count).map(|_| self.any_type()).collect();
        let is_grouped = self.random.percent(20);
        let columns: Vec<Query> = types.iter().map(|&ty| self.expr(ty, &tables, 2)).collect();
        let columns = columns.into_iter().enumerate().map(|(i, column)| {
            let form = match i {
                0 if is_grouped => "$ as r",
                _ if is_grouped => "max($) as r",
                _ => "$ as r",
            };
            fill(&format!("{form}{i}"), [column])
        });
        let mut query = fill("select $", [joined(columns, ", ")]);
        query.extend(from);
        if is_grouped {
            // The brackets keep it from being the number of a column.
            query.extend(text(" group by r0"));
        }
        let order: Vec<String> = (1..=count).map(|i| i.to_string()).collect();
        query.extend(text(format!(" order by {}", order.join(", "))));
        if self.random.percent(30) {
            let limit = Value::Int(self.random.below(5) as i64);
            query.extend(fill(" limit $", [vec![Piece::Value(limit)]]));
        }
        (query, types)
    }

    /// A query that changes something.
    fn change(&mut self) -> (Query, usize) {
        let table = self.random.below(self.tables.len());
        let columns = self.tables[table].clone();
        let names = (0..columns.len()).map(|i| format!("c{i}"));
        let names = names.collect::<Vec<_>>().join(", ");
        let query = match self.random.below(10) {
            0..=5 => {
                let or = self
                    .random
                    .pick(&["", "", "or ignore ", "or replace ", "or fail "]);
                let count = 1 + self.random.below(3);
                let rows = (0..count).map(|_| {
                    let id = match self.random.percent(30) {
                        true => Value::Nothing(Type::Int),
                        false => Value::Int(self.random.below(40) as i64),
                    };
                    let mut row = vec![vec![Piece::Value(id)]];
                    for &ty in &columns {
                        // Sometimes it does not fit.
                        let ty = if self.random.percent(3) {
                            Type::Text
                        } else {
                            ty
                        };
                        row.push(vec![Piece::Value(self.value(ty))]);
                    }
                    fill("($)", [joined(row, ", ")])
                });
                let rows: Vec<Query> = rows.collect();
                let form = format!("insert {or}into t{table} (id, {names}) values $");
                fill(&form, [joined(rows, ", ")])
            }
            6 | 7 => {
                let column = self.random.below(columns.len());
                let value = self.expr(columns[column], &[table], 2);
                let filter = self.condition(&[table], 1);
                fill(
                    &format!("update t{table} set c{column} = $ where $"),
                    [value, filter],
                )
            }
            8 => {
                let filter = self.condition(&[table], 2);
                fill(
                    &format!("delete from t{table} where $ and id % 3 = 1"),
                    [filter],
                )
            }
            _ => {
                let from = self.random.below(self.tables.len());
                let values: Vec<Query> = columns
                    .iter()
                    .map(|&ty| self.expr(ty, &[from], 1))
                    .collect();
                let form = format!(
                    "insert into t{table} (id, {names}) select id + 50, $ from t{from} order by id"
                );
                fill(&form, [joined(values, ", ")])
            }
        };
        (query, table)
    }

    /// How a program could write this query.
    fn source_of(&mut self, query: &[Piece]) -> String {
        composed(&mut self.random, query, &|random, piece| match piece {
            Piece::Text(text) => escaped(text),
            Piece::Value(value) => format!("${{{}}}", value_source(random, value)),
            Piece::List(ty, values) if values.is_empty() => format!("${{no_{}}}", ty.name()),
            Piece::List(ty, values) => {
                let values = values.iter().map(|value| match value {
                    // All elements have the same type.
                    Value::Nothing(_) => format!("nothing_{}()", ty.name()),
                    value => format!("Some({})", plain_source(value, *ty)),
                });
                let values = values.collect::<Vec<_>>().join(", ");
                format!("${{[{values}]}}")
            }
        })
    }

    /// Adds a function that asks the database this, and the same for Python. `row` is missing
    /// if there are no rows.
    fn add(&mut self, query: &Query, row: Option<&[Type]>) {
        let n = self.count;
        self.count += 1;
        let source = self.source_of(query);
        let (sql, params) = for_python(query);
        let only_first = row.is_some() && self.random.percent(25);
        let (func, call, names) = match row {
            None => ("run", "Int".to_string(), Vec::new()),
            Some(types) => {
                // Without all columns, and in another order.
                let mut fields: Vec<usize> = (0..types.len()).collect();
                fields.rotate_left(self.random.below(types.len()));
                fields.truncate(1 + self.random.below(types.len()));
                let ty = if let [ty] = types {
                    format!("Option<{}>", ty.name())
                } else {
                    let list = fields
                        .iter()
                        .map(|&i| format!("r{i}: Option<{}>", types[i].name()));
                    let list = list.collect::<Vec<_>>().join(", ");
                    writeln!(self.source, "struct R{n}: sql.Row + ToJson {{ {list} }}").unwrap();
                    format!("R{n}")
                };
                let names = fields.iter().map(|i| format!("r{i}")).collect();
                match only_first {
                    true => ("first", format!("Option<{ty}>"), names),
                    false => ("all", format!("List<{ty}>"), names),
                }
            }
        };
        let shown = if row.is_some() {
            "to_json(found)"
        } else {
            "found"
        };
        writeln!(
            self.source,
            "fn q{n}(db: sql.Database) {{\n    \
                 let no_Int: List<Int> = []\n    let no_Float: List<Float> = []\n    \
                 let no_String: List<String> = []\n    \
                 let result: Result<{call}, sql.Error> = db.{func}({source})\n    \
                 match result {{ Ok(found) => print({shown}), Err(error) => print(error) }}\n}}"
        )
        .unwrap();
        let is_plain = row.is_some_and(|types| types.len() == 1);
        let names = names.iter().map(|name: &String| python_text(name));
        let names = names.collect::<Vec<_>>().join(", ");
        self.script.push(format!(
            "({}, [{params}], {}, [{names}], {})",
            python_text(&sql),
            python_text(func),
            if is_plain { "True" } else { "False" }
        ));
    }

    /// A program that does `count` things one after the other, and what Python has to do.
    fn random(seed: u64, count: usize) -> Program {
        let random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut program = Program {
            random,
            tables: Vec::new(),
            source: String::new(),
            count: 0,
            script: Vec::new(),
        };
        program.source += "import std/sql\n\n";
        for ty in ["Int", "Float", "String"] {
            writeln!(
                program.source,
                "fn nothing_{ty}() -> Option<{ty}> {{ return None }}"
            )
            .unwrap();
        }
        let mut steps = Vec::new();
        for table in 0..1 + program.random.below(3) {
            let columns = 1 + program.random.below(4);
            let columns: Vec<Type> = (0..columns).map(|_| program.any_type()).collect();
            let mut create = format!("create table t{table} (id integer primary key");
            for (i, ty) in columns.iter().enumerate() {
                let name = match ty {
                    Type::Int => "int",
                    Type::Float => "real",
                    Type::Text => "text",
                };
                let rule = match (program.random.below(10), ty) {
                    (0 | 1, _) => " unique".to_string(),
                    (2, _) => " not null".to_string(),
                    (3, Type::Int) => format!(" check (c{i} < 100)"),
                    (4 | 5, Type::Int) if table > 0 => {
                        let also = program.random.pick(&["", " on delete cascade"]);
                        format!(" references t{} (id){also}", table - 1)
                    }
                    _ => String::new(),
                };
                write!(create, ", c{i} {name}{rule}").unwrap();
            }
            steps.push(create + ") strict");
            program.tables.push(columns);
        }
        let list: Vec<String> = steps.iter().map(|step| format!("sql\"{step}\"")).collect();
        writeln!(
            program.source,
            "fn tables() -> List<Sql> {{ return [\n{}\n] }}",
            list.join(",\n")
        )
        .unwrap();
        for step in steps {
            let step = python_text(&step);
            program
                .script
                .push(format!("({step}, [], 'step', [], False)"));
        }
        for _ in 0..count {
            if program.random.percent(55) {
                let (query, table) = program.change();
                if program.random.percent(15) {
                    let types = [vec![Type::Int], program.tables[table].clone()].concat();
                    let names = (0..types.len()).map(|i| match i {
                        0 => "id as r0".to_string(),
                        _ => format!("c{} as r{i}", i - 1),
                    });
                    let names = names.collect::<Vec<_>>().join(", ");
                    let returning = text(format!(" returning {names}"));
                    program.add(&joined([query, returning], ""), Some(&types));
                } else {
                    program.add(&query, None);
                }
            } else {
                let (query, types) = program.select();
                program.add(&query, Some(&types));
            }
        }
        program
    }

    /// `main` calls everything in `tasks` tasks.
    fn with_main(&self, tasks: usize) -> String {
        let mut source = self.source.clone();
        for task in 0..tasks {
            writeln!(source, "fn task{task}(db: sql.Database) {{").unwrap();
            for n in (task..self.count).step_by(tasks) {
                writeln!(source, "    q{n}(db)").unwrap();
            }
            source += "}\n";
        }
        source += "fn main() {\n    match sql.memory(tables()) {\n        Ok(db) => { scope {\n";
        for task in 0..tasks {
            writeln!(source, "            let _ = spawn task{task}(db)").unwrap();
        }
        source + "        } }\n        Err(error) => print(error)\n    }\n}\n"
    }
}

/// Puts a query together from its pieces, in one of many ways.
fn composed<P>(
    random: &mut Random,
    pieces: &[P],
    source_of: &dyn Fn(&mut Random, &P) -> String,
) -> String {
    if pieces.len() > 1 && random.percent(15) {
        let (left, right) = pieces.split_at(1 + random.below(pieces.len() - 1));
        let left = composed(random, left, source_of);
        return format!("{left} + {}", composed(random, right, source_of));
    }
    let mut source = "sql\"".to_string();
    let mut rest = pieces;
    while let Some((piece, others)) = rest.split_first() {
        if random.percent(4) {
            let (inner, others) = rest.split_at(1 + random.below(rest.len()));
            write!(source, "${{{}}}", composed(random, inner, source_of)).unwrap();
            rest = others;
            continue;
        }
        source += &source_of(random, piece);
        rest = others;
    }
    source + "\""
}

fn value_source(random: &mut Random, value: &Value) -> String {
    match value {
        Value::Nothing(ty) => format!("nothing_{}()", ty.name()),
        Value::Bool(value) => value.to_string(),
        Value::Int(_) if random.percent(20) => {
            format!("Some({})", plain_source(value, Type::Int))
        }
        value => plain_source(value, Type::Text),
    }
}

fn escaped(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    let text = text.replace('\n', "\\n").replace('\t', "\\t");
    text.replace('\0', "\\0").replace('$', "\\$")
}

fn plain_source(value: &Value, ty: Type) -> String {
    match value {
        Value::Bool(value) if ty == Type::Int => i64::from(*value).to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Int(int) => int.to_string(),
        Value::Float(float) => format!("{float:?}"),
        Value::Text(text) => format!("\"{}\"", escaped(text)),
        Value::Nothing(_) => unreachable!("handled before"),
    }
}

fn python_text(text: &str) -> String {
    let mut quoted = "'".to_string();
    for c in text.chars() {
        write!(quoted, "\\U{:08x}", u32::from(c)).unwrap();
    }
    quoted + "'"
}

/// The text with a `?` for each value, and the values as Python writes them.
fn for_python(query: &Query) -> (String, String) {
    let mut sql = String::new();
    let mut params = String::new();
    let mut add = |value: &Value| {
        params += &match value {
            Value::Int(int) => int.to_string(),
            Value::Float(float) => format!("{float:?}"),
            Value::Bool(true) => "True".to_string(),
            Value::Bool(false) => "False".to_string(),
            Value::Text(text) => python_text(text),
            Value::Nothing(_) => "None".to_string(),
        };
        params += ", ";
    };
    for (i, piece) in query.iter().enumerate() {
        match piece {
            Piece::Text(text) => sql += text,
            Piece::Value(value) => {
                sql += " ? ";
                add(value);
            }
            Piece::List(_, values) => {
                values.iter().for_each(&mut add);
                let marks = vec!["?"; values.len()].join(", ");
                let list = if values.is_empty() {
                    "select 1 where false"
                } else {
                    &marks
                };
                let before = query[..i].last();
                let has_brackets =
                    matches!(before, Some(Piece::Text(text)) if text.trim().ends_with('('));
                sql += &if has_brackets {
                    list.to_string()
                } else {
                    format!("({list})")
                };
            }
        }
    }
    (sql, params)
}

/// Does the same as the programs, one per line, and shows it as they would.
const PYTHON: &str = r#"
import json, sqlite3, sys
if sqlite3.sqlite_version_info < (3, 45, 0): sys.exit()

def shown(value): return json.dumps(value, ensure_ascii=False, separators=(",", ":"))

# JSON has no negative zero.
def plain(value): return value + 0.0 if isinstance(value, float) else value

def ask(db, sql, params, how, names, is_plain):
    cursor = db.execute(sql, params)
    if how == "run": return max(cursor.rowcount, 0)
    if how == "step": return None
    columns = [about[0] for about in cursor.description]
    rows = [[plain(value) for value in row] for row in cursor.fetchall()]
    rows = [row[0] if is_plain else {name: row[columns.index(name)] for name in names} for row in rows]
    if how == "first": return shown(rows[0] if rows else None)
    return shown(rows)

for line in sys.stdin:
    db = sqlite3.connect(":memory:", isolation_level=None)
    db.execute("pragma foreign_keys = on")
    out = []
    for step in eval(line):
        try:
            # If one row is wrong, there is nothing of the others, whatever the query says.
            db.execute("begin")
            result = ask(db, *step)
            db.execute("commit")
            if result is not None: out.append(str(result))
        except sqlite3.Error as error:
            text = str(error)
            is_rule = error.sqlite_errorcode & 255 == 19
            if text.startswith("UNIQUE constraint failed: "):
                out.append("there is already one with the same " + text.split(": ", 1)[1])
            else:
                out.append("this is not allowed: " + text if is_rule else text)
            if db.in_transaction: db.rollback()
    sys.stdout.buffer.write(json.dumps(out).encode() + b"\n")
"#;

/// What Python shows for each script, or nothing if it is not there or too old.
fn python(scripts: &[String]) -> Option<Vec<Vec<String>>> {
    let mut python = Command::new("python3")
        .args(["-I", "-c", PYTHON])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut input = python.stdin.take().unwrap();
    let lines = scripts.join("\n");
    let writer = std::thread::spawn(move || input.write_all(lines.as_bytes()));
    let output = python.wait_with_output().unwrap();
    // It does not read them if it is too old.
    let _ = writer.join().unwrap();
    assert!(output.status.success());
    let out = String::from_utf8(output.stdout).unwrap();
    let lines = out.lines().map(|line| {
        let line = line
            .strip_prefix("[\"")
            .unwrap()
            .strip_suffix("\"]")
            .unwrap();
        line.split("\", \"").map(unescaped).collect()
    });
    let lines: Vec<Vec<String>> = lines.collect();
    (!lines.is_empty()).then_some(lines)
}

/// The text of a string in JSON, in which everything but ASCII is escaped.
fn unescaped(json: &str) -> String {
    let mut units = Vec::new();
    let mut chars = json.chars();
    while let Some(c) = chars.next() {
        let c = match c {
            '\\' => match chars.next().unwrap() {
                'u' => {
                    let digits: String = chars.by_ref().take(4).collect();
                    units.push(u16::from_str_radix(&digits, 16).unwrap());
                    continue;
                }
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\u{8}',
                'f' => '\u{c}',
                other => other,
            },
            c => c,
        };
        units.push(c as u16);
    }
    String::from_utf16(&units).unwrap()
}

#[test]
fn random_queries_give_the_same_as_in_python() {
    const THREADS: u64 = 4;
    let dir = folder("sql-random", &[("x", "")]);
    let run = |thread: u64| {
        let programs = (1..=50).map(|i| Program::random(i * THREADS + thread, 40));
        let programs: Vec<Program> = programs.collect();
        let scripts = programs
            .iter()
            .map(|program| format!("[{}]", program.script.join(", ")));
        let scripts: Vec<String> = scripts.collect();
        let Some(expected) = python(&scripts) else {
            return BTreeMap::new();
        };
        let mut seen = BTreeMap::new();
        for (i, (program, expected)) in programs.iter().zip(&expected).enumerate() {
            let name = format!("{thread}-{i}.cns");
            let source = program.with_main(1);
            std::fs::write(dir.join(&name), &source).unwrap();
            let (code, out, err) = cns(&dir, &["run", "--seed", "1", &name]);
            assert_eq!((code, err.as_str()), (0, ""), "{name}: {out}");
            assert!(expected.len() == program.count, "{name}: {expected:#?}");
            let mut rest = out.as_str();
            for (n, line) in expected.iter().enumerate() {
                let found = rest
                    .strip_prefix(line)
                    .and_then(|rest| rest.strip_prefix('\n'));
                rest = found.unwrap_or_else(|| {
                    let found: String = rest.lines().take(3).collect::<Vec<_>>().join("\n");
                    panic!("{name}: q{n} should give\n{line}\nand not\n{found}")
                });
                let kind = match line.as_str() {
                    "0" => "nothing changed",
                    "[]" | "null" => "no rows",
                    line if line.parse::<u64>().is_ok() => "changed",
                    line if line.starts_with("there is already") => "exists",
                    line if line.starts_with("this is not allowed") => "not allowed",
                    line if line.starts_with(['[', '{', '"']) => "rows",
                    line if line.parse::<f64>().is_ok() => "rows",
                    line => panic!("{name}: q{n} is not a good test: {line}"),
                };
                *seen.entry(kind).or_insert(0) += 1;
            }
            assert_eq!(rest, "");
        }
        seen
    };
    let all: Vec<BTreeMap<&str, usize>> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..THREADS).map(|i| scope.spawn(move || run(i))).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let mut seen = BTreeMap::new();
    for (kind, count) in all.into_iter().flatten() {
        *seen.entry(kind).or_insert(0) += count;
    }
    if seen.is_empty() {
        eprintln!("there is no new Python here, so this is not tested");
        return;
    }
    println!("{seen:?}");
    let least = [
        ("rows", 1200),
        ("no rows", 300),
        ("changed", 1000),
        ("nothing changed", 300),
    ];
    for (kind, least) in least
        .into_iter()
        .chain([("exists", 200), ("not allowed", 200)])
    {
        assert!(seen[kind] > least, "{kind}: {seen:?}");
    }
}

/// Values of each type, as a program writes them and as the database gets them.
fn kinds() -> Vec<(&'static str, Vec<(String, cns_vm::Value)>)> {
    use cns_vm::Value::*;
    let text = |text: &str| text.to_string();
    let strings = TEXTS.map(|text| (format!("\"{}\"", escaped(text)), Text(text.to_string())));
    let ints = INTS.map(|int| (int.to_string(), Int(int)));
    let floats = FLOATS.map(|float| (format!("{float:?}"), Float(float)));
    vec![
        ("Int", ints.to_vec()),
        ("Float", floats.to_vec()),
        (
            "Bool",
            vec![(text("true"), Bool(true)), (text("1 > 2"), Bool(false))],
        ),
        (
            "Decimal",
            vec![
                (text("1.50d"), Decimal(text("1.50"))),
                (text("-2d"), Decimal(text("-2"))),
            ],
        ),
        ("String", strings.to_vec()),
        (
            "Date",
            vec![(text("Date.new(2026, 12, 24)"), Date(text("2026-12-24")))],
        ),
        (
            "Time",
            vec![(
                text("Time.from_unix(5) + Duration.milliseconds(7)"),
                Time(5_007_000),
            )],
        ),
        (
            "Json",
            vec![
                (text("to_json([1, 2])"), Json(text("[1,2]"))),
                (text("Json.Null"), Json(text("null"))),
            ],
        ),
        (
            "Color",
            vec![
                (text("Color.Red"), Text(text("Red"))),
                (text("Color.Green"), Text(text("dark green"))),
            ],
        ),
        (
            "Option<Int>",
            vec![(text("Some(5)"), Int(5)), (text("nothing"), Null)],
        ),
    ]
}

/// Keeps what it is asked.
#[derive(Default)]
struct Recorder(RefCell<Vec<(Vec<String>, Vec<cns_vm::Value>)>>);

impl cns_vm::Databases for Recorder {
    fn open(&self, _: Option<&str>, _: &[&str], _: i64) -> Result<u64, cns_vm::Refused> {
        Ok(0)
    }

    fn begin(&self, _: u64) -> Result<u64, cns_vm::Refused> {
        Ok(0)
    }

    fn commit(&self, _: u64) -> Result<u64, cns_vm::Refused> {
        Ok(0)
    }

    fn fail(&self, _: u64, _: cns_vm::SqlError) {}

    fn count_over(&self) -> u64 {
        0
    }

    fn ask(
        &self,
        _: u64,
        query: &cns_vm::Query,
        _: i64,
    ) -> Result<cns_vm::Answer, cns_vm::Refused> {
        let texts = query.texts.iter().map(|text| text.to_string()).collect();
        self.0.borrow_mut().push((texts, query.values.clone()));
        Ok(cns_vm::Answer::default())
    }

    fn close(&self, _: u64) {}
}

/// Checks the texts and values that go to the database, whatever they mean there.
#[test]
fn queries_are_put_together_right() {
    enum Part {
        Text(&'static str),
        One(usize, usize),
        /// The type, and which of its values.
        List(usize, Vec<usize>),
    }
    let kinds = kinds();
    let words = [
        "a", "in (", ")", " ) ", "(", " ( ", ",", " ", "\n", "'${'", "\"b\"", "()", "é",
    ];
    let (mut with_brackets, mut without) = (0, 0);
    for seed in 1..=30 {
        let mut random = Random(seed * 77_777);
        let mut lines = String::new();
        let mut expected = Vec::new();
        for _ in 0..100 {
            let count = 1 + random.below(8);
            let parts = (0..count).map(|_| match random.below(5) {
                0..=2 => Part::Text(random.pick(&words)),
                3 => {
                    let kind = random.below(kinds.len());
                    Part::One(kind, random.below(kinds[kind].1.len()))
                }
                _ => {
                    let kind = random.below(kinds.len());
                    let count = random.below(4);
                    Part::List(
                        kind,
                        (0..count)
                            .map(|_| random.below(kinds[kind].1.len()))
                            .collect(),
                    )
                }
            });
            let mut parts: Vec<Part> = parts.collect();
            let first = parts.iter().position(|part| matches!(part, Part::List(..)));
            if let Some(first) = first.filter(|_| random.percent(40)) {
                parts.insert(first + 1, Part::Text(random.pick(&[")", " ) "])));
                parts.insert(first, Part::Text(random.pick(&["in (", " ( "])));
            }
            let query = composed(&mut random, &parts, &|_, part| match part {
                Part::Text(text) => escaped(text),
                Part::One(kind, value) => format!("${{{}}}", kinds[*kind].1[*value].0),
                Part::List(kind, values) if values.is_empty() => format!("${{no{kind}}}"),
                Part::List(kind, values) => {
                    let values = values.iter().map(|&value| kinds[*kind].1[value].0.as_str());
                    format!("${{[{}]}}", values.collect::<Vec<_>>().join(", "))
                }
            });
            writeln!(lines, "    let _ = db.run({query})").unwrap();

            // The text of the parts around a List decides about its brackets.
            let around = |parts: &mut dyn Iterator<Item = &Part>, is_before: bool| {
                let texts = parts.map_while(|part| match part {
                    Part::Text(text) => Some(*text),
                    _ => None,
                });
                let mut texts: Vec<&str> = texts.collect();
                if is_before {
                    texts.reverse();
                }
                texts.concat()
            };
            let (mut texts, mut values) = (vec![String::new()], Vec::new());
            for (i, part) in parts.iter().enumerate() {
                let mut add = |text: &str| texts.last_mut().unwrap().push_str(text);
                match part {
                    Part::Text(text) => add(text),
                    Part::One(kind, value) => {
                        values.push(kinds[*kind].1[*value].1.clone());
                        texts.push(String::new());
                    }
                    Part::List(kind, list) => {
                        let before = around(&mut parts[..i].iter().rev(), true);
                        // The brackets of the List before this one do not count.
                        let after = around(&mut parts[i + 1..].iter(), false);
                        let has_some =
                            before.trim().ends_with('(') && after.trim().starts_with(')');
                        if !has_some {
                            add("(");
                        }
                        for (n, value) in list.iter().enumerate() {
                            if n > 0 {
                                texts.last_mut().unwrap().push_str(", ");
                            }
                            values.push(kinds[*kind].1[*value].1.clone());
                            texts.push(String::new());
                        }
                        if list.is_empty() {
                            let value = match &kinds[*kind].1[0].1 {
                                cns_vm::Value::Int(_) => cns_vm::Value::Int(0),
                                cns_vm::Value::Float(_) => cns_vm::Value::Float(0.0),
                                cns_vm::Value::Bool(_) => cns_vm::Value::Bool(false),
                                cns_vm::Value::Decimal(_) => cns_vm::Value::Decimal(String::new()),
                                cns_vm::Value::Date(_) => cns_vm::Value::Date(String::new()),
                                cns_vm::Value::Time(_) => cns_vm::Value::Time(0),
                                cns_vm::Value::Json(_) => cns_vm::Value::Json(String::new()),
                                _ => cns_vm::Value::Text(String::new()),
                            };
                            values.push(cns_vm::Value::Empty(Box::new(value)));
                            texts.push(String::new());
                        }
                        if !has_some {
                            texts.last_mut().unwrap().push(')');
                        }
                        *if has_some {
                            &mut without
                        } else {
                            &mut with_brackets
                        } += 1;
                    }
                }
            }
            expected.push((texts, values));
        }
        let empty = kinds.iter().enumerate();
        let empty = empty.map(|(i, (ty, _))| format!("    let no{i}: List<{ty}> = []\n"));
        let empty: String = empty.collect();
        let source = format!(
            "import std/sql\nenum Color: sql.Row {{ Red, Green as \"dark green\" }}\n\
             fn ask(db: sql.Database) {{\n    let nothing: Option<Int> = None\n{empty}{lines}}}\n\
             fn main() {{ match sql.memory([]) {{ Ok(db) => ask(db), Err(_) => {{ }} }} }}\n"
        );
        let text = |_: usize, path: &str| (path == "main").then(|| source.clone());
        let compiled = common::compile(&[], &text);
        let module = compiled
            .map_err(|diags| format!("{:?}\n{source}", diags[0]))
            .unwrap()
            .module;
        let module = cns_bytecode::verify(module).unwrap();
        let recorder = Rc::new(Recorder::default());
        let host = cns_vm::Host {
            out: &mut std::io::sink(),
            clock: &cns_vm::SimulatedClock::new(0),
            disk: &cns_vm::NoDisk,
            network: &cns_vm::SimulatedNetwork::default(),
            databases: Rc::<Recorder>::clone(&recorder),
            failed: None,
            seed: None,
        };
        cns_vm::run(&module, &cns_vm::Limits::default(), host).unwrap();
        for (found, expected) in recorder.0.borrow().iter().zip(&expected) {
            assert_eq!(found, expected, "seed {seed}");
        }
        assert_eq!(recorder.0.borrow().len(), expected.len());
    }
    assert!(
        with_brackets > 1000 && without > 500,
        "{with_brackets} {without}"
    );
}

/// Four tasks use the same database, and take turns as the seed says.
#[test]
fn the_same_seed_gives_the_same_run() {
    let dir = folder("sql-seeds", &[("x", "")]);
    let mut different = 0;
    for i in 1..=12 {
        let name = format!("{i}.cns");
        let mut program = Program::random(1_000 + i, 24);
        program.add(&text("select random() as r0"), Some(&[Type::Int]));
        program.add(&text("select current_timestamp as r0"), Some(&[Type::Text]));
        std::fs::write(dir.join(&name), program.with_main(4)).unwrap();
        let run = |seed: &str| {
            let (code, out, err) = cns(&dir, &["run", "--seed", seed, &name]);
            assert_eq!((code, err.as_str()), (0, ""), "{name}: {out}");
            out
        };
        let first = run("1");
        assert_eq!(first, run("1"), "{name}");
        different += usize::from(run("2") != first);
        let (code, out, err) = cns(&dir, &["run", "--seeds", "20", &name]);
        let expected = "no seed from 1 to 20 stops the program\n";
        assert_eq!((code, out.as_str(), err.as_str()), (0, expected, ""));
    }
    assert_eq!(different, 12);
}

/// Shows what is in the database, changes it, and shows it again.
const CHANGE: &str = r#"import std/sql

fn sum(db: sql.Database) -> Result<Option<Int>, sql.Error> { return db.first(sql"select sum(n) from t") }

fn work() -> Result<Int, sql.Error> {
    let db = sql.open("a.db", [])?
    match sum(db)? { Some(sum) => print(sum), None => print("nothing") }
    assert(db.run(sql"update t set n = n + 1")? > 0)
    assert(db.run(sql"create table u (a int) strict")? == 0)
    match sum(db)? { Some(sum) => print(sum), None => print("nothing") }
    let _ = db.run(sql"delete from t")?
    let ok: Option<String> = db.first(sql"pragma integrity_check")?
    match ok { Some(ok) => print(ok), None => {} }
    return Ok(0)
}

fn main() {
    match work() { Ok(_) => {}, Err(error) => print(error) }
}
"#;

/// Everything in a folder, with the times of the last changes.
fn everything(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    let entries = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    let files = entries.map(|path| {
        let time = std::fs::metadata(&path).unwrap().modified().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        (path, (bytes, time))
    });
    files.collect()
}

/// A table with the numbers 1 to 1000, of which the sum is 500,500.
const NUMBERS: &str = "create table t (n int, more text) strict;
    insert into t with recursive i(n) as (select 1 union all select n + 1 from i where n < 1000)
        select n, hex(zeroblob(100)) from i;";

/// Runs `CHANGE` in different ways with the database in this folder.
fn nothing_changes(dir: &Path) {
    let before = everything(dir);
    let changed = "This run was simulated, and nothing on the disk has changed. \
                   These files would have:\n  a.db\n";
    for args in [["--seed", "1"], ["--now", "2026-12-24T09:30:00Z"]] {
        let (code, out, err) = cns(dir, &["run", args[0], args[1], "main.cns"]);
        let expected = "500500\n501500\nok\n";
        assert_eq!((code, out.as_str(), err.as_str()), (0, expected, changed));
    }
    let stops = CHANGE.replace("print(sum)", "assert(sum == 500500 || sum == 501500)");
    let stops = stops.replace("return Ok(0)", "return Ok(1 / sql_random(db)?)");
    let stops = stops
        + "fn sql_random(db: sql.Database) -> Result<Int, sql.Error> {
               let found: Option<Int> = db.first(sql\"select abs(random()) % 10\")?
               return Ok(match found { Some(found) => found, None => 0 })
           }";
    // Outside of the folder, to change nothing there.
    let other = dir.with_extension("cns");
    std::fs::write(&other, stops).unwrap();
    // Each seed starts with the same, until one of them stops the program.
    let (code, _, err) = cns(dir, &["run", "--seeds", "500", other.to_str().unwrap()]);
    assert_eq!(code, 3, "{err}");
    assert!(
        err.contains("division by zero") && err.contains("a.db"),
        "{err}"
    );
    assert_eq!(everything(dir), before);
}

fn numbers(name: &str) -> (PathBuf, Connection) {
    let dir = folder(name, &[("main.cns", CHANGE)]);
    let db = Connection::open(dir.join("a.db")).unwrap();
    (dir, db)
}

#[test]
fn a_database_that_nobody_uses_stays_as_it_is() {
    let (dir, db) = numbers("sql-closed");
    db.execute_batch(NUMBERS).unwrap();
    drop(db);
    nothing_changes(&dir);
}

#[test]
fn a_database_that_others_use_stays_as_it_is() {
    let (dir, db) = numbers("sql-open");
    // All of it is still in the other file.
    db.execute_batch("pragma journal_mode = wal; pragma wal_autocheckpoint = 0")
        .unwrap();
    db.execute_batch(NUMBERS).unwrap();
    assert!(std::fs::metadata(dir.join("a.db")).unwrap().len() < 10_000);
    nothing_changes(&dir);
    // Another program sees nothing of what this one has not finished, and does not wait.
    db.execute_batch("begin immediate; update t set n = 0")
        .unwrap();
    nothing_changes(&dir);
    let sum: i64 = db
        .query_row("select sum(n) from t", (), |row| row.get(0))
        .unwrap();
    assert_eq!(sum, 0);
}

/// Copies the files of a database while it is in use, as if the power had failed.
#[test]
fn a_database_after_a_crash_stays_as_it_is() {
    let (dir, db) = numbers("sql-crash");
    db.execute_batch(NUMBERS).unwrap();
    // With so little memory, half of the change is in the file already.
    db.execute_batch("pragma cache_size = 2; begin; update t set n = 0")
        .unwrap();
    let after = dir.with_extension("after");
    let _ = std::fs::remove_dir_all(&after);
    std::fs::create_dir_all(&after).unwrap();
    for name in ["main.cns", "a.db", "a.db-journal"] {
        std::fs::copy(dir.join(name), after.join(name)).unwrap();
    }
    db.execute_batch("rollback").unwrap();
    drop(db);
    let original = std::fs::read(dir.join("a.db")).unwrap();
    assert!(original != std::fs::read(after.join("a.db")).unwrap());
    nothing_changes(&after);
}

/// Copies a database again and again while another program changes it.
#[test]
fn a_copy_is_never_half_of_something() {
    for mode in ["wal", "delete"] {
        let (dir, db) = numbers(&format!("sql-busy-{mode}"));
        db.pragma_update(None, "journal_mode", mode).unwrap();
        db.execute_batch("pragma synchronous = off; pragma wal_autocheckpoint = 5")
            .unwrap();
        db.execute_batch(NUMBERS).unwrap();
        let is_done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                let mut count = 0;
                let db = db;
                while !is_done.load(Ordering::Relaxed) {
                    // The sum stays the same.
                    db.execute_batch(&format!(
                        "begin; update t set n = n - 5 where rowid % 7 = {0};
                         update t set n = n + 5 where rowid % 7 = {0}; commit",
                        count % 7
                    ))
                    .unwrap();
                    count += 1;
                    std::thread::sleep(Duration::from_millis(count % 4));
                }
                count
            });
            let runs = (0..60).map(|_| {
                let (code, out, _) = cns(&dir, &["run", "--seed", "1", "main.cns"]);
                (code, out)
            });
            let runs: Vec<(i32, String)> = runs.collect();
            is_done.store(true, Ordering::Relaxed);
            let count = writer.join().unwrap();
            for run in runs {
                assert_eq!(run, (0, "500500\n501500\nok\n".to_string()), "{mode}");
            }
            assert!(count > 60, "{count}");
        });
    }
}

/// Only new tables have to be strict, not those that a database already had.
#[test]
fn old_tables_stay_as_they_are() {
    const SOURCE: &str = r#"import std/sql

fn work() -> Result<Int, sql.Error> {
    let db = sql.open("a.db", [])?
    print(db.run(sql"create table if not exists old (n)")?)
    print(db.run(sql"insert into old values (${5})")?)
    let found: List<Int> = db.all(sql"select n from old")?
    for n in found { print(n) }
    return db.run(sql"create table if not exists new (n)")
}

fn main() {
    match work() { Ok(_) => print("?"), Err(error) => print(error) }
}
"#;
    let dir = folder("sql-old", &[("main.cns", SOURCE)]);
    let db = Connection::open(dir.join("a.db")).unwrap();
    db.execute_batch("create table old (n)").unwrap();
    drop(db);
    let (code, out, err) = cns(&dir, &["run", "--seed", "1", "main.cns"]);
    assert_eq!(code, 0, "{err}");
    let (values, why) = out.split_at("0\n1\n5\n".len());
    assert_eq!(values, "0\n1\n5\n");
    assert!(why.contains("the table `new` has to be strict"), "{why}");
}

#[test]
fn only_files_that_would_change_are_listed() {
    const SOURCE: &str = r#"import std/sql

fn open(path: String) -> Result<sql.Database, sql.Error> {
    return sql.open(path, [sql"create table t (n int, more text) strict"])
}

fn work() -> Result<Int, sql.Error> {
    // With the same steps, and nothing that changes a row.
    let same = open("same.db")?
    let _ = same.run(sql"update t set n = 5 where n = 5")?
    let _ = same.run(sql"create table if not exists t (n int) strict")?
    let _ = same.run(sql"insert into t values (1, 2, 3)")
    let changed = open("changed.db")?
    let _ = changed.run(sql"insert into t values (1, 'a')")?
    let index = open("index.db")?
    let _ = index.run(sql"create index i on t (n)")?
    // This one has other tables, but not had the step.
    let _ = open("behind.db")?
    let _ = open("new.db")?
    let _ = open("removed.db")?
    let gone = File.remove("removed.db")
    let _ = open("both.db")?
    let gone_too = File.remove("both.db")
    let _ = sql.memory([])?
    match sql.open("steps.db", []) { Ok(_) => print("?"), Err(error) => print(error) }
    match sql.open("text.db", []) { Ok(_) => print("?"), Err(error) => print(error) }
    match File.list(".") { Ok(names) => print(names.join(" ")), Err(error) => print(error) }
    return Ok(0)
}

fn main() {
    match work() { Ok(_) => {}, Err(error) => print(error) }
}
"#;
    let files = [
        ("main.cns", SOURCE),
        ("text.db", "This is only a text, but a long one. "),
    ];
    let dir = folder("sql-changes", &files);
    std::fs::write(dir.join("text.db"), "This is only a text. ".repeat(50)).unwrap();
    for name in ["same", "changed", "index", "removed", "steps"] {
        let db = Connection::open(dir.join(format!("{name}.db"))).unwrap();
        db.execute_batch(
            "create table cns_steps (position integer primary key, step text not null) strict;
             create table t (n int, more text) strict;
             insert into cns_steps values (1, 'create table t (n int, more text) strict')",
        )
        .unwrap();
    }
    let behind = Connection::open(dir.join("behind.db")).unwrap();
    behind.execute_batch("create table other (n)").unwrap();
    drop(behind);
    let before = everything(&dir);
    let (code, out, err) = cns(&dir, &["run", "--seed", "1", "main.cns"]);
    let expected = "this database has had 1 steps, but the program only knows 0, so the program \
                    is too old for it\ncannot open `text.db`: file is not a database\n\
                    behind.db changed.db index.db main.cns new.db same.db steps.db text.db\n";
    assert_eq!((code, out.as_str()), (0, expected), "{err}");
    let expected = "This run was simulated, and nothing on the disk has changed. \
                    These files would have:\n  behind.db\n  changed.db\n  index.db\n  \
                    new.db\n  removed.db (removed)\n";
    assert_eq!(err, expected);
    assert_eq!(everything(&dir), before);
}

/// Runs `cns` with a folder of its own for temporary files.
fn with_temporary(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    let folder = dir.join("temporary");
    let _ = std::fs::create_dir(&folder);
    command.args(args).current_dir(dir).env("TMPDIR", folder);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    command
}

fn left_over(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir.join("temporary")).unwrap();
    let mut paths: Vec<PathBuf> = entries.map(|entry| entry.unwrap().path()).collect();
    paths.sort();
    paths
}

/// A program that never ends by itself, not even if the test fails.
#[cfg(unix)]
struct Endless(std::process::Child);

#[cfg(unix)]
impl Drop for Endless {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// Other systems have other names for the folder.
#[cfg(unix)]
#[test]
fn nothing_is_left_behind() {
    // The transaction is still there at the end.
    let open = "import std/sql\n\
                fn begin(db: Result<sql.Database, sql.Error>) -> Result<sql.Transaction, sql.Error> {\n    \
                return db?.begin()\n}\n\
                fn main() {\n    let a = sql.open(\"a.db\", [])\n    \
                let b = [begin(sql.memory([]))]\n    \
                match begin(sql.memory([])) { Ok(change) => { let _ = change.commit() }, Err(_) => { } }\n    ";
    let files = [
        ("works.cns", format!("{open}\n}}\n")),
        ("stops.cns", format!("{open}assert(false)\n}}\n")),
        ("endless.cns", format!("{open}while true {{ }}\n}}\n")),
        ("none.cns", "fn main() { }\n".to_string()),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(name, text)| (*name, &**text)).collect();
    let dir = folder("sql-left", &files);
    let run = |args: &[&str]| with_temporary(&dir, args).status().unwrap().code();
    assert_eq!(run(&["run", "--seed", "1", "works.cns"]), Some(0));
    assert_eq!(run(&["run", "--seeds", "5", "works.cns"]), Some(0));
    assert_eq!(run(&["run", "--seed", "1", "stops.cns"]), Some(3));
    assert_eq!(run(&["run", "--seeds", "5", "stops.cns"]), Some(3));
    assert_eq!(left_over(&dir), Vec::<PathBuf>::new());

    // While a program runs, others leave its folder alone.
    let start = || {
        let endless = with_temporary(&dir, &["run", "--seed", "1", "endless.cns"]).spawn();
        let mut running = Endless(endless.unwrap());
        let start = Instant::now();
        let is_open = || {
            left_over(&dir)
                .iter()
                .any(|folder| folder.join("0/1.db").exists())
        };
        while !is_open() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{:?}",
                running.0.try_wait()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        running
    };
    let running = start();
    let folders = left_over(&dir);
    assert_eq!(folders.len(), 1);
    // Those that the program can no longer use are already gone. This is the third one.
    let start = Instant::now();
    while folders[0].join("0/3.db").exists() || !folders[0].join("0/1.db").exists() {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
    let about = std::fs::metadata(&folders[0]).unwrap().permissions();
    // Nobody else can look into it.
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&about) & 0o777,
        0o700
    );
    assert_eq!(run(&["run", "--seed", "1", "works.cns"]), Some(0));
    assert_eq!(left_over(&dir), folders);
    // Nobody can stop a program that is killed from leaving something. The next one with a
    // database removes it, but nothing else.
    drop(running);
    std::fs::create_dir(dir.join("temporary/cns-databases-other")).unwrap();
    std::fs::write(dir.join("temporary/cns-databases-other/notes.txt"), "").unwrap();
    assert_eq!(run(&["run", "--seed", "1", "none.cns"]), Some(0));
    assert_eq!(left_over(&dir).len(), 2);
    assert_eq!(run(&["run", "--seed", "1", "works.cns"]), Some(0));
    assert_eq!(left_over(&dir), [dir.join("temporary/cns-databases-other")]);
}

/// Real runs come with a later step.
#[test]
fn a_real_run_says_that_it_cannot() {
    let (dir, _) = numbers("sql-real");
    let (code, out, _) = cns(&dir, &["run", "main.cns"]);
    let expected = "databases only work in simulated runs so far; start the program with `--now` \
                    or `--seed`\n";
    assert_eq!((code, out.as_str()), (0, expected));
}
