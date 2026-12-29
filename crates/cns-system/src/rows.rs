//! Makes up rows for the tables of a program that keep all of their rules.

use std::collections::HashSet;

use rusqlite::{Connection, ErrorCode, Statement};

use cns_vm::Value;

use crate::hints::{Hints, Token, Varied, tokens};
use crate::sqlite::{Sqlite, bind};
use crate::trying::Stored;

/// What is in a column for whole numbers if nothing says what should be there. It is rare in real rows, so it
/// does not get in the way of those that the steps add.
pub const INT: i64 = 1007;

/// The same for texts.
pub const TEXT: &str = "cns";

/// How many rows can be tried for a table until one keeps its rules.
const MAX_ROWS: usize = 500;

/// A table that can get rows.
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    pub keys: Vec<Key>,
    /// The values that are written in it, for example in a `check`.
    literals: Vec<Value>,
}

pub struct Column {
    pub name: String,
    /// Nothing for columns that can have anything in them. They are always `null` here.
    pub ty: Option<Stored>,
    pub can_be_null: bool,
    /// Whether it is in the primary key.
    pub is_key: bool,
}

/// These columns refer to those of another table.
pub struct Key {
    pub from: Vec<usize>,
    pub table: String,
    pub to: Vec<String>,
}

pub type Row = Vec<Value>;

/// What a program has made in its steps.
#[derive(Default)]
pub struct Schema {
    pub tables: Vec<Table>,
    /// Their names in small letters, and how they were made.
    pub views: Vec<(String, String)>,
}

