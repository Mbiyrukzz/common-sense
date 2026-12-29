//! Looks at the text of a query for what has to be in the tables, so that it finds something.

use std::collections::{HashMap, HashSet};

use cns_vm::Value;

use crate::rows::{Row, Schema, Table, is_same_name};
use crate::trying::Example;

/// Picks other values in later rounds. It always picks the same ones.
pub struct Varied {
    state: u64,
    is_on: bool,
}

impl Varied {
    pub fn new(round: usize, what: usize) -> Varied {
        Varied {
            state: (round as u64) << 32 ^ what as u64,
            // The second round only has more rows.
            is_on: round > 1,
        }
    }

    fn below(&mut self, count: usize) -> usize {
        // This is `splitmix64`, for which any start is as good as the others.
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut n = self.state;
        n = (n ^ n >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        n = (n ^ n >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((n ^ n >> 31) % count as u64) as usize
    }

    pub fn is_another(&mut self) -> bool {
        self.is_on && self.below(2) == 0
    }

    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> Option<&'a T> {
        match from.len() {
            0 => None,
            count => from.get(self.below(count)),
        }
    }
}

/// What should be in the columns, so that a query finds something, and the values for it.
#[derive(Clone)]
pub struct Hints {
    /// By the names of the columns in small letters.
    columns: HashMap<String, Value>,
    /// What an `insert` adds to its table, in the same way. The rows that are there already should not be so
    /// different, and there has to be something that they refer to.
    added: HashMap<String, Value>,
    /// The table of this `insert`.
    adds_to: Option<String>,
    /// One for each `${...}`.
    values: Vec<Value>,
    /// Which of these have to stay as they are.
    fixed: HashSet<usize>,
    /// The columns that a `${...}` is compared with.
    compared: Vec<(usize, String, Is)>,
    /// Everything that is written in the query, and what is next to it.
    pub all: Vec<Value>,
}

/// How a column is compared with a value.
#[derive(Clone, Copy, PartialEq)]
enum Is {
    Equal,
    More,
    Less,
    /// Not equal.
    Other,
}

impl Hints {
    /// This only looks at what is next to each other, such as `name = ${name}`. If it is wrong, less is found.
    pub fn new(texts: &[&str], examples: &[Example], schema: &Schema) -> Hints {
        let of_query = tokens(texts);
        let mut hints = Hints {
            columns: HashMap::new(),
            added: HashMap::new(),
            adds_to: None,
            fixed: HashSet::new(),
            compared: Vec::new(),
            all: vec![Value::Int(0), Value::Int(1), Value::Int(2)],
            values: examples
                .iter()
                .map(|example| example.equal.clone())
                .collect(),
        };
        let mut same = Vec::new();
        hints.read_insert(&of_query, schema, examples);
        hints.read(&of_query, examples, &mut same);
        // A view has conditions of its own.
        let mut next = vec![of_query];
        let mut known = HashSet::new();
        while let Some(tokens) = next.pop() {
            let is_in = |name: &str| tokens.iter().any(|token| token.word() == Some(name));
            for (name, sql) in &schema.views {
                if is_in(name) && known.insert(name) {
                    let of_view = self::tokens(&[sql]);
                    hints.read(&of_view, &[], &mut same);
                    next.push(of_view);
                }
            }
        }
        for (a, b) in same.iter().chain(&same) {
            for (from, to) in [(a, b), (b, a)] {
                if let Some(value) = hints.columns.get(from).cloned() {
                    hints.columns.entry(to.clone()).or_insert(value);
                }
            }
        }
        hints
    }

