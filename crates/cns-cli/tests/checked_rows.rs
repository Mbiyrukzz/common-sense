//! Checks what the compiler says about the rows of a query, see `docs/queries.md`: types, `null`, and values
//! that do not fit into their column.
//!
//! There are random tables, and random rows in them. What the compiler rejects has to go wrong with some of these
//! rows, and the test counts what goes wrong without a word from the compiler.

#[allow(dead_code)]
mod common;
#[path = "common/mistakes.rs"]
mod mistakes;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use common::{Random, cns, folder};
use mistakes::{Shown, shown};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Type {
    Int,
    Float,
    Text,
    Blob,
}

use Type::{Blob, Float, Int, Text};

impl Type {
    fn in_sql(self) -> &'static str {
        match self {
            Int => "int",
            Float => "real",
            Text => "text",
            Blob => "blob",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Int => "Int",
            Float => "Float",
            Text => "String",
            Blob => "Bytes",
        }
    }
}

struct Column {
    name: &'static str,
    ty: Type,
    can_be_null: bool,
}

struct Table {
    name: &'static str,
    /// The first one is the key.
    columns: Vec<Column>,
    /// Which column refers to the key of which table.
    links: Vec<(usize, usize)>,
    /// Views cannot be changed.
    is_view: bool,
}

/// How a query names a table, and which one that is.
type Scope = Vec<(String, usize)>;

struct Writer {
    random: Random,
    tables: Vec<Table>,
    steps: Vec<String>,
}

struct Query {
    text: String,
    /// What comes out of it. Without any, it is a change.
    gives: Vec<Type>,
}

impl Writer {
    fn new(seed: u64) -> Writer {
        let mut writer = Writer {
            random: Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            tables: Vec::new(),
            steps: Vec::new(),
        };
        for name in ["items", "orders", "notes"] {
            writer.table(name);
        }
        for i in 0..writer.random.below(3) {
            let values = writer.row(0);
            let step = format!("insert or ignore into items values ({values})");
            // Only the first table refers to nothing, so this always works.
            writer.steps.push(match i {
                0 if writer.random.percent(50) => continue,
                _ => step,
            });
        }
        if writer.random.percent(60) {
            writer.view();
        }
        writer
    }

    fn table(&mut self, name: &'static str) {
        let mut parts = Vec::new();
        let (key, ty) = self.random.pick(&[
            ("integer primary key", Int),
            ("text primary key", Text),
            ("int not null unique", Int),
        ]);
        parts.push(format!("id {key}"));
        let mut columns = vec![Column {
            name: "id",
            ty,
            can_be_null: false,
        }];
        let mut links = Vec::new();
        // Tables often have columns with the same names.
        let mut names = vec!["a", "b", "count", "name", "price"];
        for i in 1..=2 + self.random.below(3) {
            let name = names.swap_remove(self.random.below(names.len()));
            let mut ty = self
                .random
                .pick(&[Int, Int, Int, Float, Text, Text, Text, Blob]);
            let can_be_null = self.random.percent(50);
            let null = if can_be_null { "" } else { " not null" };
            let parent = self.random.below(self.tables.len() + 1);
            let rule = if parent < self.tables.len() && self.random.percent(50) {
                ty = self.tables[parent].columns[0].ty;
                links.push((i, parent));
                let also = self.random.pick(&["", " on delete cascade"]);
                format!(" references {} (id){also}", self.tables[parent].name)
            } else {
                let rules: &[&str] = match ty {
                    Int => &[
                        "",
                        "",
                        " check (@ >= 0)",
                        " check (@ <> 1)",
                        " check (@ in (1, 2))",
                        " unique",
                    ],
                    Float => &["", "", " check (@ > 0.4)"],
                    Text => &[
                        "",
                        "",
                        " check (@ in ('a', 'b'))",
                        " check (length(@) > 0)",
                        " check (length(@) = 1)",
                        " unique",
                        " default 'c'",
                    ],
                    Blob => &[
                        "",
                        "",
                        " check (length(@) > 0)",
                        " check (length(@) = 1)",
                        " unique",
                    ],
                };
                self.random.pick(rules).replace('@', name)
            };
            parts.push(format!("{name} {}{null}{rule}", ty.in_sql()));
            columns.push(Column {
                name,
                ty,
                can_be_null,
            });
        }
        let nullable: Vec<&str> = columns
            .iter()
            .filter(|column| column.can_be_null)
            .map(|column| column.name)
            .collect();
        if let [a, b, ..] = nullable[..]
            && self.random.percent(30)
        {
            let word = self.random.pick(&["or", "or not"]);
            parts.push(match word {
                "or" => format!("check ({a} is not null or {b} is not null)"),
                _ => format!("check (({a} is null) = ({b} is null))"),
            });
        }
        let step = format!("create table {name} ({}) strict", parts.join(", "));
        self.steps.push(step);
        self.tables.push(Table {
            name,
            columns,
            links,
            is_view: false,
        });
    }

