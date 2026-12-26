//! Asks SQLite about each query of a program that is known while compiling. See `docs/queries.md`.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use cns_bytecode::FuncIdx;
use cns_sema::names::closest;
use cns_sema::queries::{self, Database, From, Kind, Query, Row, Text, Wants};
use cns_syntax::{Diagnostic, Sources, Span};
use cns_system::checking::{Missing, Mistake, NoTables, Tables};
use cns_vm::{
    Answer, Databases, Host, Limits, NoDisk, NoNetwork, Refused, SimulatedClock, SqlError, Value,
};

use crate::Compiled;
use crate::project::Problem;
use crate::simulation::SEED_TIME;

/// How many places or names there are in one message.
const MAX_NAMES: usize = 8;

/// What the functions for the steps can use. They only put a few texts together, so this is plenty. An
/// instruction can go through all of the memory, so it takes little of both to be done in a moment.
const LIMITS: Limits = Limits {
    max_calls: 10_000,
    max_registers: 200_000,
    max_tasks: 100,
    max_string: 1 << 18,
    max_memory: 4 << 20,
    budget: Some(30_000),
};

/// What came of it.
#[derive(Default)]
pub struct Checked {
    pub mistakes: Vec<Diagnostic>,
    /// Which queries nobody could check, and why. This is no mistake.
    pub unchecked: Option<String>,
}

