//! Asks SQLite about each query of a program that is known while compiling. See `docs/queries.md`.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use cns_bytecode::FuncIdx;
use cns_sema::names::closest;
use cns_sema::queries::{self, Database, Field, From, Kind, Query, Row, Text, Wants};
use cns_syntax::{Diagnostic, Sources, Span};
use cns_system::checking::{
    Example, INT, Missing, Mistake, NoTables, Null, Seen, Stored, TEXT, Tables, Tried, Wanted,
};
use cns_vm::{
    Answer, Databases, Host, Limits, NoDisk, NoNetwork, Refused, SimulatedClock, SqlError, Value,
};

use crate::Compiled;
use crate::project::Problem;
use crate::simulation::SEED_TIME;

/// How many places or names there are in one message.
const MAX_NAMES: usize = 8;

/// How much of a query, in letters.
const MAX_QUERY: usize = 200;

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
    let mut in_doubt = Vec::new();
    for query in &found.queries {
        let Some(texts) = &query.texts else {
            in_run.push(query.span);
            continue;
        };
        let (mut right, mut wrong) = (Vec::new(), Vec::new());
        for text in texts {
            let results = made
                .iter()
                .map(|made| ask(query, text, made, &source.sources));
            let results: Vec<_> = results.collect();
            if results.iter().any(Option::is_none) {
                right.push(text);
                continue;
            }
            // The database for which the least is wrong is the one that was meant.
            let best = results.into_iter().flatten().min_by_key(|(how, _)| *how);
            wrong.push((text, best.map(|(_, mistake)| mistake)));
        }
        if wrong.is_empty() {
            continue;
        }
        if unknown.is_some() || made.is_empty() {
            without_tables.push(query.span);
        } else if !is_wrong {
            let found = certain(&right, wrong);
            if found.is_empty() {
                in_doubt.push(query.span);
            }
            mistakes.extend(found);
        }
    }
    let mut seen = Vec::new();
    mistakes.retain(|mistake| {
        let what = (mistake.span, mistake.message.clone());
        let is_new = !seen.contains(&what);
        seen.push(what);
        is_new
    });
    mistakes.sort_by_key(|mistake| mistake.span.start);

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
        (
            "one way to put them together is wrong, if it can happen",
            in_doubt,
        ),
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

/// Those mistakes in the texts of a query that really happen. If nobody knows whether a text can be there, its mistake
/// only counts if it has a part for which no text is right. Then one of them happens, and the simplest one is shown.
fn certain(right: &[&Text], mut wrong: Vec<(&Text, Option<Diagnostic>)>) -> Vec<Diagnostic> {
    wrong.sort_by_key(|(text, _)| (!text.is_certain, text.pieces.len()));
    let mut known: Vec<Span> = right.iter().flat_map(|text| parts(text)).collect();
    let mut found = Vec::new();
    for (text, mistake) in wrong {
        if text.is_certain || parts(text).any(|part| !known.contains(&part)) {
            known.extend(parts(text));
            found.extend(mistake);
        }
    }
    found
}

/// Each `sql"..."` that a query is made of.
fn parts(text: &Text) -> impl Iterator<Item = Span> {
    text.pieces.iter().map(|piece| piece.from)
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
            let span = locate(mistake, &pieces_at(written, &source.sources)).unwrap_or(written);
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

/// How much of a query is wrong. The least comes first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Wrong {
    /// It works, but not with what the program makes of it.
    Use,
    Query,
    /// Not even its tables are there.
    Tables,
}

/// Asks a database about a query, and gives what is wrong with it.
fn ask(query: &Query, text: &Text, made: &Made, sources: &Sources) -> Option<(Wrong, Diagnostic)> {
    let (wrong, mut mistake) = wrong_with(query, text, made, sources)?;
    if text.pieces.iter().any(|piece| piece.from != query.span) {
        // It is not written in one place, so nobody sees all of it.
        let whole = format!("here, the query is `{}`", whole(text));
        if mistake.span == query.span {
            let help = mistake.help.take().map(|help| help + "\n");
            mistake.help = Some(help.unwrap_or_default() + &whole);
        } else {
            mistake = mistake.note(query.span, whole);
        }
    }
    Some((wrong, mistake))
}

/// A query in one line.
fn whole(text: &Text) -> String {
    let all = text.texts.join("${...}");
    let words: Vec<&str> = all.split_whitespace().collect();
    let line = words.join(" ");
    match line.char_indices().nth(MAX_QUERY) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line,
    }
}