    fn view(&mut self) {
        let of = self.random.below(self.tables.len());
        let table = &self.tables[of];
        let scope = vec![(table.name.to_string(), of)];
        let names = table.columns.iter().map(|column| column.name);
        let names = names.collect::<Vec<_>>().join(", ");
        let columns = table.columns.iter().map(|column| Column { ..*column });
        let columns = columns.collect();
        let name = table.name;
        let filter = self.literals_only(|writer| writer.condition(&scope, 1));
        self.steps.push(format!(
            "create view seen as select {names} from {name} where {filter}"
        ));
        self.tables.push(Table {
            name: "seen",
            columns,
            links: Vec::new(),
            is_view: true,
        });
    }

    /// A step has no `${...}`.
    fn literals_only(&mut self, write: impl Fn(&mut Self) -> String) -> String {
        loop {
            let text = write(self);
            if !text.contains('$') {
                return text;
            }
        }
    }

    fn literal(&mut self, ty: Type) -> &'static str {
        match ty {
            Int => self.random.pick(&["0", "1", "2", "3"]),
            Float => self.random.pick(&["0.5", "1.0", "0.25"]),
            Text => self.random.pick(&["'a'", "'b'", "'c'", "''", "'ab'"]),
            Blob => self.random.pick(&["x'61'", "X'62'", "x''", "x'00ff'"]),
        }
    }

    fn param(&mut self, ty: Type) -> &'static str {
        match ty {
            Int => "${n}",
            Float => "${f}",
            Text => "${t}",
            Blob => "${b}",
        }
    }

    /// The values of a row that somebody adds.
    fn row(&mut self, table: usize) -> String {
        let columns = self.tables[table].columns.iter();
        let columns: Vec<_> = columns
            .map(|column| (column.ty, column.can_be_null))
            .collect();
        let values = columns
            .into_iter()
            .map(|(ty, can_be_null)| match can_be_null {
                true if self.random.percent(35) => "null",
                // The compiler thinks of these as well, for conditions such as `id < 0`.
                _ if ty == Int && self.random.percent(10) => self.random.pick(&["-1", "9"]),
                _ => self.literal(ty),
            });
        values.collect::<Vec<_>>().join(", ")
    }

    fn column(&mut self, ty: Type, scope: &Scope) -> Option<String> {
        let mut all = Vec::new();
        for (name, table) in scope {
            let columns = self.tables[*table].columns.iter();
            let columns = columns.filter(|column| column.ty == ty);
            all.extend(columns.map(|column| format!("{name}.{}", column.name)));
        }
        (!all.is_empty()).then(|| self.random.pick(&all))
    }

    fn any_type(&mut self) -> Type {
        self.random
            .pick(&[Int, Int, Int, Float, Text, Text, Text, Blob])
    }

    fn expr(&mut self, ty: Type, scope: &Scope, depth: usize) -> String {
        if depth == 0 || self.random.percent(55) {
            if self.random.percent(85)
                && let Some(column) = self.column(ty, scope)
            {
                return column;
            }
            return match self.random.percent(50) {
                true => self.param(ty).to_string(),
                false => self.literal(ty).to_string(),
            };
        }
        // `I`, `F` and `T` stand for others of these types, `C` for a condition.
        let forms: &[&str] = match ty {
            Int => &[
                "length(T)",
                "I + 1",
                "coalesce(I, 0)",
                "coalesce(I, I)",
                "nullif(I, 1)",
                "case when C then I else I end",
                "case when C then I end",
                "(T is null)",
                "I / I",
                "max(I, I)",
                "length(B)",
                "(select max(@I) from @)",
                "(select count(*) from @)",
                "(select @I from @ where C order by 1 limit 1)",
            ],
            Float => &[
                "F * 2.0",
                "coalesce(F, 0.5)",
                "round(F)",
                "case when C then F end",
                "(select sum(@F) from @)",
            ],
            Text => &[
                "T || 'x'",
                "upper(T)",
                "coalesce(T, '')",
                "coalesce(T, T)",
                "cast(I as text)",
                "nullif(T, 'a')",
                "substr(T, 1, 1)",
                "case I when 1 then 'a' when 2 then 'b' end",
                "case when C then T else T end",
                "(select min(@T) from @)",
                "hex(B)",
            ],
            Blob => &[
                "cast(T as blob)",
                "coalesce(B, x'00')",
                "coalesce(B, B)",
                "nullif(B, x'61')",
                "case when C then B end",
                "(select max(@B) from @)",
            ],
        };
        let form = self.random.pick(forms);
        self.fill(form, scope, depth - 1)
    }

    /// Writes something in place of the capital letters. With an `@`, it is about another table.
    fn fill(&mut self, form: &str, scope: &Scope, depth: usize) -> String {
        let other = self.random.below(self.tables.len());
        let inner: Scope = vec![("inside".to_string(), other)];
        let mut text = String::new();
        let mut chars = form.chars().peekable();
        while let Some(c) = chars.next() {
            let scope = match c {
                '@' if chars.peek().is_some_and(|c| c.is_uppercase()) => &inner,
                '@' => {
                    write!(text, "{} inside", self.tables[other].name).unwrap();
                    continue;
                }
                _ => scope,
            };
            let c = if c == '@' { chars.next().unwrap() } else { c };
            text += &match c {
                'I' => self.expr(Int, scope, depth),
                'F' => self.expr(Float, scope, depth),
                'T' => self.expr(Text, scope, depth),
                'B' => self.expr(Blob, scope, depth),
                'C' => match form.contains("inside") || form.contains("where C") {
                    true => self.condition(&inner, 0),
                    false => self.condition(scope, 0),
                },
                c => c.to_string(),
            };
        }
        text
    }

    fn condition(&mut self, scope: &Scope, depth: usize) -> String {
        // Nobody compares two values that have nothing to do with the tables.
        let ty = loop {
            let ty = self.any_type();
            if self.column(ty, scope).is_some() {
                break ty;
            }
        };
        let kind = self.random.below(if depth == 0 { 8 } else { 11 });
        let of = |form: &str| {
            form.replace(
                'E',
                match ty {
                    Int => "I",
                    Float => "F",
                    Text => "T",
                    Blob => "B",
                },
            )
        };
        let form = match kind {
            0..=2 => {
                // This is what most conditions look like.
                let column = self
                    .column(ty, scope)
                    .unwrap_or_else(|| self.literal(ty).to_string());
                let value = match self.random.percent(60) {
                    true => self.param(ty),
                    false => self.literal(ty),
                };
                let sign = self.random.pick(&["=", "=", "=", "<", ">=", "<>", "is"]);
                return format!("{column} {sign} {value}");
            }
            3 => "E is not null",
            4 => "E is null",
            5 => "E = E",
            6 => "E < E",
            7 => "E in (E, E)",
            8 => return format!("not ({})", self.condition(scope, depth - 1)),
            _ => {
                let word = self.random.pick(&["and", "and", "or"]);
                let left = self.condition(scope, depth - 1);
                return format!("({left} {word} {})", self.condition(scope, depth - 1));
            }
        };
        self.fill(&of(form), scope, 1)
    }

    fn select(&mut self) -> Query {
        let table = self.random.below(self.tables.len());
        let mut scope: Scope = vec![(self.tables[table].name.to_string(), table)];
        let mut from = format!(" from {}", self.tables[table].name);
        if self.random.percent(40) {
            let kind = self.random.pick(&["join", "left join"]);
            let links = &self.tables[table].links;
            let (on, other) = if !links.is_empty() && self.random.percent(60) {
                let (column, parent) = self.random.pick(links);
                let own = self.tables[table].columns[column].name;
                (
                    Some(format!("other.id = {}.{own}", self.tables[table].name)),
                    parent,
                )
            } else {
                // The other way round: those that refer to this one.
                let children = self.tables.iter().enumerate().flat_map(|(at, child)| {
                    let links = child.links.iter().filter(|(_, parent)| *parent == table);
                    links.map(move |(column, _)| (at, child.columns[*column].name))
                });
                let children: Vec<_> = children.collect();
                match children.is_empty() {
                    true => (None, self.random.below(self.tables.len())),
                    false => {
                        let (at, column) = self.random.pick(&children);
                        (
                            Some(format!("other.{column} = {}.id", self.tables[table].name)),
                            at,
                        )
                    }
                }
            };
            scope.push(("other".to_string(), other));
            let on = on.unwrap_or_else(|| self.condition(&scope, 0));
            write!(from, " {kind} {} other on {on}", self.tables[other].name).unwrap();
        }
        if self.random.percent(60) {
            write!(from, " where {}", self.condition(&scope, 2)).unwrap();
        }
        let count = 1 + self.random.below(3);
        let gives: Vec<Type> = (0..count).map(|_| self.any_type()).collect();
        let is_grouped = self.random.percent(25);
        let has_key = is_grouped && self.random.percent(50);
        let columns = gives.iter().enumerate().map(|(i, &ty)| {
            let form = match ty {
                _ if !is_grouped => return format!("{} as r{i}", self.expr(ty, &scope, 2)),
                _ if has_key && i == 0 => {
                    let key = self.column(ty, &scope);
                    let key = key.unwrap_or_else(|| self.literal(ty).to_string());
                    return format!("{key} as r{i}");
                }
                Int => self.random.pick(&[
                    "sum(I)",
                    "max(I)",
                    "count(*)",
                    "count(T)",
                    "coalesce(max(I), 0)",
                ]),
                Float => self
                    .random
                    .pick(&["avg(I)", "sum(F)", "total(F)", "min(F)"]),
                Text => self
                    .random
                    .pick(&["max(T)", "group_concat(T)", "coalesce(min(T), '')"]),
                Blob => self.random.pick(&["max(B)", "coalesce(min(B), x'')"]),
            };
            format!("{} as r{i}", self.fill(form, &scope, 1))
        });
        let columns = columns.collect::<Vec<_>>().join(", ");
        let mut text = format!("select {columns}{from}");
        if has_key {
            text += " group by r0";
            text += self.random.pick(&["", " having count(*) > 1"]);
        }
        if self.random.percent(20) {
            text +=
                self.random
                    .pick(&[" order by 1 limit 2", " limit ${n}", " limit 2 offset ${n}"]);
        }
        Query { text, gives }
    }

    /// What a program writes into a column. Sometimes it does not fit.
    fn given(&mut self, ty: Type, can_be_null: bool, scope: &Scope) -> String {
        match self.random.below(20) {
            0 | 1 => self.param(Text).to_string(),
            2 if !scope.is_empty() => self.expr(Text, scope, 0),
            3 | 4 if can_be_null => "null".to_string(),
            5..=8 if !scope.is_empty() => self.expr(ty, scope, 1),
            9..=11 => self.literal(ty).to_string(),
            _ => self.param(ty).to_string(),
        }
    }

    fn change(&mut self) -> Query {
        let table = loop {
            let table = self.random.below(self.tables.len());
            if !self.tables[table].is_view {
                break table;
            }
        };
        let name = self.tables[table].name;
        let columns = self.tables[table].columns.iter();
        let columns: Vec<_> = columns
            .map(|column| (column.name, column.ty, column.can_be_null))
            .collect();
        let scope: Scope = vec![(name.to_string(), table)];
        let filter = match self.random.percent(70) {
            true => format!(" where {}", self.condition(&scope, 1)),
            false => String::new(),
        };
        let mut text = match self.random.below(6) {
            0..=2 => {
                // Without a column, it is `null` or what the table says.
                let columns = columns.iter().filter(|_| self.random.percent(90));
                let columns: Vec<_> = columns.copied().collect();
                let names = columns.iter().map(|(name, ..)| *name);
                let names = names.collect::<Vec<_>>().join(", ");
                let or = self.random.pick(&["", "", " or replace", " or ignore"]);
                let nobody = Scope::new();
                let mut values = columns
                    .iter()
                    .map(|&(_, ty, can_be_null)| self.given(ty, can_be_null, &nobody))
                    .collect::<Vec<_>>();
                match columns.is_empty() {
                    true => format!("insert{or} into {name} default values"),
                    false if self.random.percent(15) => {
                        // From the rows that are there already.
                        values.clear();
                        for &(_, ty, can_be_null) in &columns {
                            values.push(self.given(ty, can_be_null, &scope));
                        }
                        let values = values.join(", ");
                        format!(
                            "insert{or} into {name} ({names}) select {values} from {name}{filter}"
                        )
                    }
                    false => format!(
                        "insert{or} into {name} ({names}) values ({})",
                        values.join(", ")
                    ),
                }
            }
            3 | 4 => {
                let (column, ty, can_be_null) = self.random.pick(&columns[1..]);
                let value = self.given(ty, can_be_null, &scope);
                format!("update {name} set {column} = {value}{filter}")
            }
            _ => format!("delete from {name}{filter}"),
        };
        let mut gives = Vec::new();
        if self.random.percent(40) {
            for i in 0..1 + self.random.below(2) {
                let ty = self.any_type();
                let value = match self.column(ty, &vec![(String::new(), table)]) {
                    Some(column) => column.trim_start_matches('.').to_string(),
                    None => self.literal(ty).to_string(),
                };
                text += if i == 0 { " returning " } else { ", " };
                write!(text, "{value} as r{i}").unwrap();
                gives.push(ty);
            }
        }
        Query { text, gives }
    }

    /// What a program makes of the rows, and the types that it needs for that.
    fn row_for(&mut self, i: usize, gives: &[Type], types: &mut String) -> String {
        let field = |random: &mut Random, ty: Type| {
            let ty = match random.percent(6) {
                true => random.pick(&[Int, Float, Text, Blob]),
                false => ty,
            };
            match random.percent(50) {
                true => format!("Option<{}>", ty.name()),
                false => ty.name().to_string(),
            }
        };
        if let [ty] = gives
            && self.random.percent(50)
        {
            return field(&mut self.random, *ty);
        }
        let fields = gives.iter().enumerate();
        let fields = fields.map(|(i, ty)| format!("r{i}: {}", field(&mut self.random, *ty)));
        let fields = fields.collect::<Vec<_>>().join(", ");
        writeln!(types, "struct Row{i}: sql.Row {{ {fields} }}").unwrap();
        format!("Row{i}")
    }
}