/// What is known about a database that the program opens.
enum Known {
    Tables,
    /// Its steps are wrong, and somebody has said so already.
    Wrong,
    /// Why nobody knows its tables. This goes on with where it is.
    Unknown(&'static str),
}

/// `whole` is true if this is about all files of a project.
pub fn check(compiled: &Compiled, whole: bool) -> Result<Checked, Problem> {
    let (program, source) = (&compiled.checked, &compiled.source);
    let found = queries::find(program, source, whole);
    if found.queries.is_empty() && found.databases.is_empty() {
        return Ok(Checked::default());
    }
    let all_steps = all_steps(compiled, &found.databases)?;
    let mut mistakes = Vec::new();
    // Tests often open the same one again and again.
    let mut tables: Vec<(Vec<String>, Span, Result<Tables, NoTables>)> = Vec::new();
    let mut known = Vec::new();
    for (database, steps) in found.databases.iter().zip(all_steps) {
        known.push(match steps {
            Steps::Unknown => Known::Unknown("the tables depend on the run for the database in"),
            Steps::Stopped => {
                Known::Unknown("nobody gets to the end of making the steps for the database in")
            }
            // Whoever sees `sql.memory([])` knows that there are no tables. The others can have some already.
            Steps::Are(steps) if steps.is_empty() && database.from != From::Memory => {
                Known::Unknown("there are no steps that say which tables there are in")
            }
            Steps::HaveValue => {
                let message = "a step has a `${...}` in it, but each has to be the same every time";
                mistakes.push(Diagnostic::new(
                    "E0804",
                    database.steps,
                    message,
                    "one of these",
                ));
                Known::Wrong
            }
            Steps::Are(_) if database.from == From::Server => {
                Known::Unknown("only a server can say what is right for the database in")
            }
            Steps::Are(steps) => {
                let same = tables.iter().position(|(all, ..)| *all == steps);
                let at = same.unwrap_or_else(|| {
                    let texts: Vec<&str> = steps.iter().map(String::as_str).collect();
                    let made = Tables::make(&texts);
                    if let Err(why) = &made {
                        mistakes.extend(wrong_steps(why, database, compiled));
                    }
                    tables.push((steps, database.steps, made));
                    tables.len() - 1
                });
                match &tables[at].2 {
                    Ok(_) => Known::Tables,
                    Err(NoTables::Unknown) => {
                        Known::Unknown("the steps need too much time or memory for the database in")
                    }
                    Err(_) => Known::Wrong,
                }
            }
        });
    }

    let made: Vec<Made> = tables
        .iter()
        .filter_map(|(_, steps, made)| {
            Some(Made {
                tables: made.as_ref().ok()?,
                steps: *steps,
            })
        })
        .collect();
    let unknown = found.databases.iter().zip(&known);
    let mut unknown = unknown.filter_map(|(database, known)| match known {
        Known::Unknown(why) => Some((database.span, *why)),
        _ => None,
    });
    let unknown = unknown.next();
    let is_wrong = known.iter().any(|known| matches!(known, Known::Wrong));
    let mut in_run = Vec::new();
    let mut without_tables = Vec::new();
    for query in &found.queries {
        let Some(text) = &query.text else {
            in_run.push(query.span);
            continue;
        };
        let results = made
            .iter()
            .map(|made| ask(query, text, made, &source.sources));
        let results: Vec<_> = results.collect();
        if results.iter().any(Option::is_none) {
            continue;
        }
        let mut wrong: Vec<(bool, Diagnostic)> = results.into_iter().flatten().collect();
        if unknown.is_some() || made.is_empty() {
            without_tables.push(query.span);
        } else if !is_wrong {
            // The database that has the table is the one that was meant.
            let best = wrong.iter().position(|(has_tables, _)| *has_tables);
            mistakes.push(wrong.swap_remove(best.unwrap_or(0)).1);
        }
    }
    mistakes.sort_by_key(|mistake| mistake.span.start);
    mistakes.dedup_by(|a, b| a.span == b.span && a.message == b.message);

    let mut all: Vec<Span> = found.queries.iter().map(|query| query.span).collect();
    all.dedup();
    let reason = match unknown {
        Some((span, why)) => format!("{why} {}", place(span, &source.sources)),
        None => "nothing here opens a database".to_string(),
    };
    let mut count = 0;
    let mut unchecked = String::new();
    for (why, mut spans) in [
        ("they depend on the run", in_run),
        (&reason, without_tables),
    ] {
        spans.dedup();
        count += spans.len();
        if !spans.is_empty() {
            let places = spans.iter().map(|span| place(*span, &source.sources));
            unchecked += &format!("\n    {why}: {}", some(places));
        }
    }
    Ok(Checked {
        mistakes,
        unchecked: (count > 0)
            .then(|| format!("not checked: {count} of {} queries{unchecked}", all.len())),
    })
}

/// The first few of these.
fn some(all: impl ExactSizeIterator<Item = String>) -> String {
    let hidden = all.len().saturating_sub(MAX_NAMES);
    let shown: Vec<String> = all.take(MAX_NAMES).collect();
    match hidden {
        0 => shown.join(", "),
        _ => format!("{} and {hidden} more", shown.join(", ")),
    }
}

fn place(span: Span, sources: &Sources) -> String {
    let source = &sources.files()[sources.index(span)];
    format!("{}:{}", source.name, source.position(span).0)
}

/// `a`, `b` and `c`.
fn names<'n>(all: impl IntoIterator<Item = &'n String>) -> String {
    let mut all: Vec<String> = all.into_iter().map(|name| format!("`{name}`")).collect();
    if all.len() > MAX_NAMES {
        let hidden = all.len() - MAX_NAMES;
        all.truncate(MAX_NAMES);
        all.push(format!("{hidden} more"));
    }
    match all.split_last() {
        None => "nothing".to_string(),
        Some((last, [])) => last.clone(),
        Some((last, others)) => format!("{} and {last}", others.join(", ")),
    }
}

// Steps.

/// The steps that a database gets.
enum Steps {
    Are(Vec<String>),
    /// One of them has a value in it. The program would find this too.
    HaveValue,
    /// Something went wrong while making them, or it took too much.
    Stopped,
    Unknown,
}