fn wrong_with(
    query: &Query,
    text: &Text,
    made: &Made,
    sources: &Sources,
) -> Option<(Wrong, Diagnostic)> {
    let texts: Vec<&str> = text.texts.iter().map(String::as_str).collect();
    let examples = text.values.iter().zip(&text.same);
    let examples: Vec<Example> = examples.map(|(kind, same)| example(kind, *same)).collect();
    let values: Vec<Value> = examples.iter().map(|all| all.equal.clone()).collect();
    let look = match made.tables.look_at(&texts, &values) {
        Ok(look) => look?,
        // How many values there are can be the mistake, and in the run there can be others.
        Err(mistake) if text.can_be_longer && !mistake.is_about_words() => return None,
        Err(mistake) => {
            let tables = made.tables.all();
            let (what, label, help) = describe(&mistake, &tables);
            let span = locate(&mistake, &pieces(text, sources)).unwrap_or(query.span);
            let message = format!("this query does not work: {what}");
            let mut diag = Diagnostic::new("E0801", span, message, label);
            diag.help = help;
            if !matches!(mistake.missing, Some(Missing::Table(_))) {
                return Some((Wrong::Query, diag));
            }
            let there = match tables.is_empty() {
                true => "this database has no tables".to_string(),
                false => format!("this makes {}", names(tables.iter().map(|(name, _)| name))),
            };
            return Some((Wrong::Tables, diag.note(made.steps, there)));
        }
    };
    let columns: Vec<String> = look.columns.iter().map(|(name, _)| name.clone()).collect();
    let fields = match fields(query, &columns) {
        Ok(fields) => fields,
        Err(diag) => return Some((Wrong::Use, diag)),
    };
    let mut wanted = vec![None; columns.len()];
    for Used { at, field, .. } in &fields {
        wanted[*at] = Some(Wanted {
            types: fitting(&field.kind).to_vec(),
            can_be_null: field.is_option,
        });
    }
    let mistake = match made.tables.try_out(&look, &texts, &examples, &wanted)? {
        Tried::Fails(why) => {
            let message = format!("this query does not work: {why}");
            let diag = Diagnostic::new("E0801", query.span, message, "here");
            return Some((Wrong::Query, diag));
        }
        Tried::Misfit(misfit) => {
            let from = misfit.value.map(|at| (at, &text.values[at]));
            let what = from.map_or("a text".to_string(), |(_, kind)| with_article(kind));
            let pieces = pieces(text, sources);
            let mut values = pieces.iter().filter(|piece| piece.letter.is_none());
            let span = from.and_then(|(at, _)| Some(values.nth(at)?.span));
            let (message, label, help) = match &misfit.column {
                Some((column, declared)) => {
                    let article = if declared == "REAL" { "a" } else { "an" };
                    (
                        format!("{what} does not fit into the column `{column}`"),
                        format!("the column is {article} `{}`", declared.to_lowercase()),
                        "use a number here, or `text` for the column",
                    )
                }
                None => (
                    format!("{what} does not fit here"),
                    "this has to be a whole number".to_string(),
                    "use an Int here",
                ),
            };
            Diagnostic::new("E0805", span.unwrap_or(query.span), message, label).help(help)
        }
        Tried::Seen(seen) => {
            let mut fields = fields.iter();
            fields.find_map(|used| does_not_fit(query, used, &seen[used.at]))?
        }
    };
    Some((Wrong::Use, mistake))
}

/// A column that the program looks at.
struct Used<'q> {
    at: usize,
    /// The name of the field that it goes into, if there is one.
    name: Option<&'q str>,
    field: &'q Field,
}