/// What the compiler knows is wrong with a query, or what goes wrong with it in a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Wrong {
    Null,
    Type,
    Misfit,
}

fn rejected_for(mistake: &Shown) -> Option<Wrong> {
    let first = mistake.text.lines().next().unwrap();
    match mistake.code.as_str() {
        "E0802" if first.contains(" can be null") => Some(Wrong::Null),
        "E0802" if first.contains(" column ") => Some(Wrong::Type),
        "E0805" => Some(Wrong::Misfit),
        _ => None,
    }
}

const COUNT: usize = 120;

const GIVEN: &str = "n: Int, f: Float, t: String, b: Bytes";

/// Asks everything with some rows, and says what goes wrong.
const RUN: &str = r#"
fn unseen(query: take Sql) -> Sql { return query }

fn state(rows: List<Sql>) -> Result<sql.Database, sql.Error> {
    let db = sql.memory(tables())?
    // Some of them break a rule, and are not there then.
    for row in rows { let _ = db.run(copy(row)) }
    return Ok(db)
}

fn show(i: Int, result: Result<Int, sql.Error>) {
    match result {
        Ok(count) => { if count > 0 { print("${i} ok") } }
        Err(error) => match error {
            Failed(why) => print("${i} ${why}")
            NotAllowed(why) => { if why.starts_with("cannot store") { print("${i} ${why}") } }
            _ => {}
        }
    }
}
"#;

