//! Compares the queries that a function can put together, as the compiler sees it, with those that it really makes.
//!
//! Random functions run with all combinations of some arguments, and each query that comes out is noted. The compiler
//! has to know all of them, except for what only comes from three or more rounds of a loop. And if it says that a query
//! is certain, some arguments have to lead to it.

#[allow(dead_code)]
mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::io;
use std::rc::Rc;

use cns_sema::queries::{self, Kind, Text};
use cns_vm::{
    Answer, Databases, Host, Limits, NoDisk, NoNetwork, Refused, SimulatedClock, SqlError, Value,
};
use common::{Compiled, Random, compile};

/// What a function can get.
const PARAMS: [(&str, &str); 10] = [
    ("a", "Bool"),
    ("b", "Bool"),
    ("c", "Bool"),
    ("n", "Int"),
    ("name", "Option<String>"),
    ("by", "By"),
    ("text", "String"),
    ("all", "List<String>"),
    ("filter", "Filter"),
    ("order", "Order"),
];

/// The values that it is tried with. They have to lead to every way that there is, so what the functions look at is
/// simple: they compare a String with an empty one and `x`, and an Int with nothing larger than 2.
fn values_for(ty: &str) -> Vec<String> {
    let owned = |all: &[&str]| all.iter().map(|value| value.to_string()).collect();
    let texts: Vec<String> = owned(&["\"\"", "\"x\"", "\"y\""]);
    let ints: Vec<String> = owned(&["-1", "0", "1", "2", "3"]);
    let options = |all: &[String]| {
        let some = all.iter().map(|value| format!("Some({value})"));
        std::iter::once("None".to_string())
            .chain(some)
            .collect::<Vec<_>>()
    };
    match ty {
        "Bool" => owned(&["false", "true"]),
        "Int" => ints,
        "String" => texts,
        "Option<String>" => options(&texts),
        "By" => owned(&["By.Name", "By.Count", "By.Kind"]),
        "Filter" => {
            let some = ["false", "true"].into_iter().flat_map(|a| {
                let all = options(&ints).into_iter();
                all.map(move |only| format!("Filter {{ a: {a}, only: {only} }}"))
            });
            some.collect()
        }
        "Order" => {
            let some = ["false", "true"].into_iter().flat_map(|up| {
                let by = ["Name", "Count", "Kind"].into_iter();
                let all = by.flat_map(|by| ints.iter().map(move |first| (by, first)));
                all.map(move |(by, first)| {
                    format!("Order {{ up: {up}, by: By.{by}, first: {first} }}")
                })
            });
            some.collect()
        }
        "List<String>" => {
            let mut all: Vec<Vec<String>> = vec![Vec::new()];
            let mut start = 0;
            for _ in 0..3 {
                let end = all.len();
                for i in start..end {
                    for text in &texts {
                        all.push([&all[i][..], std::slice::from_ref(text)].concat());
                    }
                }
                start = end;
            }
            all.iter()
                .map(|all| format!("[{}]", all.join(", ")))
                .collect()
        }
        _ => unreachable!("{ty}"),
    }
}

const HELPERS: &str = r#"
enum By { Name, Count, Kind }
struct Filter { a: Bool, only: Option<Int> }
struct Order: Plain { up: Bool, by: By, first: Int }
fn is_big(n: Int) -> Bool { return n > 2 }
fn is_x(text: String) -> Bool { return text == "x" }
fn part(n: Int) -> Sql { return if_big(sql" big", n) }
fn if_big(query: take Sql, n: Int) -> Sql {
    if n > 3 { return query }
    return sql" small"
}
fn more(query: mut Sql) { query += sql" more" }
"#;

/// Writes a function.
struct Writer<'r> {
    random: &'r mut Random,
    /// For the names of variables and the texts of queries.
    next: usize,
    params: Vec<&'static str>,
    /// Those in scope: queries that can change, others, Bools, Ints, Lists of queries, and Strings.
    queries: Vec<String>,
    fixed: Vec<String>,
    flags: Vec<String>,
    counts: Vec<String>,
    lists: Vec<String>,
    texts: Vec<String>,
    /// Ints that do not change.
    positions: Vec<String>,
    loops: usize,
    /// Those that ask something, by their number.
    places: Vec<usize>,
    next_place: &'r mut usize,
}