/// Runs the functions that make the steps. They can only calculate.
fn all_steps(compiled: &Compiled, databases: &[Database]) -> Result<Vec<Steps>, Problem> {
    let makers = databases
        .iter()
        .filter_map(|database| database.maker.as_ref());
    let makers: Vec<_> = makers.collect();
    let unknown = || databases.iter().map(|_| Steps::Unknown).collect();
    if makers.is_empty() {
        return Ok(unknown());
    }
    let (program, sources) = (&compiled.checked, &compiled.source.sources);
    // The program can have as many functions as there can be.
    let Ok(module) = cns_ir::compile_more(program, &makers, sources) else {
        return Ok(unknown());
    };
    let module = cns_bytecode::verify(module)
        .map_err(|error| Problem::Other(format!("invalid bytecode for the steps: {error}")))?;
    let mut next = program.funcs.len();
    let steps = databases.iter().map(|database| {
        if database.maker.is_none() {
            return Steps::Unknown;
        }
        let entry = FuncIdx(next as u16);
        next += 1;
        let asked = Rc::<Asked>::default();
        let host = Host {
            out: &mut io::sink(),
            clock: &SimulatedClock::new(SEED_TIME),
            disk: &NoDisk,
            network: &NoNetwork("there is none while compiling"),
            databases: Rc::<Asked>::clone(&asked),
            env: &|_| None,
            failed: None,
            seed: None,
        };
        let result = cns_vm::run_from(entry, &module, &LIMITS, host).result;
        match (result, asked.0.take()) {
            (Ok(()), Some(steps)) => Steps::Are(steps),
            (Ok(()), None) => Steps::HaveValue,
            (Err(_), _) => Steps::Stopped,
        }
    });
    Ok(steps.collect())
}

/// Notes which steps somebody wants to open a database with.
#[derive(Default)]
struct Asked(RefCell<Option<Vec<String>>>);

fn only_steps() -> Refused {
    SqlError::Failed("there is no database while compiling".to_string()).into()
}

impl Databases for Asked {
    fn open(&self, _: Option<&str>, steps: &[&str], _: i64) -> Result<u64, Refused> {
        let steps = steps.iter().map(|step| step.to_string());
        self.0.replace(Some(steps.collect()));
        Err(only_steps())
    }

    fn connect(&self, _: &str, _: &[&str], _: i64) -> Result<u64, Refused> {
        Err(only_steps())
    }

    fn ask(&self, _: u64, _: &cns_vm::Query, _: i64) -> Result<Answer, Refused> {
        Err(only_steps())
    }

    fn begin(&self, _: u64) -> Result<u64, Refused> {
        Err(only_steps())
    }

    fn commit(&self, _: u64) -> Result<u64, Refused> {
        Err(only_steps())
    }

    fn fail(&self, _: u64, _: SqlError) {}

    fn close(&self, _: u64) {}
}

fn wrong_steps(why: &NoTables, database: &Database, compiled: &Compiled) -> Option<Diagnostic> {
    let (step, mistake) = match why {
        NoTables::Unknown => return None,
        NoTables::Together(why) => {
            let message = format!("these steps do not work: {why}");
            return Some(Diagnostic::new("E0804", database.steps, message, "here"));
        }
        NoTables::Step(step, mistake) => (step, mistake),
    };
    let (what, label, help) = describe(mistake, &[]);
    let message = format!("step {step} does not work: {what}");
    let source = &compiled.source;
    let mut diag = match queries::written(&mistake.text, &compiled.checked, source) {
        Some(written) => {
            let span = locate(mistake, written, &source.sources);
            let diag = Diagnostic::new("E0804", span, message, label);
            let steps = database.steps;
            match steps.start <= written.start && written.end <= steps.end {
                true => diag,
                false => diag.note(steps, "this database gets it"),
            }
        }
        None => Diagnostic::new("E0804", database.steps, message, "one of these"),
    };
    diag.help = help;
    Some(diag)
}

// Queries.

/// A database with the tables of the program.
struct Made<'a> {
    tables: &'a Tables,
    /// Where they come from.
    steps: Span,
}