    /// `insert into items (name) values (${name})` says which column a value is for by its position.
    fn read_insert(&mut self, tokens: &[Token], schema: &Schema, examples: &[Example]) {
        let mut tokens = tokens
            .iter()
            .skip_while(|token| token.word() != Some("into"));
        let Some(table) = tokens.nth(1).and_then(Token::word) else {
            return;
        };
        let columns = tokens.by_ref().map_while(|token| match token {
            Token::Name(name) if name == "values" => None,
            token => Some(token.word()),
        });
        let mut columns: Vec<&str> = columns.flatten().collect();
        if columns.is_empty()
            && let Some(table) = schema
                .tables
                .iter()
                .find(|own| is_same_name(&own.name, table))
        {
            columns = table
                .columns
                .iter()
                .map(|column| column.name.as_str())
                .collect();
        }
        let tokens: Vec<&Token> = tokens.collect();
        for (i, column) in columns.iter().enumerate() {
            // Only for simple values, which have a comma after each.
            let Some(value) = tokens.get(1 + 2 * i) else {
                return;
            };
            let is_end =
                |at: usize, symbol: &str| tokens.get(at).is_some_and(|token| token.is(symbol));
            if !is_end(2 * i, if i == 0 { "(" } else { "," }) {
                return;
            }
            self.add(&column.to_lowercase(), value, Is::Equal, examples);
        }
        // So far, only these are known.
        self.added = std::mem::take(&mut self.columns);
        self.adds_to = Some(table.to_string());
    }

    fn read(&mut self, tokens: &[Token], examples: &[Example], same: &mut Vec<(String, String)>) {
        let hints = self;
        for (i, token) in tokens.iter().enumerate() {
            let before = i.checked_sub(1).and_then(|before| tokens[before].word());
            let after = tokens.get(i + 1);
            if let Token::Param(at) = token
                && (before == Some("offset")
                    || before == Some("limit") && after.is_some_and(|after| after.is(",")))
            {
                hints.values[*at] = Value::Int(0);
                hints.fixed.insert(*at);
            }
            match token {
                Token::Param(at) => {
                    let Example {
                        equal, less, more, ..
                    } = &examples[*at];
                    hints.all.extend([equal, less, more].map(Value::clone));
                }
                Token::Value(Value::Int(int)) => {
                    let all = [-1, 0, 1].map(|by| Value::Int(int.saturating_add(by)));
                    hints.all.extend(all);
                }
                Token::Value(value) => hints.all.push(value.clone()),
                _ => {}
            }
            let Token::Name(column) = token else { continue };
            if after.and_then(Token::word) == Some("when")
                && let Some(value) = tokens.get(i + 2)
            {
                hints.add(column, value, Is::Equal, examples);
            }
            let Some((is, length)) = compared(&tokens[i + 1..]) else {
                // As in `5 < count`, with nothing else behind it.
                if let Some((value, is)) = before_column(&tokens[..i]) {
                    hints.add(column, value, is, examples);
                }
                continue;
            };
            match tokens.get(i + 1 + length) {
                Some(Token::Name(other)) if other == "null" => {
                    if is == Is::Equal {
                        hints.columns.entry(column.clone()).or_insert(Value::Null);
                    }
                }
                Some(Token::Name(other)) if is == Is::Equal => {
                    // The first one can be the table.
                    let is_table = tokens.get(i + 2 + length).is_some_and(|next| next.is("."));
                    let other = match (is_table, tokens.get(i + 3 + length)) {
                        (true, Some(Token::Name(other))) => other,
                        _ => other,
                    };
                    same.push((column.clone(), other.clone()));
                }
                Some(value) => hints.add(column, value, is, examples),
                None => {}
            }
        }
    }

    /// The same with other values for the `${...}`.
    pub fn varied(&self, round: usize, examples: &[Example]) -> Hints {
        let mut hints = self.clone();
        let mut varied = Varied::new(round, usize::MAX);
        for (at, example) in examples.iter().enumerate() {
            if self.fixed.contains(&at) || !varied.is_another() {
                continue;
            }
            let Example {
                equal, less, more, ..
            } = example;
            let kind = std::mem::discriminant(equal);
            let others = self.all.iter();
            let mut all: Vec<&Value> = vec![equal, less, more];
            all.extend(others.filter(|value| std::mem::discriminant(*value) == kind));
            if let Some(value) = varied.pick(&all) {
                hints.values[at] = (*value).clone();
                hints.fixed.insert(at);
            }
        }
        hints
    }