/// A program with many queries, and what is random in it.
struct Program {
    writer: Writer,
    queries: Vec<Query>,
    /// The functions that ask them in a way that the compiler does not know them.
    unknown: Vec<String>,
    /// `tables()`, and the types for the rows.
    rest: String,
}

/// What happened to the queries in a run.
#[derive(Default)]
struct Outcomes {
    failed: BTreeMap<usize, BTreeSet<Wrong>>,
    /// Those that gave a row or changed something at least once.
    has_rows: BTreeSet<usize>,
}

impl Program {
    /// Also gives the text of a program that the compiler can check.
    fn new(seed: u64) -> (Program, String) {
        let mut writer = Writer::new(seed);
        let steps = writer.steps.iter();
        let steps: String = steps
            .map(|step| format!("        sql\"{step}\",\n"))
            .collect();
        let mut types = String::new();
        let mut known = "import std/sql\n".to_string();
        let (mut queries, mut unknown) = (Vec::new(), Vec::new());
        for i in 0..COUNT {
            let query = match writer.random.percent(65) {
                true => writer.select(),
                false => writer.change(),
            };
            let text = &query.text;
            let head = format!("fn q{i}(db: sql.Database, {GIVEN}) -> Result<Int, sql.Error> {{");
            let (call, result) = match query.gives.is_empty() {
                true => ("let count = DB.run(".to_string(), "count"),
                false => {
                    let row = writer.row_for(i, &query.gives, &mut types);
                    (format!("let rows: List<{row}> = DB.all("), "rows.len()")
                }
            };
            // Each has two lines, after the first one of the program.
            let known_call = call.replace("DB", "db");
            writeln!(
                known,
                "{head}\n    {known_call}sql\"{text}\")?; return Ok({result}) }}"
            )
            .unwrap();
            // Nothing of it stays for the next one.
            let call = call.replace("DB", "change");
            unknown.push(format!(
                "{head}\n    let change = db.begin()?\n    if n > 99 {{ change.commit()?; return Ok(0) }}\n    \
                 {call}unseen(sql\"{text}\"))?\n    return Ok({result})\n}}\n"
            ));
            queries.push(query);
        }
        let rest = format!("{types}fn tables() -> List<Sql> {{\n    return [\n{steps}    ]\n}}\n");
        known += "fn main() { match sql.memory(tables()) { Ok(_) => {}, Err(error) => print(error) } }\n";
        known += &rest;
        let program = Program {
            writer,
            queries,
            unknown,
            rest,
        };
        (program, known)
    }

