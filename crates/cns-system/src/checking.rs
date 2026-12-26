//! Tells while compiling what a database would say about a query. See `docs/queries.md`.

use std::path::Path;

use cns_vm::{Query, Refused, SqlError, Value, Wants};

use crate::sql::{Dialect, render};
use crate::sqlite::{Kind, Simulated, Sqlite};

/// How much a step can do, in instructions of SQLite. This takes less than a second.
const WORK: u64 = 5_000_000;

/// How many bytes SQLite can use in a program that only looks for mistakes.
const MEMORY: usize = 128 << 20;

/// The time in this database. It does not matter which one, but it is always the same.
const NOW: i64 = 946_684_800_000_000;

/// From now on, SQLite cannot write any file in this program, and has only so much memory. For all that
/// only looks for mistakes: a step can do anything that SQL can, and nobody has said yet that it may run.
/// This cannot be taken back, so a program that uses databases itself has to do without it.
pub fn only_check() -> Result<(), String> {
    let limit = || {
        let connection = rusqlite::Connection::open_in_memory()?;
        let pragma = format!("pragma hard_heap_limit = {MEMORY}");
        connection.query_row(&pragma, (), |row| row.get::<_, i64>(0))
    };
    match limit() {
        Ok(limit) if limit > 0 => Ok(()),
        Ok(_) => Err("SQLite has no limit for its memory".to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// The tables of a program, as they are after its steps.
pub struct Tables(Sqlite);

/// Why there are no tables.
pub enum NoTables {
    /// This step is wrong. They are counted from 1.
    Step(usize, Mistake),
    /// All together lead to something that cannot be.
    Together(String),
    /// Nobody can say, for example because it would take too long.
    Unknown,
}

/// What is wrong with a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mistake {
    /// In the words of SQLite.
    pub why: String,
    /// The name of something that is not there.
    pub missing: Option<Missing>,
    /// The text of the query as SQLite got it, and where it is wrong in there.
    pub text: String,
    pub at: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missing {
    Table(String),
    /// Can have the name of a table in front, as in `items.name`.
    Column(String),
    Function(String),
}

impl Tables {
    /// Makes a database that is only in memory, and carries out these steps.
    pub fn make(steps: &[&str]) -> Result<Tables, NoTables> {
        let database = Simulated::new(0)
            .and_then(|simulated| Sqlite::open(Path::new(":memory:"), Kind::Check(&simulated)));
        let database = database.map_err(|_| NoTables::Unknown)?;
        match database.carry_out_steps(steps, NOW, WORK) {
            Ok(_) => Ok(Tables(database)),
            Err((position, Refused::Error(error))) => {
                let (_, why) = error.parts();
                Err(match (position, error.clone()) {
                    (_, SqlError::Failed(why)) if has_no_room(&why) => NoTables::Unknown,
                    (Some(position), SqlError::Exists(what)) => {
                        let why = format!("there are already rows with the same {what}");
                        NoTables::Step(position, Mistake::new(why, steps[position - 1], None))
                    }
                    (Some(position), _) => {
                        let at = database.wrong_at();
                        let mistake = Mistake::new(why.to_string(), steps[position - 1], at);
                        NoTables::Step(position, mistake)
                    }
                    (None, _) => NoTables::Together(why.to_string()),
                })
            }
            Err(_) => Err(NoTables::Unknown),
        }
    }

    /// The names of the columns that a query gives, without carrying it out. There are none if it gives no
    /// rows. Nothing comes back if this only depends on what other queries have done before.
    pub fn columns(
        &self,
        texts: &[&str],
        values: &[Value],
    ) -> Result<Option<Vec<String>>, Mistake> {
        let query = Query {
            wants: Wants::AllRows,
            texts: texts.to_vec(),
            values,
            room: 0,
            max_text: 0,
            steps: WORK,
        };
        let error = match self.0.columns(&query, NOW) {
            Ok(columns) => return Ok(Some(columns)),
            Err(Refused::Error(error)) => error,
            Err(_) => return Ok(None),
        };
        let (_, why) = error.parts();
        // For "already exists": another query can have removed it before.
        if has_no_room(why)
            || why.contains("already exists")
            || why.starts_with("duplicate column name")
        {
            return Ok(None);
        }
        let text = render(Dialect::Sqlite, texts, values);
        let text = text.map_or(String::new(), |(text, _)| text);
        Err(Mistake::new(why.to_string(), &text, self.0.wrong_at()))
    }

    /// All tables and views, each with the names of its columns.
    pub fn all(&self) -> Vec<(String, Vec<String>)> {
        self.0.tables().unwrap_or_default()
    }
}

impl Mistake {
    /// Whether it is in what is written, and not in how many values or columns there are.
    pub fn is_about_words(&self) -> bool {
        let why = self.why.as_str();
        let starts = ["ambiguous column name: ", "misuse of aggregate"];
        self.missing.is_some()
            || why.ends_with(": syntax error")
            || why == "incomplete input"
            || starts.iter().any(|start| why.starts_with(start))
    }

    fn new(why: String, text: &str, at: Option<usize>) -> Self {
        let after = |start: &str| why.strip_prefix(start);
        let missing = if let Some(name) = after("no such table: ") {
            Some(Missing::Table(own_name(name)))
        } else if let Some(name) = after("no such column: ") {
            // It can go on with a guess what it should have been.
            let end = match name.strip_prefix('"').and_then(|name| name.find('"')) {
                Some(end) => end + 2,
                None => name.find(" - ").unwrap_or(name.len()),
            };
            Some(Missing::Column(name[..end].to_string()))
        } else if let Some(name) = after("no such function: ") {
            Some(Missing::Function(name.to_string()))
        } else {
            let (_, name) = why.split_once(" has no column named ").unwrap_or_default();
            (!name.is_empty()).then(|| Missing::Column(name.to_string()))
        };
        Mistake {
            why,
            missing,
            text: text.to_string(),
            at,
        }
    }
}

/// Whether there was too little memory, which says nothing about what is written.
fn has_no_room(why: &str) -> bool {
    matches!(why, "database or disk is full" | "out of memory")
}

/// SQLite can put the name of the only database in front.
fn own_name(table: &str) -> String {
    table.strip_prefix("main.").unwrap_or(table).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: [&str; 2] = [
        "create table items (name text primary key, count int not null) strict",
        "create view many as select name from items where count > 10",
    ];

    fn missing(query: &str) -> (Option<Missing>, Option<usize>) {
        let Ok(tables) = Tables::make(&STEPS) else {
            panic!("the steps are right")
        };
        let mistake = tables.columns(&[query], &[]).unwrap_err();
        (mistake.missing, mistake.at)
    }

    #[test]
    fn names_that_are_not_there() {
        let column = |name: &str| Some(Missing::Column(name.to_string()));
        let table = |name: &str| Some(Missing::Table(name.to_string()));
        assert_eq!(
            missing("select cuont from items"),
            (column("cuont"), Some(7))
        );
        assert_eq!(
            missing("select i.cuont from items i"),
            (column("i.cuont"), Some(7))
        );
        assert_eq!(
            missing("select \"tea\" from items"),
            (column("\"tea\""), Some(7))
        );
        assert_eq!(
            missing("insert into items (nam) values ('a')"),
            (column("nam"), None)
        );
        assert_eq!(
            missing("update items set cuont = 1"),
            (column("cuont"), None)
        );
        assert_eq!(missing("select * from itms"), (table("itms"), None));
        assert_eq!(missing("select * from main.itms"), (table("itms"), None));
        let function = Some(Missing::Function("cuont".to_string()));
        assert_eq!(missing("select cuont(*) from items"), (function, Some(7)));
        assert_eq!(missing("selct 1"), (None, Some(0)));
    }

    #[test]
    fn tables_and_their_columns() {
        let Ok(tables) = Tables::make(&STEPS) else {
            panic!("the steps are right")
        };
        let names = |names: &[&str]| {
            names
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>()
        };
        let expected = [
            ("items".to_string(), names(&["name", "count"])),
            ("many".to_string(), names(&["name"])),
        ];
        assert_eq!(tables.all(), expected);
        let columns = |query| tables.columns(&[query], &[]).unwrap();
        assert_eq!(
            columns("select *, 1 as one from items"),
            Some(names(&["name", "count", "one"]))
        );
        assert_eq!(columns("delete from items"), Some(names(&[])));
        // It can be gone by then.
        assert_eq!(columns("create table items (n int) strict"), None);
        // Nothing of all this has happened.
        assert_eq!(tables.all(), expected);
    }

    #[test]
    fn steps_that_do_not_work() {
        let wrong = |steps: &[&str]| match Tables::make(steps) {
            Ok(_) => panic!("this works"),
            Err(NoTables::Step(position, mistake)) => (position, mistake.why, mistake.at),
            Err(NoTables::Together(why)) => (0, why, None),
            Err(NoTables::Unknown) => (0, "unknown".to_string(), None),
        };
        let syntax = "near \"tabel\": syntax error".to_string();
        assert_eq!(wrong(&[STEPS[0], "create tabel a"]), (2, syntax, Some(7)));
        let (at, why, _) = wrong(&["create table a (n int)"]);
        assert!(at == 1 && why.contains("has to be strict"), "{why}");
        let endless = "insert into items with recursive c(n) as (select 1 union all select n + 1 from c) \
                       select n, n from c";
        assert_eq!(wrong(&[STEPS[0], endless]).1, "unknown");
        let keys = [
            "create table a (n int primary key) strict",
            "create table b (n int references a) strict",
            "insert into b values (1)",
        ];
        let (at, why, _) = wrong(&keys);
        assert!(
            at == 0 && why.contains("would refer to one in `a`"),
            "{why}"
        );
    }
}