/// Asks a database about a query, and gives what is wrong with it. This also says whether its tables are
/// there.
fn ask(query: &Query, text: &Text, made: &Made, sources: &Sources) -> Option<(bool, Diagnostic)> {
    let texts: Vec<&str> = text.texts.iter().map(String::as_str).collect();
    let values: Vec<Value> = text.values.iter().map(|kind| example(*kind)).collect();
    let columns = match made.tables.columns(&texts, &values) {
        Ok(Some(columns)) => columns,
        Ok(None) => return None,
        // How many values there are can be the mistake, and in the run there can be others.
        Err(mistake) if text.has_list && !mistake.is_about_words() => return None,
        Err(mistake) => {
            let tables = made.tables.all();
            let (what, label, help) = describe(&mistake, &tables);
            let span = locate(&mistake, query.span, sources);
            let message = format!("this query does not work: {what}");
            let mut diag = Diagnostic::new("E0801", span, message, label);
            diag.help = help;
            let no_table = matches!(mistake.missing, Some(Missing::Table(_)));
            if no_table {
                let there = match tables.is_empty() {
                    true => "this database has no tables".to_string(),
                    false => format!("this makes {}", names(tables.iter().map(|(name, _)| name))),
                };
                diag = diag.note(made.steps, there);
            }
            return Some((!no_table, diag));
        }
    };
    let gives = |columns: &[String]| format!("this gives {}", names(columns));
    let wrong = |code, message: String, label: String, help: &str| {
        Some((
            true,
            Diagnostic::new(code, query.span, message, label).help(help),
        ))
    };
    match &query.wants {
        Wants::Nothing if columns.is_empty() => None,
        Wants::Nothing => {
            let message = "`run` is for queries that give no rows".to_string();
            wrong("E0803", message, gives(&columns), "use `all` or `first`")
        }
        Wants::Rows(name, _) if columns.is_empty() => {
            let message = format!("`{name}` is for queries that give rows");
            let help = "use `run`, which tells how many rows have changed";
            wrong("E0803", message, "this gives none".to_string(), help)
        }
        Wants::Rows(_, Row::Value) if columns.len() > 1 => {
            let message = format!("a row with {} columns has to be a struct", columns.len());
            let help = "make one with `sql.Row` that has a field for each column";
            wrong("E0802", message, gives(&columns), help)
        }
        Wants::Rows(_, Row::Value) => None,
        Wants::Rows(_, Row::Struct { name, fields }) => {
            for field in fields {
                let count = columns.iter().filter(|column| *column == field).count();
                if count == 0 {
                    let message = format!("`{name}` needs a column `{field}`");
                    let help = format!(
                        "add it to what is selected, or call one of the others like this: \
                         `... as {field}`"
                    );
                    return wrong("E0802", message, gives(&columns), &help);
                }
                if count > 1 {
                    let message = format!("there are {count} columns called `{field}`");
                    let help = "give the others another name with `as`";
                    return wrong("E0802", message, gives(&columns), help);
                }
            }
            None
        }
    }
}

/// Some value of this kind.
fn example(kind: Kind) -> Value {
    match kind {
        Kind::Int => Value::Int(1),
        Kind::Float => Value::Float(1.0),
        Kind::Bool => Value::Bool(true),
        Kind::Decimal => Value::Decimal("1".to_string()),
        Kind::Text => Value::Text("a".to_string()),
        Kind::Date => Value::Date("2000-01-01".to_string()),
        Kind::Time => Value::Time(SEED_TIME),
        Kind::Json => Value::Json("{}".to_string()),
    }
}

/// What is wrong, what to write next to the place, and what can help.
fn describe(
    mistake: &Mistake,
    tables: &[(String, Vec<String>)],
) -> (String, String, Option<String>) {
    let meant = |name: &str, all: &mut dyn Iterator<Item = &str>| {
        let own = last_part(name).to_lowercase();
        let found = closest(&own, all)?;
        Some(format!("did you mean `{found}`?"))
    };
    match &mistake.missing {
        Some(Missing::Table(name)) => {
            let label = meant(name, &mut tables.iter().map(|(name, _)| name.as_str()));
            let help = "tables come from the steps with which a database is opened; if other programs \
                        make this one, `create table if not exists` in a step can say what it looks like";
            (
                format!("there is no table `{name}`"),
                label.unwrap_or("not one of the tables".to_string()),
                Some(help.to_string()),
            )
        }
        Some(Missing::Column(name)) => {
            let words = words(&mistake.text);
            let is_used = |name: &str| {
                let mut words = words.iter();
                words.any(|(_, word)| word.eq_ignore_ascii_case(name))
            };
            let used = tables.iter().filter(|(name, _)| is_used(name));
            let used: Vec<_> = used.collect();
            let mut columns = used.iter().flat_map(|(_, columns)| columns);
            let label = meant(name, &mut columns.by_ref().map(String::as_str));
            if let Some(text) = name
                .strip_prefix('"')
                .and_then(|name| name.strip_suffix('"'))
                && label.is_none()
            {
                return (
                    format!("there is no column `{text}`"),
                    "this is the name of a column".to_string(),
                    Some(format!("a text has single quotes, as in `'{text}'`")),
                );
            }
            let help = used
                .iter()
                .map(|(name, columns)| format!("`{name}` has {}", names(columns)));
            let help = help.collect::<Vec<_>>().join("; ");
            let is_needed = label.is_none() && !help.is_empty();
            (
                format!("there is no column `{}`", name.trim_matches('"')),
                label.unwrap_or("there is none with this name".to_string()),
                is_needed.then_some(help),
            )
        }
        Some(Missing::Function(name)) => (
            format!("there is no function `{name}`"),
            "SQLite does not know this one".to_string(),
            None,
        ),
        None if mistake.why.ends_with(": syntax error") => (
            "there is a mistake in its grammar".to_string(),
            "SQLite does not understand this".to_string(),
            None,
        ),
        None if mistake.why == "incomplete input" => (
            "it is not complete".to_string(),
            "something is missing at the end".to_string(),
            None,
        ),
        None => (mistake.why.clone(), "here".to_string(), None),
    }
}