    /// Carries out these queries with some random rows, several times.
    fn run(&mut self, which: &[usize], states: usize, dir: &Path) -> Outcomes {
        let writer = &mut self.writer;
        let (mut rows, mut main) = (String::new(), String::new());
        for i in 0..states {
            writeln!(rows, "fn rows{i}() -> List<Sql> {{\n    return [").unwrap();
            for table in 0..writer.tables.len() {
                if writer.tables[table].is_view {
                    continue;
                }
                for _ in 0..[0, 2, 4, 8, 12, 20][writer.random.below(6)] {
                    let row = writer.row(table);
                    let name = writer.tables[table].name;
                    writeln!(rows, "        sql\"insert into {name} values ({row})\",").unwrap();
                }
            }
            rows += "    ]\n}\n";
            let (n, f, t, b) = (
                writer.random.below(4),
                writer.random.pick(&["0.5", "1.0", "0.25"]),
                writer.random.pick(&["a", "b", "c", "", "ab"]),
                writer.random.pick(&["a", "b", "", "\\0"]),
            );
            writeln!(
                main,
                "    all(state(rows{i}())?, {n}, {f}, \"{t}\", \"{b}\".to_bytes())"
            )
            .unwrap();
        }
        let functions: String = which.iter().map(|&i| self.unknown[i].as_str()).collect();
        let calls = which
            .iter()
            .map(|i| format!("    show({i}, q{i}(db, n, f, t, b))\n"));
        let calls: String = calls.collect();
        let source = format!(
            "import std/sql\n{}{RUN}{functions}{rows}fn all(db: sql.Database, {GIVEN}) {{\n{calls}}}\n\
             fn work() -> Result<Int, sql.Error> {{\n{main}    return Ok(0)\n}}\n\
             fn main() {{ match work() {{ Ok(_) => {{}}, Err(error) => print(error) }} }}\n",
            self.rest
        );
        std::fs::write(dir.join("unknown.cns"), source).unwrap();
        let (code, out, err) = cns(dir, &["run", "--seed", "1", "unknown.cns"]);
        assert_eq!((code, err.as_str()), (0, ""), "{}: {out}", dir.display());
        let mut outcomes = Outcomes::default();
        for line in out.lines() {
            let (i, why) = line.split_once(' ').unwrap();
            let i: usize = i.parse().unwrap();
            let what = match why {
                "ok" => {
                    outcomes.has_rows.insert(i);
                    continue;
                }
                why if why.ends_with(", found null") => Wrong::Null,
                why if why.contains("expected ") => Wrong::Type,
                why if why.starts_with("cannot store TEXT ") => Wrong::Misfit,
                "datatype mismatch" => Wrong::Misfit,
                // Whether a number with a point fits depends on the number.
                why if why.starts_with("cannot store REAL ") => continue,
                why => panic!("{}, {i}: {why}\n{}", dir.display(), self.queries[i].text),
            };
            outcomes.failed.entry(i).or_default().insert(what);
        }
        outcomes
    }
}