/// The tables and views that a program has made.
pub fn schema(database: &Sqlite) -> rusqlite::Result<Schema> {
    database.with(|connection| {
        let mut views = connection.prepare("select lower(name), sql from sqlite_schema where type = 'view'")?;
        let views = views.query_map((), |row| Ok((row.get(0)?, row.get(1)?)))?;
        let views = views.collect::<Result<_, _>>()?;
        let all = "select l.name, s.sql from pragma_table_list l join sqlite_schema s on s.name = l.name \
                   where l.schema = 'main' and l.type = 'table' and l.strict = 1 and s.type = 'table' \
                   and l.name <> 'cns_steps'";
        let mut all = connection.prepare(all)?;
        let all = all.query_map((), |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?;
        let mut tables = Vec::new();
        for table in all {
            let (name, sql): (String, String) = table?;
            let columns = "select name, upper(type), \"notnull\" = 0 and pk = 0, pk > 0 from pragma_table_xinfo(?1) \
                           where hidden = 0 order by cid";
            let mut columns = connection.prepare(columns)?;
            let columns = columns.query_map([&name], |row| {
                Ok(Column {
                    name: row.get(0)?,
                    ty: Stored::in_column(&row.get::<_, String>(1)?),
                    can_be_null: row.get(2)?,
                    is_key: row.get(3)?,
                })
            })?;
            let columns: Vec<Column> = columns.collect::<Result<_, _>>()?;
            // Nobody knows what should be in there.
            if columns.iter().any(|column| column.ty.is_none() && !column.can_be_null) {
                continue;
            }
            let keys = keys_of(connection, &name, &columns)?;
            let mut literals = Vec::new();
            for token in tokens(&[&sql]) {
                if let Token::Value(value) = token
                    && !literals.contains(&value)
                {
                    literals.push(value);
                }
            }
            tables.push(Table {
                name,
                columns,
                keys,
                literals,
            });
        }
        Ok(Schema { tables, views })
    })
}

fn keys_of(connection: &Connection, table: &str, columns: &[Column]) -> rusqlite::Result<Vec<Key>> {
    let find =
        "select id, \"table\", \"from\", \"to\" from pragma_foreign_key_list(?1) order by id, seq";
    let mut find = connection.prepare(find)?;
    let mut rows = find.query([table])?;
    let mut keys: Vec<(i64, Key)> = Vec::new();
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        if keys.last().is_none_or(|(last, _)| *last != id) {
            keys.push((
                id,
                Key {
                    from: Vec::new(),
                    table: row.get(1)?,
                    to: Vec::new(),
                },
            ));
        }
        let Some((_, key)) = keys.last_mut() else {
            continue;
        };
        let from: String = row.get(2)?;
        let from = columns
            .iter()
            .position(|column| is_same_name(&column.name, &from));
        key.from.extend(from);
        key.to.extend(row.get::<_, Option<String>>(3)?);
        // Without a name, it is the primary key.
        if key.to.len() < key.from.len() {
            let name = "select name from pragma_table_xinfo(?1) where pk = ?2";
            let name =
                connection.query_row(name, (&key.table, key.from.len() as i64), |row| row.get(0));
            key.to.extend(name.ok());
        }
    }
    Ok(keys.into_iter().map(|(_, key)| key).collect())
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub fn is_same_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

impl Table {
    /// A row with what the query asks for, as far as it says that.
    pub fn row(&self, hints: &Hints, varied: &mut Varied) -> Row {
        let columns = self.columns.iter().map(|column| {
            let Some(ty) = column.ty else {
                return Value::Null;
            };
            if varied.is_another() {
                let all = hints.all.iter().chain(&self.literals);
                let all: Vec<Value> = all.filter_map(|value| in_column(value, ty)).collect();
                if let Some(value) = varied.pick(&all) {
                    return value.clone();
                }
            }
            match hints.of(self, &column.name) {
                Some(Value::Null) if column.can_be_null => Some(Value::Null),
                Some(value) => in_column(value, ty),
                None => None,
            }
            .unwrap_or_else(|| usual(ty))
        });
        columns.collect()
    }

    /// Whether everything is there that this row refers to.
    pub fn has_parents(&self, connection: &Connection, row: &Row) -> bool {
        self.keys.iter().all(|key| {
            let values: Vec<&Value> = key.from.iter().map(|&column| &row[column]).collect();
            if values.contains(&&Value::Null) {
                return true;
            }
            let columns = key.to.iter().map(|name| format!("{} = ?", quoted(name)));
            let columns = columns.collect::<Vec<_>>().join(" and ");
            let find = format!("select 1 from {} where {columns}", quoted(&key.table));
            let find = || {
                let mut find = connection.prepare(&find)?;
                for (value, i) in values.into_iter().zip(1..) {
                    bind(&mut find, i, value)?;
                }
                let is_there = find.raw_query().next()?.is_some();
                Ok::<_, rusqlite::Error>(is_there)
            };
            find().unwrap_or(false)
        })
    }

    pub fn insert(&self, connection: &Connection, row: &Row) -> rusqlite::Result<()> {
        put(&mut self.inserting(connection)?, row)
    }

    fn inserting<'c>(&self, connection: &'c Connection) -> rusqlite::Result<Statement<'c>> {
        let names: Vec<String> = self
            .columns
            .iter()
            .map(|column| quoted(&column.name))
            .collect();
        let places = vec!["?"; self.columns.len()].join(", ");
        let insert = format!(
            "insert into {} ({}) values ({places})",
            quoted(&self.name),
            names.join(", ")
        );
        connection.prepare(&insert)
    }

    /// Inserts a row. If it breaks a rule, other values are tried in it, except in the columns `fixed`.
    pub fn fit(
        &self,
        connection: &Connection,
        row: &mut Row,
        fixed: &[usize],
        round: usize,
    ) -> bool {
        let Ok(insert) = self.inserting(connection) else {
            return false;
        };
        let mut fitting = Fitting {
            table: self,
            insert,
            fixed,
            round,
            known: HashSet::new(),
            tries: 0,
        };
        match fitting.attempt(row) {
            Attempt::Fits => true,
            Attempt::Breaks(why) => {
                fitting.known.insert(why);
                fitting.search(row)
            }
            Attempt::Fails => false,
        }
    }

    /// What else can be in a column.
    fn others(&self, column: usize) -> Vec<Value> {
        let column = &self.columns[column];
        let Some(ty) = column.ty else {
            return Vec::new();
        };
        let numbers = [0, 1, INT + 1].map(Value::Int);
        let texts = [
            "2000-01-01",
            "2000-01-01T00:00:00.000000Z",
            "{}",
            "cnt",
            "A",
            "B",
            "",
        ];
        // As long as those that keys, hashes and the like often have.
        let bytes = [0, 1, 16, 20, 32, 64].map(|size| Value::Bytes(vec![7; size]));
        let known = self.literals.iter().flat_map(|value| match value {
            Value::Int(n) => vec![value.clone(), Value::Int(n - 1), Value::Int(n + 1)],
            _ => vec![value.clone()],
        });
        let texts = texts.map(|text| Value::Text(text.to_string()));
        let all = known.chain(numbers).chain(texts).chain(bytes);
        let mut all: Vec<Value> = all.filter_map(|value| in_column(&value, ty)).collect();
        if column.can_be_null {
            all.push(Value::Null);
        }
        all
    }
}

