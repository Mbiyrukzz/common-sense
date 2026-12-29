//! Tries a query out on rows that are made up, to see what can come out of it.
//!
//! All of this happens in states that the tables allow: each row keeps every rule, and only the values in it are
//! made up. So whatever is seen here can really happen. The other way round, a lot can happen that is not seen.

use rusqlite::Connection;

use cns_vm::{Answer, Query, Refused, Value, Wants};

use crate::hints::{Hints, Varied};
use crate::rows::{Column, INT, Key, Row, Schema, Table, in_column, is_same_name};
use crate::sqlite::{Look, Sqlite};

/// How much each try can do, in instructions of SQLite.
const WORK: u64 = 200_000;

/// How much all tries of a query together can do. The steps can have filled the tables.
const ALL_WORK: u64 = 10 * WORK;

/// How many times other rows are made up if those before did not say enough.
const ROUNDS: usize = 8;

/// Values for a `${...}`: one, and one before and after it in the order of its type.
#[derive(Clone, Debug)]
pub struct Example {
    pub equal: Value,
    pub less: Value,
    pub more: Value,
    /// The first `${...}` that always has the same value, which can be this one.
    pub same: usize,
}

/// What a value is for SQLite, if it is not `null`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stored {
    Int,
    Float,
    Text,
    Bytes,
}

impl Stored {
    fn of(value: &Value) -> Option<Stored> {
        Some(match value {
            Value::Null | Value::Empty(_) => return None,
            Value::Int(_) | Value::Bool(_) => Stored::Int,
            Value::Float(_) => Stored::Float,
            Value::Bytes(_) => Stored::Bytes,
            _ => Stored::Text,
        })
    }

    /// `declared` is the type of a column in a table that is strict.
    pub fn in_column(declared: &str) -> Option<Stored> {
        match declared {
            "INT" | "INTEGER" => Some(Stored::Int),
            "REAL" => Some(Stored::Float),
            "TEXT" => Some(Stored::Text),
            "BLOB" => Some(Stored::Bytes),
            _ => None,
        }
    }
}

/// What can be in a column of the answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// In the order in which they were seen.
    pub types: Vec<Stored>,
    /// When it is `null`, if it can be that.
    pub null: Option<Null>,
}

/// In which case something is `null`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Null {
    /// If this column of a table is.
    Column(String, String),
    /// If there is no row for it in this table.
    Missing(String),
    /// If there is no row for it at all.
    Nothing,
    /// In all others.
    Other,
}

/// A text is on its way to where a number has to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Misfit {
    /// The column with its table, as in `items.count`, and its type in capital letters. It can also be for a
    /// `limit`.
    pub column: Option<(String, String)>,
    /// Which `${...}` it comes from, if it is one of them.
    pub value: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tried {
    /// One for each column.
    Seen(Vec<Seen>),
    Misfit(Misfit),
    /// It fails whatever is in the tables. In the words of SQLite.
    Fails(String),
}

/// What a program makes of a column.
#[derive(Clone, Debug)]
pub struct Wanted {
    /// The types that it can be.
    pub types: Vec<Stored>,
    pub can_be_null: bool,
}