impl Writer<'_> {
    fn name(&mut self, start: &str) -> String {
        self.next += 1;
        format!("{start}{}", self.next)
    }

    fn has(&self, param: &str) -> bool {
        self.params.contains(&param)
    }

    fn some_query(&mut self) -> String {
        let all = [&self.queries[..], &self.fixed].concat();
        self.random.pick(&all)
    }

    fn some_int(&mut self) -> Option<String> {
        let mut all = [&self.counts[..], &self.positions].concat();
        all.extend(self.has("n").then(|| "n".to_string()));
        (!all.is_empty()).then(|| self.random.pick(&all))
    }

    fn some_text(&mut self) -> Option<String> {
        let mut all = self.texts.clone();
        all.extend(self.has("text").then(|| "text".to_string()));
        (!all.is_empty()).then(|| self.random.pick(&all))
    }

    fn literal(&mut self) -> String {
        let mut text = format!(" t{}", self.name(""));
        for _ in 0..2 {
            let value = match self.random.below(8) {
                0 => self.some_int(),
                1 => self.some_text(),
                2 if self.has("name") => Some("name".to_string()),
                3 if self.has("all") && self.random.percent(30) => Some("all".to_string()),
                _ => None,
            };
            if let Some(value) = value {
                write!(text, " ${{{value}}} +").unwrap();
            }
        }
        format!("sql\"{text}\"")
    }

    /// A query that can have others in it.
    fn query(&mut self) -> String {
        match self.random.below(13) {
            0..6 => self.literal(),
            // In a loop, this would soon be larger than the memory.
            6 if self.loops == 0 => {
                let (first, second) = (self.some_query(), self.name(""));
                format!("sql\"(${{{first}}}) u{second}\"")
            }
            7 if self.loops == 0 => format!("{} + {}", self.literal(), self.some_query()),
            8 if self.has("by") => {
                let [a, b, c] = std::array::from_fn(|_| self.literal());
                match self.random.percent(50) {
                    true => format!("match by {{ Name => {a}, Count => {b}, Kind => {c} }}"),
                    false => format!("match by {{ Count => {a}, _ => {b} }}"),
                }
            }
            9 | 10 => {
                let (first, second) = (self.literal(), self.literal());
                let condition = self.condition(0);
                match self.random.below(4) {
                    0 if self.has("name") => {
                        format!(
                            "if let Some(s) = name {{ {first} + sql\" ${{s}}\" }} else {{ {second} }}"
                        )
                    }
                    1 => {
                        let (other, third) = (self.condition(1), self.literal());
                        format!(
                            "if {condition} {{ {first} }} else if {other} {{ {second} }} else {{ {third} }}"
                        )
                    }
                    2 => format!("match {condition} {{ true => {first}, false => {second} }}"),
                    _ => format!("if {condition} {{ {first} }} else {{ {second} }}"),
                }
            }
            11 => {
                let [a, b, c] = std::array::from_fn(|_| self.literal());
                match (self.some_int(), self.some_text()) {
                    (Some(int), _) if self.random.percent(50) => {
                        format!("match {int} {{ 0 => {a}, 2 => {b}, _ => {c} }}")
                    }
                    (_, Some(text)) => {
                        format!("match {text} {{ \"x\" => {a}, \"\" => {b}, _ => {c} }}")
                    }
                    _ => a,
                }
            }
            _ if self.random.percent(3) && self.has("n") => "part(n)".to_string(),
            _ => self.literal(),
        }
    }

    fn condition(&mut self, depth: usize) -> String {
        if depth < 2 && self.random.percent(25) {
            let (a, b) = (self.condition(depth + 1), self.condition(depth + 1));
            return match self.random.below(5) {
                0 | 1 => format!("({a} && {b})"),
                2 | 3 => format!("({a} || {b})"),
                _ => format!("!{a}"),
            };
        }
        let ints = ["==", "!=", "<", ">", "<=", ">="];
        for _ in 0..20 {
            let found = match self.random.below(14) {
                0..3 => ["a", "b", "c"].map(|name| self.has(name).then_some(name))
                    [self.random.below(3)]
                .map(str::to_string),
                3 if self.has("filter") => Some("filter.a".to_string()),
                4 | 5 if !self.flags.is_empty() => Some(self.random.pick(&self.flags)),
                6 | 7 => self.some_int().map(|int| {
                    let (op, value) = (self.random.pick(&ints), self.random.below(3));
                    format!("({int} {op} {value})")
                }),
                8 if self.has("all") => {
                    let (op, value) = (self.random.pick(&ints), self.random.below(3));
                    Some(format!("(all.len() {op} {value})"))
                }
                9 => self.some_text().map(|text| match self.random.below(3) {
                    0 => format!("({text} == \"x\")"),
                    1 => format!("({text} != \"\")"),
                    _ => format!("is_x({text})"),
                }),
                10 if self.has("by") => Some("(by == By.Name)".to_string()),
                12 if self.has("order") => {
                    let all = ["order.up", "(order.by == By.Name)", "(order.first == 1)"];
                    Some(self.random.pick(&all).to_string())
                }
                13 if self.has("order") => {
                    let (op, up) = (self.random.pick(&ints[..2]), self.random.percent(50));
                    let first = self.random.below(3);
                    Some(format!(
                        "(order {op} Order {{ up: {up}, by: By.Name, first: {first} }})"
                    ))
                }
                11 => self.some_int().map(|int| format!("is_big({int})")),
                _ => None,
            };
            if let Some(found) = found {
                return found;
            }
        }
        "true".to_string()
    }

    /// Several statements, with variables that are gone afterwards.
    fn block(&mut self, depth: usize) -> String {
        let scope = (
            self.queries.len(),
            self.fixed.len(),
            self.flags.len(),
            self.counts.len(),
            self.lists.len(),
            self.texts.len(),
            self.positions.len(),
        );
        let mut out = "{\n".to_string();
        for _ in 0..1 + self.random.below(3) {
            out += &self.statement(depth + 1);
        }
        self.queries.truncate(scope.0);
        self.fixed.truncate(scope.1);
        self.flags.truncate(scope.2);
        self.counts.truncate(scope.3);
        self.lists.truncate(scope.4);
        self.texts.truncate(scope.5);
        self.positions.truncate(scope.6);
        out + "}"
    }

    fn ask(&mut self) -> String {
        *self.next_place += 1;
        self.places.push(*self.next_place);
        let query = match self.random.below(4) {
            0 => {
                let (first, second) = (self.some_query(), self.some_query());
                format!("sql\"${{{first}}} v ${{{second}}}\"")
            }
            1 => format!("{} + {}", self.some_query(), self.literal()),
            _ => self.some_query(),
        };
        format!(
            "    db.run(sql\"place {}\")?\n    db.run({query})?\n",
            self.next_place
        )
    }

    fn body_of_loop(&mut self, depth: usize) -> String {
        self.loops += 1;
        let body = self.block(depth);
        self.loops -= 1;
        body
    }

    fn statement(&mut self, depth: usize) -> String {
        let is_deep = depth >= 4;
        match self.random.below(27) {
            0..6 => {
                let (query, more) = (self.random.pick(&self.queries), self.query());
                format!("    {query} += {more}\n")
            }
            6..10 if !is_deep => {
                let mut out = format!("    if {} {}", self.condition(0), self.block(depth));
                if self.random.percent(20) {
                    write!(out, " else if {} {}", self.condition(0), self.block(depth)).unwrap();
                }
                if self.random.percent(40) {
                    write!(out, " else {}", self.block(depth)).unwrap();
                }
                out + "\n"
            }
            10 if self.has("name") && !is_deep => {
                let some = self.name("s");
                self.texts.push(some.clone());
                let first = self.block(depth);
                self.texts.pop();
                let second = self.block(depth);
                format!("    match name {{ Some({some}) => {first}, None => {second} }}\n")
            }
            11 if self.has("filter") && !is_deep => {
                let some = self.name("s");
                self.positions.push(some.clone());
                let first = self.block(depth);
                self.positions.pop();
                format!("    match filter.only {{ Some({some}) => {first}, None => {{}} }}\n")
            }
            12 => {
                let query = self.query();
                let name = self.name("p");
                self.fixed.push(name.clone());
                format!("    let {name} = {query}\n")
            }
            13 => {
                let condition = self.condition(0);
                if self.flags.is_empty() || self.random.percent(40) {
                    let name = self.name("is");
                    self.flags.push(name.clone());
                    let value =
                        self.random
                            .pick(&["true".to_string(), "false".to_string(), condition]);
                    format!("    var {name} = {value}\n")
                } else {
                    let flag = self.random.pick(&self.flags);
                    let value =
                        self.random
                            .pick(&["true".to_string(), "false".to_string(), condition]);
                    format!("    {flag} = {value}\n")
                }
            }
            14 => {
                if self.counts.is_empty() || self.random.percent(40) {
                    let name = self.name("i");
                    self.counts.push(name.clone());
                    format!("    var {name} = {}\n", self.random.below(3))
                } else {
                    let count = self.random.pick(&self.counts);
                    match self.random.below(3) {
                        0 => format!("    {count} = {}\n", self.random.below(3)),
                        _ => format!("    {count} += 1\n"),
                    }
                }
            }
            15 | 16 if self.has("all") && !is_deep => {
                let (at, item) = (self.name("i"), self.name("x"));
                self.texts.push(item.clone());
                self.positions.push(at.clone());
                let body = self.body_of_loop(depth);
                self.texts.pop();
                self.positions.pop();
                format!("    for {at}, {item} in all {body}\n")
            }
            17 if !is_deep => {
                let at = self.name("i");
                let end = match self.random.percent(50) && self.has("n") {
                    true => "n".to_string(),
                    false => self.random.below(4).to_string(),
                };
                self.positions.push(at.clone());
                let body = self.body_of_loop(depth);
                self.positions.pop();
                format!("    for {at} in 0..{end} {body}\n")
            }
            18 if !is_deep => {
                let at = self.name("i");
                let end = match self.random.percent(50) && self.has("n") {
                    true => "n".to_string(),
                    false => self.random.below(4).to_string(),
                };
                self.positions.push(at.clone());
                let body = self
                    .body_of_loop(depth)
                    .replacen('{', &format!("{{ {at} += 1"), 1);
                self.positions.pop();
                format!("    var {at} = 0\n    while {at} < {end} {body}\n")
            }
            19 => {
                if self.lists.is_empty() || self.random.percent(20) {
                    let name = self.name("l");
                    self.lists.push(name.clone());
                    format!(
                        "    var {name}: List<Sql> = []\n    {name}.push({})\n",
                        self.literal()
                    )
                } else {
                    let list = self.random.pick(&self.lists);
                    format!("    {list}.push({})\n", self.literal())
                }
            }
            20 if !self.lists.is_empty() && !is_deep => {
                let list = self.random.pick(&self.lists);
                let (at, item) = (self.name("i"), self.name("p"));
                let query = self.random.pick(&self.queries);
                let between = self.literal();
                format!(
                    "    for {at}, {item} in {list} {{\n if {at} > 0 {{ {query} += {between} }}\n \
                     {query} += {item}\n }}\n"
                )
            }
            21 if self.loops > 0 => {
                let leave = self.random.pick(&["break", "continue"]);
                format!("    if {} {{ {leave} }}\n", self.condition(0))
            }
            22 => {
                let ask = if self.random.percent(50) {
                    self.ask()
                } else {
                    String::new()
                };
                format!(
                    "    if {} {{\n{ask}    return Ok(0) }}\n",
                    self.condition(0)
                )
            }
            24 if self.has("name") && !is_deep => {
                let some = self.name("s");
                self.texts.push(some.clone());
                let first = self.block(depth);
                self.texts.pop();
                let mut out = format!("    if let Some({some}) = name {first}");
                if self.random.percent(30) {
                    write!(out, " else if {} {}", self.condition(0), self.block(depth)).unwrap();
                }
                if self.random.percent(50) {
                    write!(out, " else {}", self.block(depth)).unwrap();
                }
                out + "\n"
            }
            25 if !is_deep => {
                let (value, first, second) = match (self.some_int(), self.some_text()) {
                    (Some(int), _) if self.random.percent(50) => (int, "1", "2"),
                    (_, Some(text)) => (text, "\"x\"", "\"\""),
                    _ => (self.condition(0), "true", "false"),
                };
                let (a, b) = (self.block(depth), self.block(depth));
                let mut out = format!("    match {value} {{ {first} => {a}, {second} => {b}");
                if first != "true" {
                    write!(out, ", _ => {}", self.block(depth)).unwrap();
                }
                out + " }\n"
            }
            26 => {
                let (condition, name) = (self.condition(0), self.name("i"));
                self.counts.push(name.clone());
                format!("    var {name} = if {condition} {{ 0 }} else {{ 2 }}\n")
            }
            23 if self.random.percent(4) => {
                let query = self.random.pick(&self.queries);
                format!("    more(mut {query})\n")
            }
            _ => self.ask(),
        }
    }
}