/// `items.name` without the table, and without quotes.
fn last_part(name: &str) -> &str {
    let last = name.rsplit_once('.').map_or(name, |(_, last)| last);
    last.trim_matches(['"', '`', '[', ']'])
}

/// The names and words in a query without their quotes, and where they start. What is in a text or a
/// comment does not count.
fn words(query: &str) -> Vec<(usize, &str)> {
    let mut words = Vec::new();
    let mut at = 0;
    while let Some(c) = query[at..].chars().next() {
        let rest = &query[at..];
        let until = |start: usize, end: &str| match rest[start..].find(end) {
            Some(found) => start + found + end.len(),
            None => rest.len(),
        };
        let length = match c {
            '\'' => until(1, "'"),
            '-' if rest.starts_with("--") => until(2, "\n"),
            '/' if rest.starts_with("/*") => until(2, "*/"),
            '"' | '`' => {
                let length = until(1, &c.to_string());
                words.push((at, rest[..length].trim_matches(c)));
                length
            }
            c if is_in_name(c) => {
                let length = rest.find(|c| !is_in_name(c)).unwrap_or(rest.len());
                words.push((at, &rest[..length]));
                length
            }
            c => c.len_utf8(),
        };
        at += length;
    }
    words
}

fn is_in_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Where a mistake is in the `sql"..."` at this place.
fn locate(mistake: &Mistake, query: Span, sources: &Sources) -> Span {
    let text = mistake.text.as_str();
    let name = match &mistake.missing {
        Some(Missing::Table(name) | Missing::Column(name) | Missing::Function(name)) => {
            Some(last_part(name))
        }
        None => None,
    };
    let at = mistake.at.or_else(|| {
        let mut words = words(text).into_iter();
        let (at, _) =
            words.find(|(_, word)| Some(word.to_lowercase()) == name.map(str::to_lowercase))?;
        Some(at)
    });
    let Some(at) = at.filter(|at| text.is_char_boundary(*at)) else {
        return query;
    };
    let rest = &text[at..];
    let length = match rest.chars().next() {
        Some(quote @ ('"' | '`' | '\'')) => rest[1..].find(quote).map_or(rest.len(), |end| end + 2),
        Some(c) if is_in_name(c) => {
            let end = rest.find(|c| !is_in_name(c) && c != '.');
            end.unwrap_or(rest.len())
        }
        Some(c) => c.len_utf8(),
        None => return query,
    };

    // SQLite got a name instead of each value, and brackets around some. All else is as in the source.
    let source = &sources.files()[sources.index(query)];
    let pieces = cns_syntax::query_at(source, query);
    let mut found: Option<Span> = None;
    let (mut next, mut count) = (0, 0);
    for (span, piece) in pieces {
        let start = match piece {
            None => {
                count += 1;
                let name = format!(":cns{count}");
                let Some(start) = text[next..].find(&name) else {
                    return query;
                };
                let start = next + start;
                next = start + name.len();
                start
            }
            Some(c) => {
                let Some(start) = text[next..].find(c) else {
                    return query;
                };
                let start = next + start;
                next = start + c.len_utf8();
                start
            }
        };
        if (at..at + length).contains(&start) {
            found = Some(found.map_or(span, |found| found.to(span)));
        }
    }
    found.unwrap_or(query)
}