/// Tries a query out. `look` is what is known about it already. `wanted` has one for each column, and nothing for
/// those that the program does not look at. Nothing comes back if no try got to its end.
pub fn try_out(
    database: &Sqlite,
    schema: &Schema,
    look: &Look,
    texts: &[&str],
    examples: &[Example],
    wanted: &[Option<Wanted>],
    now: i64,
) -> Option<Tried> {
    let tables = &schema.tables;
    let hints = Hints::new(texts, examples, schema);
    // A column that comes from a table as it is.
    let declared = look.columns.iter().map(|(_, declared)| declared.as_deref());
    let declared: Vec<Option<Stored>> = declared
        .map(|declared| declared.and_then(Stored::in_column))
        .collect();
    let mut columns: Vec<Found> = Vec::new();
    for ty in &declared {
        let mut column = Found {
            is_declared: ty.is_some(),
            ..Found::default()
        };
        // It has the type that it has there, also if there is no row.
        column.seen.types.extend(*ty);
        columns.push(column);
    }
    let nulls = wanted.iter().flatten().any(|wanted| !wanted.can_be_null);
    let mut has_ended = declared.iter().any(Option::is_some);
    let mut work = 0;
    'rounds: for round in 0..ROUNDS {
        let hints = hints.varied(round, examples);
        let ask = |values: &[Value]| {
            let query = Query {
                wants: match look.columns.is_empty() {
                    true => Wants::Nothing,
                    false => Wants::AllRows,
                },
                texts: texts.to_vec(),
                values,
                room: 4 << 20,
                max_text: 1 << 20,
                steps: WORK,
            };
            database.ask_within(&query, now)
        };
        let states = States::new(database, tables, &look.uses, &hints, round);
        let values = hints.values_for(tables, &states.rows, examples);
        // How many values there were with all rows, and the tables in which `null` changes nothing.
        let mut count = 1;
        let mut harmless = Vec::new();
        for way in states.ways(nulls) {
            // The columns for which `null` still says something.
            let open = columns.iter().zip(wanted);
            let open = open.map(|(column, wanted)| {
                wanted
                    .as_ref()
                    .is_some_and(|wanted| column.needs_null(wanted))
            });
            let open: Vec<bool> = open.collect();
            let is_useless = match way {
                Way::All | Way::Without(_) | Way::Nothing => false,
                Way::NullIn(table, _) if harmless.contains(&table) => true,
                _ => !open.contains(&true),
            };
            if is_useless {
                continue;
            }
            if work > ALL_WORK {
                break 'rounds;
            }
            match states.with(way, || ask(&values)) {
                Some(Ok(answer)) => {
                    has_ended = true;
                    work += answer.steps;
                    let values = answer.values.iter();
                    if let Way::NullsIn(table) = way {
                        let mut values = values.zip(open.iter().cycle());
                        let has_null =
                            values.any(|(value, is_open)| *is_open && Stored::of(value).is_none());
                        if !has_null && answer.values.len() >= count {
                            harmless.push(table);
                        }
                        continue;
                    }
                    if matches!(way, Way::All) {
                        count = values.len().max(1);
                    }
                    see(&answer, way, &states, &mut columns, &look.columns);
                }
                Some(Err(Refused::Error(error))) => {
                    let (_, why) = error.parts();
                    if why.contains(" has to be strict, as in ") {
                        return Some(Tried::Fails(why.to_string()));
                    }
                    let is_same = |values: &[Value]| {
                        let result = states.with(way, || ask(values));
                        matches!(result, Some(Err(Refused::Error(other))) if other.parts().1 == why)
                    };
                    if let Some(misfit) = misfit_in(why, look, tables, &values, &is_same) {
                        return Some(Tried::Misfit(misfit));
                    }
                }
                // It would be the same in the next one.
                Some(Err(_)) => break 'rounds,
                None => {}
            }
        }
        for column in &mut columns {
            column.had_value |= column.has_value;
        }
        let is_clear = |(column, wanted): (&Found, &Option<Wanted>)| {
            wanted.as_ref().is_none_or(|wanted| column.is_clear(wanted))
        };
        if has_ended && columns.iter().zip(wanted).all(is_clear) {
            break;
        }
    }
    has_ended.then(|| Tried::Seen(columns.into_iter().map(|column| column.seen).collect()))
}

/// What is known about a column of the answer.
#[derive(Default)]
struct Found {
    seen: Seen,
    /// Whether it comes from a table as it is.
    is_declared: bool,
    /// Whether there is a value in this round, so that `null` counts for the same rows.
    has_value: bool,
    /// The same in a round before.
    had_value: bool,
}

impl Found {
    /// Whether another round would find nothing that matters.
    fn is_clear(&self, wanted: &Wanted) -> bool {
        let fits = |ty| wanted.types.contains(ty);
        let is_null_clear = wanted.can_be_null || self.had_value || self.seen.null.is_some();
        self.seen.types.iter().any(fits) && is_null_clear
    }