/// What a query is for the compiler: the texts and the kinds of values.
type Made = (Vec<String>, Vec<&'static str>);

/// Notes what somebody asks.
#[derive(Default)]
struct Notes {
    /// The place of the next query, and how long the List of this run is.
    next: RefCell<(usize, i64)>,
    /// All queries of each place, with the shortest List that leads there.
    made: RefCell<HashMap<usize, BTreeMap<Made, i64>>>,
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Int(_) => "int",
        Value::Text(_) | Value::Null => "text",
        Value::Empty(inner) => kind_of(inner),
        _ => "other",
    }
}

fn refused() -> Refused {
    SqlError::Failed("not here".to_string()).into()
}

impl Databases for Notes {
    fn open(&self, _: Option<&str>, _: &[&str], _: i64) -> Result<u64, Refused> {
        Ok(1)
    }

    fn connect(&self, _: &str, _: &[&str], _: i64) -> Result<u64, Refused> {
        Err(refused())
    }

    fn ask(&self, _: u64, query: &cns_vm::Query, _: i64) -> Result<Answer, Refused> {
        let mut next = self.next.borrow_mut();
        if let Some(place) = query.texts[0].strip_prefix("place ") {
            next.0 = place.parse().unwrap();
        } else if let (true, [Value::Int(count)]) = (query.texts[0] == "call ", query.values) {
            next.1 = *count;
        } else {
            let texts = query.texts.iter().map(|text| text.to_string()).collect();
            // All values of a List are one for the compiler.
            let made = one_for_each_list(texts, query.values);
            let mut all = self.made.borrow_mut();
            let shortest = all.entry(next.0).or_default().entry(made).or_insert(next.1);
            *shortest = next.1.min(*shortest);
        }
        Ok(Answer::default())
    }