    /// The values for the `${...}`, so that they fit to these rows.
    pub fn values_for(
        &self,
        tables: &[Table],
        rows: &[(usize, Row)],
        examples: &[Example],
    ) -> Vec<Value> {
        let mut values = self.values.clone();
        for (at, column, is) in &self.compared {
            if self.fixed.contains(at) {
                continue;
            }
            let in_row = rows.iter().find_map(|(table, row)| {
                let mut columns = tables[*table].columns.iter();
                let at = columns.position(|own| is_same_name(&own.name, column))?;
                Some(&row[at])
            });
            let by = match is {
                Is::Equal => 0,
                Is::More => -1,
                Is::Less | Is::Other => 1,
            };
            let value = &mut values[*at];
            match (value, in_row) {
                (Value::Int(value), Some(Value::Int(int))) => *value = int.saturating_add(by),
                (Value::Float(value), Some(Value::Float(float))) => *value = float + by as f64,
                (Value::Text(value), Some(Value::Text(text))) if by == 0 => value.clone_from(text),
                (Value::Bytes(value), Some(Value::Bytes(bytes))) if by == 0 => {
                    value.clone_from(bytes);
                }
                _ => {}
            }
        }
        // Those that are the same variable cannot be different.
        for first in 0..values.len() {
            let all = first..values.len();
            let all: Vec<usize> = all.filter(|at| examples[*at].same == first).collect();
            if let Some(value) = all
                .iter()
                .find(|at| self.fixed.contains(at))
                .or(all.first())
            {
                let value = values[*value].clone();
                for at in all {
                    values[at] = value.clone();
                }
            }
        }
        values
    }

    pub fn of(&self, table: &Table, column: &str) -> Option<&Value> {
        let column = column.to_lowercase();
        let is_added = self
            .adds_to
            .as_ref()
            .is_some_and(|own| is_same_name(own, &table.name));
        let added = self.added.get(&column).filter(|_| is_added);
        added.or_else(|| self.columns.get(&column))
    }

    fn add(&mut self, column: &str, value: &Token, is: Is, examples: &[Example]) {
        let wanted = match value {
            Token::Param(at) => {
                let example = &examples[*at];
                self.compared.push((*at, column.to_string(), is));
                self.values[*at] = match is {
                    Is::Equal => example.equal.clone(),
                    Is::More => example.less.clone(),
                    Is::Less | Is::Other => example.more.clone(),
                };
                example.equal.clone()
            }
            Token::Value(value) => match (is, value) {
                (Is::Equal, Value::Text(text)) => {
                    // For `like`. In any other text, these are rare.
                    Value::Text(text.replace('%', "").replace('_', "a"))
                }
                (Is::Equal, _) => value.clone(),
                (Is::More, Value::Int(int)) => Value::Int(int.saturating_add(1)),
                (Is::Less, Value::Int(int)) => Value::Int(int.saturating_sub(1)),
                (Is::More, Value::Float(float)) => Value::Float(float + 1.0),
                (Is::Less, Value::Float(float)) => Value::Float(float - 1.0),
                (Is::More, Value::Text(text)) => Value::Text(format!("{text}a")),
                (Is::Less, Value::Text(_)) => Value::Text(String::new()),
                _ => return,
            },
            _ => return,
        };
        self.columns.entry(column.to_string()).or_insert(wanted);
    }
}

/// How something is compared with what comes next, and how many tokens that takes.
fn compared(tokens: &[Token]) -> Option<(Is, usize)> {
    let word = |i: usize| tokens.get(i).and_then(Token::word);
    let bracket = |i: usize| tokens.get(i).is_some_and(|token| token.is("("));
    Some(match (tokens.first()?, word(0), word(1)) {
        (Token::Symbol(symbol), ..) => (
            match symbol.as_str() {
                "=" | "==" => Is::Equal,
                "<" | "<=" => Is::Less,
                ">" | ">=" => Is::More,
                "<>" | "!=" => Is::Other,
                _ => return None,
            },
            1,
        ),
        (_, Some("is"), Some("not")) => (Is::Other, 2),
        (_, Some("is" | "like" | "glob"), _) => (Is::Equal, 1),
        (_, Some("in"), _) if bracket(1) => (Is::Equal, 2),
        (_, Some("between"), _) => (Is::More, 1),
        _ => return None,
    })
}

/// The value in front of a column, and how the column is compared with it.
fn before_column(tokens: &[Token]) -> Option<(&Token, Is)> {
    let [
        ..,
        value @ (Token::Value(_) | Token::Param(_)),
        Token::Symbol(symbol),
    ] = tokens
    else {
        return None;
    };
    let is = match symbol.as_str() {
        "=" | "==" => Is::Equal,
        "<" | "<=" => Is::More,
        ">" | ">=" => Is::Less,
        "<>" | "!=" => Is::Other,
        _ => return None,
    };
    Some((value, is))
}

#[derive(Debug, PartialEq)]
pub enum Token {
    /// A name or any other word, in small letters and without quotes.
    Name(String),
    Value(Value),
    /// Which `${...}` it is.
    Param(usize),
    Symbol(String),
}

impl Token {
    fn word(&self) -> Option<&str> {
        match self {
            Token::Name(name) => Some(name),
            _ => None,
        }
    }