    /// Whether `null` would count in this round, and nobody knows yet where it comes from.
    fn needs_null(&self, wanted: &Wanted) -> bool {
        let is_open = matches!(self.seen.null, None | Some(Null::Other));
        let counts = self.has_value || self.is_declared;
        !wanted.can_be_null && is_open && counts && !self.had_value
    }
}

/// Notes what is in an answer.
fn see(
    answer: &Answer,
    way: Way,
    states: &States,
    columns: &mut [Found],
    names: &[(String, Option<String>)],
) {
    let count = columns.len().max(1);
    for (i, column) in columns.iter_mut().enumerate() {
        let values = || answer.values.iter().skip(i).step_by(count);
        for ty in values().filter_map(Stored::of) {
            if !column.seen.types.contains(&ty) {
                column.seen.types.push(ty);
            }
        }
        let has_null = values().any(|value| Stored::of(value).is_none());
        if matches!(way, Way::All) {
            column.has_value = !has_null && values().next().is_some();
        }
        // In any other column, `null` can come from the values that are made up, as with `date(${text})` for a
        // text that is no date. It only counts if the same rows gave a value before one of them was `null` or
        // gone.
        if has_null && (column.is_declared || column.has_value) {
            let why = states.when_null(way);
            let is_better = match &column.seen.null {
                None => true,
                Some(Null::Other) => matches!(&why, Null::Column(_, name) if *name == names[i].0),
                Some(_) => false,
            };
            if is_better {
                column.seen.null = Some(why);
            }
        }
    }
}

/// Finds out what did not fit if a query fails for this reason. `is_same` tells whether it still does that with
/// these values.
fn misfit_in(
    why: &str,
    look: &Look,
    tables: &[Table],
    values: &[Value],
    is_same: &dyn Fn(&[Value]) -> bool,
) -> Option<Misfit> {
    let column = misfit(why);
    // This says neither which column nor whether it was a text.
    let is_unclear = why == "datatype mismatch";
    if column.is_none() && !is_unclear {
        return None;
    }
    // With a number in its place, it is not this error any more.
    let is_it = |at: &usize| {
        let mut values = values.to_vec();
        let is_text = Stored::of(&values[*at]) == Some(Stored::Text);
        values[*at] = Value::Int(INT);
        is_text && !is_same(&values)
    };
    let value = (0..values.len()).find(is_it);
    if value.is_none() && is_unclear {
        return None;
    }
    let column = column.or_else(|| {
        let changed = look.changes.as_ref()?;
        let table = tables
            .iter()
            .find(|table| is_same_name(&table.name, changed))?;
        let key = table.columns.iter().find(|column| column.is_key)?;
        Some((
            format!("{}.{}", table.name, key.name),
            "INTEGER".to_string(),
        ))
    });
    Some(Misfit { column, value })
}

/// If a text did not fit into a column: this column, and its type. That a number with a point does not fit
/// into an `int` depends on the number, so this does not count.
fn misfit(why: &str) -> Option<(String, String)> {
    let (declared, column) = why
        .strip_prefix("cannot store TEXT value in ")?
        .split_once(" column ")?;
    Some((column.to_string(), declared.to_string()))
}

/// What there is when a query is tried.
#[derive(Clone, Copy)]
enum Way {
    /// A row in each table that it needs.
    All,
    /// The same, but none in this table.
    Without(usize),
    /// The same, with `null` in the columns that refer to this table.
    Alone(usize),
    /// The same, with `null` in this column of a table.
    NullIn(usize, usize),
    /// The same, with `null` in all columns of this table that allow it.
    NullsIn(usize),
    /// The same for all tables.
    Nulls,
    /// Only what the steps have left.
    Nothing,
}

struct States<'a> {
    database: &'a Sqlite,
    tables: &'a [Table],
    /// The rows that are made up, with the table that each belongs to. Together, they keep all rules.
    rows: Vec<(usize, Row)>,
    /// The columns that the query needs and that can be `null`.
    nullable: Vec<(usize, usize)>,
}