/// Whether `null` can come from what the values are, as in `case kind when 'a' then 1 end`. The program can know that
/// there are no others, so the compiler says nothing.
fn depends_on_values(query: &str) -> bool {
    ["nullif(", "case ", " / "]
        .iter()
        .any(|part| query.contains(part))
}

fn random_rows_of(seed: u64) -> BTreeMap<String, usize> {
    let (mut program, known) = Program::new(seed);
    let dir = folder(&format!("rows-{seed}"), &[("known.cns", &known)]);
    let (code, out, err) = cns(&dir, &["check", "known.cns"]);
    assert!(code == 1 && out.is_empty(), "seed {seed}: {out}{err}");
    let mut rejected = BTreeMap::new();
    for mistake in shown(&err) {
        let i = (mistake.line - 2) / 2;
        let why = rejected_for(&mistake);
        let why = why.unwrap_or_else(|| panic!("seed {seed}, {}", mistake.text));
        assert!(rejected.insert(i, (why, mistake)).is_none());
    }
    let all: Vec<usize> = (0..COUNT).collect();
    let mut outcomes = program.run(&all, 60, &dir);
    // Some need rows that are rare.
    let is_unseen = |outcomes: &Outcomes, i: &usize| {
        let failed = outcomes.failed.get(i);
        !failed.is_some_and(|failed| failed.contains(&rejected[i].0))
    };
    let unseen = rejected.keys().copied().filter(|i| is_unseen(&outcomes, i));
    let unseen: Vec<usize> = unseen.collect();
    if !unseen.is_empty() {
        let more = program.run(&unseen, 600, &dir);
        for (i, failed) in more.failed {
            outcomes.failed.entry(i).or_default().extend(failed);
        }
        outcomes.has_rows.extend(more.has_rows);
    }

    // Whether the field that a mistake is about can be `null`.
    let can_be_null = |i: usize, mistake: &Shown| {
        let start = format!("struct Row{i}: ");
        let row = known.lines().find(|line| line.starts_with(&start));
        let column = mistake.text.split('`').nth(1);
        column.is_some_and(|column| row.unwrap().contains(&format!("{column}: Option<")))
    };
    let mut counts = BTreeMap::<String, usize>::new();
    for (i, query) in program.queries.iter().enumerate() {
        let text = &query.text;
        let failed = outcomes.failed.get(&i);
        let what = match rejected.get(&i) {
            Some((why, _)) if !is_unseen(&outcomes, &i) => format!("{why:?}"),
            // Its type is wrong, but it gives no rows.
            Some((Wrong::Type, _)) if !outcomes.has_rows.contains(&i) => {
                "Type without rows".to_string()
            }
            // The same, but all rows have `null` there.
            Some((Wrong::Type, mistake)) if can_be_null(i, mistake) => {
                "Type without values".to_string()
            }
            Some((_, mistake)) => {
                let steps = program.writer.steps.join("\n");
                println!(
                    "a wrong alarm with seed {seed}, {i}: {text}\n{steps}\n{}seen: {failed:?}",
                    mistake.text
                );
                "a wrong alarm".to_string()
            }
            None if failed.is_none() => "right".to_string(),
            None if depends_on_values(text) => "depends on values".to_string(),
            None => {
                println!("missed with seed {seed}, {i}: {failed:?}: {text}");
                "missed".to_string()
            }
        };
        *counts.entry(what).or_default() += 1;
    }
    counts
}