    fn begin(&self, _: u64) -> Result<u64, Refused> {
        Err(refused())
    }

    fn commit(&self, _: u64) -> Result<u64, Refused> {
        Err(refused())
    }

    fn fail(&self, _: u64, _: SqlError) {}

    fn close(&self, _: u64) {}
}

fn one_for_each_list(texts: Vec<String>, values: &[Value]) -> Made {
    let mut made = (vec![texts[0].clone()], Vec::new());
    for (value, text) in values.iter().zip(&texts[1..]) {
        made.1.push(kind_of(value));
        made.0.push(text.clone());
        // Between two of a List, there is only this. There is no comma anywhere else.
        while made.0.len() > 2 && made.0[made.0.len() - 2] == ", " {
            made.1.pop();
            let last = made.0.pop().unwrap();
            made.0.pop();
            made.0.push(last);
        }
    }
    made
}

fn as_made(text: &Text) -> Made {
    let kinds = text.values.iter().map(|kind| match kind {
        Kind::Int(_) => "int",
        Kind::Text => "text",
        _ => "other",
    });
    (text.texts.clone(), kinds.collect())
}

/// Each `t17` in it, which is there once in the program.
fn literals(made: &Made) -> BTreeSet<String> {
    let texts = made
        .0
        .iter()
        .flat_map(|text| text.split([' ', ',', '(', ')']));
    let own =
        texts.filter(|word| word.starts_with(['t', 'u']) && word[1..].parse::<usize>().is_ok());
    own.map(str::to_string).collect()
}