impl<'a> States<'a> {
    fn new(
        database: &'a Sqlite,
        tables: &'a [Table],
        uses: &[(String, String)],
        hints: &Hints,
        round: usize,
    ) -> Self {
        let find = |name: &str| {
            tables
                .iter()
                .position(|table| is_same_name(&table.name, name))
        };
        let mut needed: Vec<usize> = Vec::new();
        let mut nullable = Vec::new();
        for (table, column) in uses {
            let Some(at) = find(table) else { continue };
            if !needed.contains(&at) {
                needed.push(at);
            }
            let columns = &tables[at].columns;
            if let Some(column) = columns.iter().position(|own| own.name == *column)
                && columns[column].can_be_null
                && !nullable.contains(&(at, column))
            {
                nullable.push((at, column));
            }
        }
        // Whoever refers to another table needs a row there.
        let mut next = 0;
        while let Some(&at) = needed.get(next) {
            next += 1;
            for key in &tables[at].keys {
                if let Some(parent) = find(&key.table)
                    && !needed.contains(&parent)
                {
                    needed.push(parent);
                }
            }
        }
        // Some queries only give something if there are two, such as with `having count(*) > 1`.
        let count = 1 + round % 2;
        let mut rows: Vec<(usize, Row)> = Vec::new();
        for &at in &needed {
            for i in 0..count {
                rows.push((
                    at,
                    tables[at].row(hints, &mut Varied::new(round, 2 * at + i)),
                ));
            }
        }
        // Both have to have the same. If only one of them was asked for, it is that.
        for _ in 0..2 {
            for i in 0..rows.len() {
                for key in &tables[rows[i].0].keys {
                    let parent =
                        find(&key.table).and_then(|at| rows.iter().position(|(own, _)| *own == at));
                    if let Some(parent) = parent {
                        link(tables, &mut rows, i, parent, key, hints);
                    }
                }
            }
        }
        let mut states = States {
            database,
            tables,
            rows,
            nullable,
        };
        states.fit_all(round);
        states
    }

    /// Changes the rows until they keep all rules. Those that do not are left out.
    fn fit_all(&mut self, round: usize) {
        let mut rows = std::mem::take(&mut self.rows);
        loop {
            let tables = self.tables;
            let has_parents = self.apart(|connection| {
                rows.retain_mut(|(at, row)| tables[*at].fit(connection, row, &[], round));
                let rows = rows.iter();
                let rows = rows.map(|(at, row)| tables[*at].has_parents(connection, row));
                rows.collect::<Vec<bool>>()
            });
            let has_parents = has_parents.unwrap_or_default();
            if has_parents.len() == rows.len() && !has_parents.contains(&false) {
                break;
            }
            // Others can refer to these.
            let mut has_parents = has_parents.into_iter();
            rows.retain(|_| has_parents.next() == Some(true));
        }
        self.rows = rows;
    }

    fn ways(&self, nulls: bool) -> Vec<Way> {
        let mut ways = vec![Way::All];
        let mut there: Vec<usize> = self.rows.iter().map(|(table, _)| *table).collect();
        there.dedup();
        ways.extend(there.iter().map(|table| Way::Without(*table)));
        if nulls {
            let known = |table: &usize| there.contains(table);
            let columns = self.nullable.iter().filter(|(table, _)| known(table));
            // Most columns do not matter, and this shows it for several at once.
            for table in &there {
                if columns.clone().filter(|(own, _)| own == table).count() > 2 {
                    ways.push(Way::NullsIn(*table));
                }
            }
            ways.extend(columns.map(|(table, column)| Way::NullIn(*table, *column)));
            if self.nullable.len() > 1 {
                ways.push(Way::Nulls);
            }
            let is_referred = |table: &&usize| {
                let mut keys = there.iter().flat_map(|at| &self.tables[*at].keys);
                keys.any(|key| is_same_name(&key.table, &self.tables[**table].name))
            };
            ways.extend(
                there
                    .iter()
                    .filter(is_referred)
                    .map(|table| Way::Alone(*table)),
            );
        }
        if there.len() != 1 {
            ways.push(Way::Nothing);
        }
        ways
    }