#[test]
fn random_rows() {
    let mut counts = BTreeMap::<String, usize>::new();
    std::thread::scope(|scope| {
        let all = (0..4u64).map(|thread| {
            let seeds = (1..=4).map(move |i| 4 * i + thread);
            scope.spawn(move || seeds.map(random_rows_of).collect::<Vec<_>>())
        });
        let all: Vec<_> = all.collect();
        let all = all.into_iter().flat_map(|one| one.join().unwrap());
        for (what, count) in all.flatten() {
            *counts.entry(what).or_default() += count;
        }
    });
    println!("{counts:?}");
    assert!(!counts.contains_key("a wrong alarm"));
    // It is rare that only `null` is there.
    assert!(
        !counts
            .get("Type without values")
            .is_some_and(|count| *count > 5)
    );
    let found = ["Null", "Type", "Misfit"].map(|what| counts[what]);
    assert!(found.iter().all(|count| *count > 40), "{found:?}");
    // Nearly all of these compare things that nobody would.
    let found: usize = found.iter().sum();
    assert!(counts["missed"] * 10 < found && counts["right"] > found);
}

/// Each try goes through the rows that the steps have made, and there are many tries.
#[test]
fn steps_that_fill_the_tables() {
    let check = |count: usize| {
        let numbers = |end: usize| {
            format!(
                "with recursive n(i) as (select 1 union all select i + 1 from n where i < {end})"
            )
        };
        let (kinds, items) = (numbers(50), numbers(count));
        let queries = (0..20).map(|i| {
            format!(
                "fn q{i}(db: sql.Database, name: String) -> Result<List<Kind>, sql.Error> {{
    return db.all(sql\"select k.name, k.note, sum(i.count) as total from kinds k join items i on i.kind = k.id \
                 where i.name <> ${{name}} and i.count > {i} group by k.id order by total\")
}}
"
            )
        });
        let source = format!(
            "import std/sql
struct Kind: sql.Row {{ name: String, note: String, total: Int }}
fn main() {{ match sql.memory(steps()) {{ Ok(_) => print(\"ok\"), Err(error) => print(error) }} }}
fn steps() -> List<Sql> {{
    return [
        sql\"create table kinds (id integer primary key, name text not null, note text) strict\",
        sql\"create table items (kind int not null references kinds, name text not null, count int not null) strict\",
        sql\"insert into kinds {kinds} select i, 'k' || i, null from n\",
        sql\"insert into items {items} select 1 + i % 50, 'i' || i, i from n\",
    ]
}}
{}",
            queries.collect::<String>()
        );
        let dir = folder(&format!("filled-{count}"), &[("main.cns", &source)]);
        let start = Instant::now();
        let (_, _, err) = cns(&dir, &["check", "main.cns"]);
        let time = start.elapsed();
        assert!(time < Duration::from_secs(20), "{count}: {time:?}");
        let all = shown(&err);
        let found = all
            .iter()
            .filter(|mistake| mistake.text.contains("`note` can be null here"));
        assert_eq!(found.count(), all.len(), "{err}");
        all.len()
    };
    assert_eq!([100, 1000].map(check), [20, 20]);
    // Here, it says only what it knows without a try.
    check(20_000);
}