    fn is(&self, symbol: &str) -> bool {
        matches!(self, Token::Symbol(own) if own == symbol)
    }
}

/// What `x'00ff'` stands for.
fn from_hex(digits: &str) -> Vec<u8> {
    let (pairs, _) = digits.as_bytes().as_chunks();
    let digit = |digit: u8| char::from(digit).to_digit(16).unwrap_or(0);
    let bytes = pairs.iter();
    // Two digits always fit.
    bytes
        .map(|&[a, b]| (digit(a) << 4 | digit(b)) as u8)
        .collect()
}

/// Takes the texts of a query apart. Between two of them is a `${...}`, and none of these is in a text or comment.
pub fn tokens(texts: &[&str]) -> Vec<Token> {
    let mut tokens = Vec::new();
    for (i, text) in texts.iter().enumerate() {
        if i > 0 {
            tokens.push(Token::Param(i - 1));
        }
        let mut rest = *text;
        while let Some(c) = rest.chars().next() {
            let until = |end: &str| {
                rest[1..]
                    .find(end)
                    .map_or(rest.len(), |at| 1 + at + end.len())
            };
            let length = match c {
                '\'' | '"' | '`' => {
                    // Two of them stand for one in the text.
                    let mut length = until(&c.to_string());
                    while rest[length..].starts_with(c) {
                        let end = rest[length + 1..].find(c);
                        length = end.map_or(rest.len(), |at| length + at + 2);
                    }
                    let inner = rest[..length].trim_start_matches(c).trim_end_matches(c);
                    let inner = inner.replace(&format!("{c}{c}"), &c.to_string());
                    tokens.push(match c {
                        '\'' => Token::Value(Value::Text(inner)),
                        _ => Token::Name(inner.to_lowercase()),
                    });
                    length
                }
                '-' if rest.starts_with("--") => until("\n"),
                '/' if rest.starts_with("/*") => until("*/"),
                '0'..='9' => {
                    let is_in = |c: char| c.is_ascii_alphanumeric() || c == '.';
                    let length = rest.find(|c| !is_in(c)).unwrap_or(rest.len());
                    let number = &rest[..length];
                    let value = number.parse().map(Value::Int);
                    if let Ok(value) = value.or_else(|_| number.parse().map(Value::Float)) {
                        tokens.push(Token::Value(value));
                    }
                    length
                }
                'x' | 'X' if rest[1..].starts_with('\'') => {
                    let digits = rest[2..].split('\'').next().unwrap_or_default();
                    tokens.push(Token::Value(Value::Bytes(from_hex(digits))));
                    (digits.len() + 3).min(rest.len())
                }
                c if c.is_alphanumeric() || c == '_' => {
                    let is_in = |c: char| c.is_alphanumeric() || c == '_';
                    let length = rest.find(|c| !is_in(c)).unwrap_or(rest.len());
                    tokens.push(Token::Name(rest[..length].to_lowercase()));
                    length
                }
                c if c.is_whitespace() => c.len_utf8(),
                c => {
                    let two = ["<=", ">=", "<>", "!=", "==", "||"];
                    let two = two.iter().find(|two| rest.starts_with(**two));
                    let symbol = two.map_or(&rest[..c.len_utf8()], |two| two);
                    tokens.push(Token::Symbol(symbol.to_string()));
                    symbol.len()
                }
            };
            rest = &rest[length..];
        }
    }
    tokens
}