/// Which column goes where. Fails if they are not those that are needed.
fn fields<'q>(query: &'q Query, columns: &[String]) -> Result<Vec<Used<'q>>, Diagnostic> {
    let gives = || format!("this gives {}", names(columns));
    let wrong = |code, message: String, label: String, help: &str| {
        Err(Diagnostic::new(code, query.span, message, label).help(help))
    };
    match &query.wants {
        Wants::Nothing if columns.is_empty() => Ok(Vec::new()),
        Wants::Nothing => {
            let message = "`run` is for queries that give no rows".to_string();
            wrong("E0803", message, gives(), "use `all` or `first`")
        }
        Wants::Rows(name, _) if columns.is_empty() => {
            let message = format!("`{name}` is for queries that give rows");
            let help = "use `run`, which tells how many rows have changed";
            wrong("E0803", message, "this gives none".to_string(), help)
        }
        Wants::Rows(_, Row::Value(_)) if columns.len() > 1 => {
            let message = format!("a row with {} columns has to be a struct", columns.len());
            let help = "make one with `sql.Row` that has a field for each column";
            wrong("E0802", message, gives(), help)
        }
        Wants::Rows(_, Row::Value(field)) => Ok(vec![Used {
            at: 0,
            name: None,
            field,
        }]),
        Wants::Rows(_, Row::Struct { name, fields }) => {
            let mut found = Vec::new();
            for (field, what) in fields {
                let same = columns.iter().enumerate();
                let same = same.filter(|(_, column)| *column == field);
                let same: Vec<usize> = same.map(|(at, _)| at).collect();
                match same[..] {
                    [at] => found.push(Used {
                        at,
                        name: Some(field),
                        field: what,
                    }),
                    [] => {
                        let message = format!("`{name}` needs a column `{field}`");
                        let help = format!(
                            "add it to what is selected, or call one of the others like this: \
                             `... as {field}`"
                        );
                        return wrong("E0802", message, gives(), &help);
                    }
                    _ => {
                        let message = format!("there are {} columns called `{field}`", same.len());
                        let help = "give the others another name with `as`";
                        return wrong("E0802", message, gives(), help);
                    }
                }
            }
            Ok(found)
        }
    }
}

/// Says so if a column is something that a field cannot be.
fn does_not_fit(query: &Query, used: &Used, seen: &Seen) -> Option<Diagnostic> {
    let Used { name, field, .. } = used;
    let is = with_article(&field.kind);
    let wrong = |message: String, label: String, help: String| {
        Some(Diagnostic::new("E0802", query.span, message, label).help(help))
    };
    // If only some do not, the program can know that these never come.
    let fitting = fitting(&field.kind);
    if !seen.types.is_empty() && !seen.types.iter().any(|ty| fitting.contains(ty)) {
        let other = match seen.types[0] {
            Stored::Int => "a whole number",
            Stored::Float => "a number with a point",
            Stored::Text => "a text",
        };
        let (message, label) = match name {
            Some(name) => (
                format!("the column `{name}` is {other} here, but the field is {is}"),
                format!("this gives {other} for `{name}`"),
            ),
            None => (
                format!("this column is {other}, but it has to be {is}"),
                format!("this gives {other}"),
            ),
        };
        let stored = match field.kind {
            Kind::Int | Kind::Bool => "`int`",
            Kind::Float => "`real`",
            _ => "`text`",
        };
        let help = format!("in SQLite, {is} comes from a column with the type {stored}");
        return wrong(message, label, help);
    }
    if field.is_option {
        return None;
    }
    let null = seen.null.as_ref()?;
    let it = if name.is_some() { "it" } else { "this" };
    let label = match null {
        Null::Column(table, column) => format!("the column `{table}.{column}` allows null"),
        Null::Missing(table) => format!("{it} is null if there is nothing for it in `{table}`"),
        Null::Nothing => format!("{it} is null if there are no rows"),
        Null::Other => format!("this gives null for {it}").replace("null for this", "null"),
    };
    let option = match &field.kind {
        Kind::Enum(_) => "an Option".to_string(),
        kind => format!("an `Option<{}>`", type_name(kind)),
    };
    let (message, mut help) = match name {
        Some(name) => (
            format!("`{name}` can be null here, but it is {is}"),
            format!("make the field {option}"),
        ),
        None => (
            format!("this can be null, but it has to be {is}"),
            format!("make each row {option}"),
        ),
    };
    help += match null {
        Null::Column(..) => ", or the column `not null`",
        _ => ", or use `coalesce` to give something else instead",
    };
    wrong(message, label, help)
}

/// What can become a field, as in `std/sql`. Some values still cannot: a text can be a date or not.
fn fitting(kind: &Kind) -> &'static [Stored] {
    match kind {
        Kind::Int | Kind::Bool => &[Stored::Int],
        Kind::Float => &[Stored::Float, Stored::Int],
        Kind::Decimal => &[Stored::Text, Stored::Int],
        Kind::Text | Kind::Date | Kind::Time | Kind::Json | Kind::Enum(_) => &[Stored::Text],
    }
}