    /// Why something is `null` in this state.
    fn when_null(&self, way: Way) -> Null {
        let name = |table: usize| self.tables[table].name.clone();
        match way {
            Way::NullIn(table, column) => {
                Null::Column(name(table), self.tables[table].columns[column].name.clone())
            }
            Way::Without(table) | Way::Alone(table) => Null::Missing(name(table)),
            Way::Nothing => Null::Nothing,
            Way::All | Way::NullsIn(_) | Way::Nulls => Null::Other,
        }
    }

    /// Does something in this state, and undoes it all. Nothing comes back if the tables do not allow it.
    fn with<T>(&self, way: Way, then: impl FnOnce() -> T) -> Option<T> {
        let is_there = self.begin(|connection| {
            let mut rows = Vec::new();
            for (at, row) in &self.rows {
                let table = &self.tables[*at];
                let mut row = row.clone();
                let is_there = match way {
                    Way::Nothing => continue,
                    Way::Without(other) | Way::Alone(other) if other == *at => continue,
                    Way::Alone(other) => {
                        let other = &self.tables[other].name;
                        let keys = table.keys.iter();
                        let keys = keys.filter(|key| is_same_name(&key.table, other));
                        let fixed: Vec<usize> = keys.flat_map(|key| key.from.clone()).collect();
                        for column in &fixed {
                            row[*column] = Value::Null;
                        }
                        table.fit(connection, &mut row, &fixed, 0)
                    }
                    Way::NullIn(other, column) if other == *at => {
                        row[column] = Value::Null;
                        table.fit(connection, &mut row, &[column], 0)
                    }
                    Way::NullsIn(other) if other != *at => table.insert(connection, &row).is_ok(),
                    Way::NullsIn(_) | Way::Nulls => {
                        for (_, column) in self.nullable.iter().filter(|(other, _)| other == at) {
                            row[*column] = Value::Null;
                        }
                        table.insert(connection, &row).is_ok()
                    }
                    _ => table.insert(connection, &row).is_ok(),
                };
                if !is_there {
                    return false;
                }
                rows.push((table, row));
            }
            let mut rows = rows.iter();
            rows.all(|(table, row)| table.has_parents(connection, row))
        });
        let result = is_there.then(then);
        self.end();
        result
    }

    /// The same, for something that only needs the connection.
    fn apart<T>(&self, then: impl FnOnce(&Connection) -> T) -> Option<T> {
        let result = self.begin(|connection| Some(then(connection)));
        self.end();
        result
    }

    fn begin<T: Default>(&self, then: impl FnOnce(&Connection) -> T) -> T {
        self.database.with(|connection| {
            // Rows can refer to others that come later.
            let begin = "savepoint cns_try; pragma defer_foreign_keys = on";
            if connection.execute_batch(begin).is_err() {
                return T::default();
            }
            let result = then(connection);
            let _ = connection.execute_batch("pragma defer_foreign_keys = off");
            result
        })
    }

    fn end(&self) {
        // Some errors have undone it already.
        self.database.with(|connection| {
            if !connection.is_autocommit() {
                let _ = connection.execute_batch("rollback");
            }
        });
    }
}

/// Gives a row and the one that it refers to the same values.
fn link(
    tables: &[Table],
    rows: &mut [(usize, Row)],
    child: usize,
    parent: usize,
    key: &Key,
    hints: &Hints,
) {
    let (of_child, of_parent) = (&tables[rows[child].0], &tables[rows[parent].0]);
    for (i, &from) in key.from.iter().enumerate() {
        let mut columns = of_parent.columns.iter();
        let to = key.to.get(i);
        let to = to.and_then(|name| columns.position(|column| is_same_name(&column.name, name)));
        let Some(to) = to else { continue };
        let has_hint = |table: &Table, column: usize| {
            let Column { name, ty, .. } = &table.columns[column];
            let value = hints.of(table, name).zip(*ty);
            value.is_some_and(|(value, ty)| in_column(value, ty).is_some())
        };
        if rows[child].1[from] == Value::Null {
            continue;
        }
        if has_hint(of_child, from) && !has_hint(of_parent, to) {
            rows[parent].1[to] = rows[child].1[from].clone();
        } else {
            rows[child].1[from] = rows[parent].1[to].clone();
        }
    }
}