/// The query as it is in the source at these places.
fn written(text: &Text, compiled: &Compiled) -> String {
    let sources = &compiled.tree.sources;
    let mut all = String::new();
    for piece in &text.pieces {
        let source = &sources.files()[sources.index(piece.from)];
        let mut at = 0;
        for (_, letter) in cns_syntax::query_at(source, piece.from) {
            let is_value = letter.is_none();
            if at == piece.at && is_value == piece.is_value {
                all.push(letter.unwrap_or('$'));
            }
            at += usize::from(is_value);
        }
    }
    all
}

/// How often each case was there, and what is wrong with a function.
type Outcome = (BTreeMap<&'static str, usize>, Vec<String>);

fn random_functions_of(seed: u64) -> Outcome {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut source = format!("import std/sql\n{HELPERS}");
    let mut calls = String::new();
    let mut place = 0;
    let mut functions = Vec::new();
    for i in 0..12 {
        let mut params: Vec<usize> = (0..PARAMS.len()).collect();
        while params.len() > 4 {
            params.remove(random.below(params.len()));
        }
        // For a List, there are many.
        if let Some(at) = params.iter().position(|at| PARAMS[*at].0 == "all") {
            params.remove(if at == 0 { 1 } else { 0 });
        }
        let params: Vec<_> = params.into_iter().map(|at| PARAMS[at]).collect();
        let mut writer = Writer {
            random: &mut random,
            next: 0,
            params: params.iter().map(|(name, ..)| *name).collect(),
            queries: vec!["query".to_string()],
            fixed: Vec::new(),
            flags: Vec::new(),
            counts: Vec::new(),
            lists: Vec::new(),
            texts: Vec::new(),
            positions: Vec::new(),
            loops: 0,
            places: Vec::new(),
            next_place: &mut place,
        };
        let mut body = format!("    var query = {}\n", writer.literal());
        for _ in 0..3 + writer.random.below(6) {
            body += &writer.statement(0);
        }
        body += &writer.ask();
        let places = std::mem::take(&mut writer.places);
        let declared = params.iter().map(|(name, ty)| format!(", {name}: {ty}"));
        let declared: String = declared.collect();
        let function = format!(
            "fn f{i}(db: sql.Database{declared}) -> Result<Int, sql.Error> {{\n{body}    return Ok(0)\n}}\n"
        );
        source += &function;
        functions.push((places, function));

        let mut end = String::new();
        for (name, ty) in &params {
            writeln!(calls, "for {name} in [{}] {{", values_for(ty).join(", ")).unwrap();
            end += "} ";
        }
        let count = if params.iter().any(|(name, ..)| *name == "all") {
            "all.len()"
        } else {
            "0"
        };
        let names: String = params
            .iter()
            .map(|(name, ..)| format!(", {name}"))
            .collect();
        writeln!(
            calls,
            "db.run(sql\"call ${{{count}}}\")?\nf{i}(db{names})?\n{end}"
        )
        .unwrap();
    }
    write!(
        source,
        "fn all_of_them(db: sql.Database) -> Result<Int, sql.Error> {{\n{calls}return Ok(0)\n}}\n\
         fn main() {{ match sql.memory([]) {{ Ok(db) => print(match all_of_them(db) {{ Ok(_) => \"ok\", \
         Err(error) => \"${{error}}\" }}), Err(error) => print(error) }} }}\n"
    )
    .unwrap();
    let compiled = compile(&[], &|_, path| (path == "main").then(|| source.clone()));
    let compiled = compiled.unwrap_or_else(|diags| {
        let numbered = source.lines().enumerate();
        let numbered = numbered.map(|(i, line)| format!("{:4} {line}\n", i + 1));
        let sources = &diags[0];
        panic!(
            "seed {seed}: {sources:#?}\n{}",
            numbered.collect::<String>()
        )
    });

    // What it really makes.
    let notes = Rc::new(Notes::default());
    let module = cns_bytecode::verify(compiled.module.clone()).unwrap();
    let mut out = Vec::new();
    let host = Host {
        out: &mut out,
        clock: &SimulatedClock::new(0),
        disk: &NoDisk,
        network: &NoNetwork("there is none"),
        databases: Rc::<Notes>::clone(&notes),
        env: &|_| None,
        args: &[],
        input: &cns_vm::NoInput,
        failed: None,
        seed: None,
    };
    let result = cns_vm::run(&module, &Limits::default(), host);
    let _ = io::Write::flush(&mut out);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "ok\n",
        "seed {seed}: {result:?}"
    );
    let made = notes.made.take();

    // What the compiler says. Before each query, there is one with the number of its place.
    let found = queries::find(&compiled.checked, &compiled.tree, false).queries;
    let mut known: HashMap<usize, Option<Vec<Text>>> = HashMap::new();
    let mut found = found.into_iter();
    while let Some(query) = found.next() {
        let texts = query.texts.unwrap();
        if let Some(place) = texts[0].texts[0].strip_prefix("place ") {
            known.insert(place.parse().unwrap(), found.next().unwrap().texts);
        }
    }
    let mut counts = BTreeMap::new();
    let mut wrong = Vec::new();
    let mut count = |what| *counts.entry(what).or_default() += 1;
    for (places, function) in &functions {
        for place in places {
            let none = BTreeMap::new();
            let made = made.get(place).unwrap_or(&none);
            let Some(texts) = &known[place] else {
                count(if made.is_empty() {
                    "never asked"
                } else {
                    "unknown"
                });
                continue;
            };
            count("known places");
            let all: HashMap<Made, &Text> =
                texts.iter().map(|text| (as_made(text), text)).collect();
            let context = |what: &str| format!("{what}\nseed {seed}, place {place}:\n{function}");
            let known: BTreeSet<String> = all.keys().flat_map(literals).collect();
            // How often such a loop goes round does not depend on the List.
            let has_other_loops = function.contains("in 0..n ") || function.contains(" < n ");
            for (made, length) in made {
                let rounds = if has_other_loops { 5 } else { *length };
                let has_parts = literals(made).is_subset(&known);
                if all.contains_key(made) {
                    count("known");
                } else if rounds >= 3 && has_parts {
                    count("only its parts are known");
                } else if rounds >= 3 {
                    count("not all of its parts are known");
                } else {
                    let what = format!("not known: {made:?}\nknown: {:?}", all.keys());
                    wrong.push(context(&what));
                }
            }
            for (key, text) in &all {
                let letters = written(text, &compiled).replace(['(', ')'], "");
                assert_eq!(
                    letters,
                    text.texts.join("$").replace(['(', ')'], ""),
                    "{}",
                    context("")
                );
                if made.contains_key(key) {
                    count(if text.is_certain {
                        "certain"
                    } else {
                        "in doubt, and there"
                    });
                } else if made.is_empty() {
                    // Such as after `if n > 3 { return }` and `if n <= 3 { return }`.
                    count("nobody gets there");
                } else if text.is_certain {
                    wrong.push(context(&format!(
                        "certain, but not there: {key:?}\n{made:?}"
                    )));
                } else {
                    count("in doubt");
                }
            }
        }
    }
    (counts, wrong)
}