/// Looks for a row that keeps all rules of its table.
struct Fitting<'a, 'c> {
    table: &'a Table,
    insert: Statement<'c>,
    fixed: &'a [usize],
    round: usize,
    /// The rules that did not hold so far. SQLite only says so for the first one.
    known: HashSet<String>,
    tries: usize,
}

enum Attempt {
    Fits,
    /// A rule of the table, in the words of SQLite.
    Breaks(String),
    Fails,
}

impl Fitting<'_, '_> {
    fn attempt(&mut self, row: &Row) -> Attempt {
        self.tries += 1;
        match put(&mut self.insert, row) {
            Ok(()) => Attempt::Fits,
            Err(error) if error.sqlite_error_code() == Some(ErrorCode::ConstraintViolation) => {
                Attempt::Breaks(error.to_string())
            }
            Err(_) => Attempt::Fails,
        }
    }

    /// Changes one column after the other. If another rule does not hold then, that can be because the first one
    /// does now, so it goes on from there, and comes back if that leads to nothing.
    fn search(&mut self, row: &mut Row) -> bool {
        for i in 0..row.len() {
            if self.fixed.contains(&i) {
                continue;
            }
            let mut others = self.table.others(i);
            // Another round starts with others.
            let start = self.round % others.len().max(1);
            others.rotate_left(start);
            for other in others {
                if self.tries >= MAX_ROWS {
                    return false;
                }
                let before = std::mem::replace(&mut row[i], other);
                let is_done = match self.attempt(row) {
                    Attempt::Fits => true,
                    Attempt::Breaks(why) => self.known.insert(why) && self.search(row),
                    Attempt::Fails => false,
                };
                if is_done {
                    return true;
                }
                row[i] = before;
            }
        }
        false
    }
}

fn put(insert: &mut Statement, row: &Row) -> rusqlite::Result<()> {
    for (value, i) in row.iter().zip(1..) {
        bind(insert, i, value)?;
    }
    insert.raw_execute().map(|_| ())
}

/// What is in a column of this type if nothing says what should be there.
fn usual(ty: Stored) -> Value {
    match ty {
        Stored::Int => Value::Int(INT),
        Stored::Float => Value::Float(INT as f64),
        Stored::Text => Value::Text(TEXT.to_string()),
        Stored::Bytes => Value::Bytes(TEXT.into()),
    }
}

/// The value as a column of this type has it.
pub fn in_column(value: &Value, ty: Stored) -> Option<Value> {
    Some(match (ty, value) {
        (Stored::Int, Value::Int(_) | Value::Bool(_)) | (Stored::Float, Value::Float(_)) => {
            value.clone()
        }
        (Stored::Int, Value::Float(float)) if float.fract() == 0.0 => Value::Int(*float as i64),
        (Stored::Float, Value::Int(int)) => Value::Float(*int as f64),
        (Stored::Int, Value::Decimal(text)) => Value::Int(text.parse().ok()?),
        (Stored::Float, Value::Decimal(text)) => Value::Float(text.parse().ok()?),
        // This is how it is sent, too.
        (
            Stored::Text,
            Value::Date(_) | Value::Time(_) | Value::Decimal(_) | Value::Json(_) | Value::Text(_),
        ) => value.clone(),
        (Stored::Bytes, Value::Bytes(_)) => value.clone(),
        _ => return None,
    })
}