fn type_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::Int => "Int",
        Kind::Float => "Float",
        Kind::Bool => "Bool",
        Kind::Decimal => "Decimal",
        Kind::Text => "String",
        Kind::Date => "Date",
        Kind::Time => "Time",
        Kind::Json => "Json",
        Kind::Enum(_) => "enum",
    }
}

fn with_article(kind: &Kind) -> String {
    let name = type_name(kind);
    let article = if name.starts_with(['I', 'e']) {
        "an"
    } else {
        "a"
    };
    format!("{article} {name}")
}

/// Values of this kind. The first one is what is in the columns of the rows that are made up. `same` is the first
/// `${...}` with the same value.
fn example(kind: &Kind, same: usize) -> Example {
    const DAY: i64 = 86_400_000_000;
    let text = |text: &str| Value::Text(text.to_string());
    let date = |text: &str| Value::Date(text.to_string());
    let decimal = |int: i64| Value::Decimal(int.to_string());
    let [equal, less, more] = match kind {
        Kind::Int => [INT, INT - 1, INT + 1].map(Value::Int),
        Kind::Float => [INT, INT - 1, INT + 1].map(|int| Value::Float(int as f64)),
        Kind::Bool => [true, false, false].map(Value::Bool),
        Kind::Decimal => [INT, INT - 1, INT + 1].map(decimal),
        // The last letter is the one before, and the one after.
        Kind::Text => [TEXT, "cnr", "cnt"].map(text),
        Kind::Date => ["2000-01-01", "1999-12-31", "2000-01-02"].map(date),
        Kind::Time => [0, -DAY, DAY].map(|by| Value::Time(SEED_TIME + by)),
        Kind::Json => [(); 3].map(|()| Value::Json("{}".to_string())),
        Kind::Enum(names) => {
            let first = names.first().map_or("", String::as_str);
            let last = names.last().map_or("", String::as_str);
            [first, last, last].map(text)
        }
    };
    Example {
        equal,
        less,
        more,
        same,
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

/// A letter of a query in the source, or a `${...}`.
struct Written {
    /// The `sql"..."` that it is in.
    from: Span,
    span: Span,
    /// Nothing for a value.
    letter: Option<char>,
}

/// All of the `sql"..."` at this place.
fn pieces_at(from: Span, sources: &Sources) -> Vec<Written> {
    let source = &sources.files()[sources.index(from)];
    let pieces = cns_syntax::query_at(source, from).into_iter();
    let pieces = pieces.map(|(span, letter)| Written { from, span, letter });
    pieces.collect()
}

/// All of a query, which can be written in several places.
fn pieces(text: &Text, sources: &Sources) -> Vec<Written> {
    let mut all = Vec::new();
    for piece in &text.pieces {
        // Each value comes after the text with the same number.
        let mut at = 0;
        for written in pieces_at(piece.from, sources) {
            let is_value = written.letter.is_none();
            if at == piece.at && is_value == piece.is_value {
                all.push(written);
            }
            at += usize::from(is_value);
        }
    }
    all
}

/// Where a mistake is in a query that is written like this. Nothing if it is in no certain place.
fn locate(mistake: &Mistake, pieces: &[Written]) -> Option<Span> {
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
    let at = at.filter(|at| text.is_char_boundary(*at))?;
    let rest = &text[at..];
    let length = match rest.chars().next()? {
        quote @ ('"' | '`' | '\'') => rest[1..].find(quote).map_or(rest.len(), |end| end + 2),
        c if is_in_name(c) => {
            let end = rest.find(|c| !is_in_name(c) && c != '.');
            end.unwrap_or(rest.len())
        }
        c => c.len_utf8(),
    };

    // SQLite got a name instead of each value, and brackets around some. All else is as in the source.
    let mut found: Option<(Span, Span)> = None;
    let (mut next, mut count) = (0, 0);
    for piece in pieces {
        let (start, length_here) = match piece.letter {
            None => {
                count += 1;
                let name = format!(":cns{count}");
                (text[next..].find(&name)?, name.len())
            }
            Some(c) => (text[next..].find(c)?, c.len_utf8()),
        };
        let start = next + start;
        next = start + length_here;
        if (at..at + length).contains(&start) {
            found = Some(match found {
                None => (piece.from, piece.span),
                // It can go on in another `sql"..."`, which is somewhere else.
                Some((from, span)) if from != piece.from => (from, span),
                Some((from, span)) => (from, span.to(piece.span)),
            });
        }
    }
    found.map(|(_, span)| span)
}
