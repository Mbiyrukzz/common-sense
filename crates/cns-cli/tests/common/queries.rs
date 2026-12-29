//! Random programs that ask a database something, and the same in Python.

use std::fmt::Write;

use super::common::Random;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Type {
    Int,
    Float,
    Text,
    Bytes,
}

/// A value on its way to the database.
#[derive(Clone, Debug)]
pub enum Value {
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    Bool(bool),
    Nothing(Type),
}

/// A piece of a query. Quotes and brackets that belong together are in the same one, so a
/// program can put a query together from any of them.
#[derive(Clone, Debug)]
pub enum Piece {
    Text(String),
    Value(Value),
    List(Type, Vec<Value>),
}

type Query = Vec<Piece>;

pub const TEXTS: [&str; 16] = [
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

pub const INTS: [i64; 12] = [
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

pub const FLOATS: [f64; 6] = [0.5, -2.25, 3.0, 0.1, 1234.5, -0.0];

pub fn text(text: impl Into<String>) -> Query {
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
            Type::Bytes => "Bytes",
        }
    }
}

pub struct Program {
    random: Random,
    /// The columns of each table, after the one with its key.
    tables: Vec<Vec<Type>>,
    /// The declarations of the program so far.
    source: String,
    /// Whether the next query has a value that does not fit into its column.
    is_wrong: bool,
    /// How many functions there are that ask the database something.
    pub count: usize,
    /// What Python has to do.
    pub script: Vec<String>,
}

impl Program {
    fn any_type(&mut self) -> Type {
        use Type::*;
        self.random
            .pick(&[Int, Int, Int, Text, Text, Text, Float, Float, Bytes])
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
            Type::Bytes if self.random.percent(50) => Value::Bytes(
                self.random
                    .pick(&[&[], &[0][..], b"a", b"tea", &[255, 0, 254]])
                    .to_vec(),
            ),
            Type::Bytes => {
                let length = self.random.below(20);
                Value::Bytes((0..length).map(|_| self.random.next() as u8).collect())
            }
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
                ("length($)", &[Type::Bytes]),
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
                ("hex($)", &[Type::Bytes]),
            ],
            Type::Bytes => &[
                ("cast($ as blob)", &[Type::Text]),
                ("substr($, 1, 2)", &[Type::Bytes]),
                ("coalesce($, x'00Ff')", &[Type::Bytes]),
                ("nullif($, $)", &[Type::Bytes, Type::Bytes]),
                ("max($, $)", &[Type::Bytes, Type::Bytes]),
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
                        let given = if self.random.percent(3) {
                            Type::Text
                        } else {
                            ty
                        };
                        self.is_wrong |= given != ty;
                        row.push(vec![Piece::Value(self.value(given))]);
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
    pub fn add(&mut self, query: &Query, row: Option<&[Type]>) {
        let n = self.count;
        self.count += 1;
        let source = match std::mem::take(&mut self.is_wrong) {
            true => format!("unseen({})", self.source_of(query)),
            false => self.source_of(query),
        };
        let (sql, params) = for_python(query);
        let only_first = row.is_some() && self.random.percent(25);
        let (func, call, names) = match row {
            None => ("run", "Int".to_string(), Vec::new()),
            Some(types) => {
                // Without all columns, and in another order.
                let mut fields: Vec<usize> = (0..types.len()).collect();
                fields.rotate_left(self.random.below(types.len()));
                fields.truncate(1 + self.random.below(types.len()));
                let ty = if let [ty @ (Type::Int | Type::Float | Type::Text)] = types {
                    format!("Option<{}>", ty.name())
                } else {
                    let list = fields
                        .iter()
                        .map(|&i| format!("r{i}: Option<{}>", types[i].name()));
                    let list = list.collect::<Vec<_>>().join(", ");
                    // Bytes have no form in JSON, so this has to say what it is.
                    let of = |&i: &usize| match types[i] {
                        Type::Bytes => format!("\"r{i}\": numbers(self.r{i})"),
                        _ => format!("\"r{i}\": to_json(self.r{i})"),
                    };
                    let all = fields.iter().map(of).collect::<Vec<_>>().join(", ");
                    let own = match types.contains(&Type::Bytes) {
                        true => format!(
                            "\n fn to_json(self) -> Json {{ return Json.Object([{all}]) }}\n"
                        ),
                        false => String::new(),
                    };
                    writeln!(
                        self.source,
                        "struct R{n}: sql.Row + ToJson {{ {list}{own} }}"
                    )
                    .unwrap();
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
                 let no_String: List<String> = []\n    let no_Bytes: List<Bytes> = []\n    \
                 let result: Result<{call}, sql.Error> = db.{func}({source})\n    \
                 match result {{ Ok(found) => print({shown}), Err(error) => print(error) }}\n}}"
        )
        .unwrap();
        let is_plain = row.is_some_and(|types| types.len() == 1 && types != [Type::Bytes]);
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
    pub fn random(seed: u64, count: usize) -> Program {
        let random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut program = Program {
            random,
            tables: Vec::new(),
            source: String::new(),
            is_wrong: false,
            count: 0,
            script: Vec::new(),
        };
        program.source += "import std/sql\n\n";
        // The compiler does not know the queries that come from here.
        program.source += "fn unseen(query: take Sql) -> Sql { return query }\n";
        program.source += "fn numbers(bytes: Option<Bytes>) -> Json {
    let bytes = match bytes { Some(bytes) => bytes, None => return Json.Null }
    var all: List<Json> = []
    for byte in bytes { all.push(to_json(byte)) }
    return Json.Array(all)
}
";
        for ty in ["Int", "Float", "String", "Bytes"] {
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
                    Type::Bytes => "blob",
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
    pub fn with_main(&self, tasks: usize) -> String {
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
pub fn composed<P>(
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

pub fn escaped(text: &str) -> String {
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
        Value::Bytes(bytes) => {
            let all = bytes.iter().map(|byte| format!("to_uint8({byte})"));
            let all = all.collect::<Vec<_>>().join(", ");
            match bytes.is_empty() {
                true => "\"\".to_bytes()".to_string(),
                false => format!("[{all}].to_bytes()"),
            }
        }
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
            Value::Bytes(bytes) => format!("bytes({bytes:?})"),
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