#[test]
fn random_functions() {
    let mut counts = BTreeMap::<&str, usize>::new();
    let mut wrong = Vec::new();
    // To try others: `WAYS="100 150" cargo test --test ways`.
    let range = std::env::var("WAYS").unwrap_or("0 8".to_string());
    let (from, to) = range.split_once(' ').unwrap();
    let (from, to) = (from.parse::<u64>().unwrap(), to.parse::<u64>().unwrap());
    std::thread::scope(|scope| {
        let all = (0..4u64).map(|thread| {
            let seeds = (from..to).map(move |i| 1 + 4 * i + thread);
            scope.spawn(move || seeds.map(random_functions_of).collect::<Vec<_>>())
        });
        let all: Vec<_> = all.collect();
        let all = all.into_iter().flat_map(|one| match one.join() {
            Ok(counts) => counts,
            Err(error) => std::panic::resume_unwind(error),
        });
        for (all, own) in all {
            for (what, count) in all {
                *counts.entry(what).or_default() += count;
            }
            wrong.extend(own);
        }
    });
    // The shortest one is the easiest to understand.
    let shortest = wrong.iter().min_by_key(|text| text.len());
    assert_eq!(
        shortest.map_or("", String::as_str),
        "",
        "{} are wrong",
        wrong.len()
    );
    // Whoever says that nothing is certain is never wrong. So this has to be rare enough.
    let count = |what: &str| counts.get(what).copied().unwrap_or_default();
    let known = count("known");
    assert!(known > 3000, "{counts:?}");
    assert!(count("certain") * 5 > known * 2, "{counts:?}");
    assert!(count("unknown") * 20 < known, "{counts:?}");
}
