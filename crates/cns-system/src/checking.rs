//! Tells while compiling what a database would say about a query. See `docs/queries.md`.

use std::path::Path;

use cns_vm::{Query, Refused, SqlError, Value, Wants};

use crate::rows::{self, Schema};
pub use crate::rows::{INT, TEXT};
use crate::sql::{Dialect, render};
pub use crate::sqlite::Look;
use crate::sqlite::{Kind, Simulated, Sqlite};
use crate::trying;
pub use crate::trying::{Example, Misfit, Null, Seen, Stored, Tried, Wanted};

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
pub struct Tables {
    database: Sqlite,
    /// Those that can get rows to try something out.
    schema: Schema,
}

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
    /// In the words of the database.
    pub why: String,
    /// The name of something that is not there.
    pub missing: Option<Missing>,
    pub grammar: Option<Grammar>,
    /// Whether it is in what is written, and not in how many values or columns there are.
    pub is_about_words: bool,
    /// The text of the query as SQLite got it, and where it is wrong in there.
    pub text: String,
    pub at: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grammar {
    Wrong,
    /// Something is missing at the end.
    NotComplete,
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
            Ok(_) => Ok(Tables {
                schema: rows::schema(&database).unwrap_or_default(),
                database,
            }),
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

    /// Looks at a query without carrying it out. Without columns, it gives no rows. Nothing comes back if this
    /// only depends on what other queries have done before.
    pub fn look_at(&self, texts: &[&str], values: &[Value]) -> Result<Option<Look>, Mistake> {
        let query = Query {
            wants: Wants::AllRows,
            texts: texts.to_vec(),
            values,
            room: 0,
            max_text: 0,
            steps: WORK,
        };
        let error = match self.database.look_at(&query, NOW) {
            Ok(look) => return Ok(Some(look)),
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
        Err(Mistake::new(
            why.to_string(),
            &text,
            self.database.wrong_at(),
        ))
    }

    /// Carries out a query on rows that are made up, and undoes everything. `wanted` says for each column what the
    /// program needs. Nothing comes back if nobody can say what happens.
    pub fn try_out(
        &self,
        look: &Look,
        texts: &[&str],
        examples: &[Example],
        wanted: &[Option<Wanted>],
    ) -> Option<Tried> {
        trying::try_out(
            &self.database,
            &self.schema,
            look,
            texts,
            examples,
            wanted,
            NOW,
        )
    }

    /// All tables and views, each with the names of its columns.
    pub fn all(&self) -> Vec<(String, Vec<String>)> {
        self.database.tables().unwrap_or_default()
    }
}

impl Mistake {
    /// One of which only the words of the database are known.
    pub(crate) fn other(why: String, text: String) -> Self {
        Mistake {
            why,
            missing: None,
            grammar: None,
            is_about_words: false,
            text,
            at: None,
        }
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
        let grammar = match why.as_str() {
            "incomplete input" => Some(Grammar::NotComplete),
            _ if why.ends_with(": syntax error") => Some(Grammar::Wrong),
            _ => None,
        };
        let mut starts = ["ambiguous column name: ", "misuse of aggregate"].iter();
        Mistake {
            is_about_words: missing.is_some()
                || grammar.is_some()
                || starts.any(|start| why.starts_with(start)),
            why,
            missing,
            grammar,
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
        let mistake = tables.look_at(&[query], &[]).err().unwrap();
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
        let columns = |query| {
            let look = tables.look_at(&[query], &[]).unwrap()?;
            Some(
                look.columns
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
        };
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

    /// Tries a query out with the steps, for a program that wants each column to be a value. `${...}` stands for
    /// one of these texts.
    fn tried(steps: &[&str], query: &str, values: &[&str]) -> Option<Tried> {
        let Ok(tables) = Tables::make(steps) else {
            panic!("the steps are right")
        };
        let texts: Vec<&str> = query.split("${}").collect();
        let examples = values.iter().enumerate().map(|(i, value)| {
            let [equal, less, more] =
                [value, "cnr", "cnt"].map(|text| Value::Text(text.to_string()));
            Example {
                equal,
                less,
                more,
                same: values[..i]
                    .iter()
                    .position(|other| other == value)
                    .unwrap_or(i),
            }
        });
        let examples: Vec<Example> = examples.collect();
        let values: Vec<Value> = examples.iter().map(|all| all.equal.clone()).collect();
        let look = tables.look_at(&texts, &values).unwrap()?;
        let before = tables.all();
        let any = Wanted {
            types: vec![Stored::Int, Stored::Float, Stored::Text],
            can_be_null: false,
        };
        let wanted = vec![Some(any); look.columns.len()];
        let tried = tables.try_out(&look, &texts, &examples, &wanted);
        // Nothing of it stays.
        assert_eq!(tables.all(), before);
        for (table, _) in before {
            let count = format!("select 'x' from {table}");
            let count = tables.database.with(|connection| {
                let mut count = connection.prepare(&count)?;
                let rows = count.query_map((), |_| Ok(()))?;
                Ok::<_, rusqlite::Error>(rows.count())
            });
            assert_eq!(count.unwrap(), 0, "{query}");
        }
        tried
    }

    const SHOP: [&str; 4] = [
        "create table items (name text primary key, count int not null check (count > 2000), price text) strict",
        "create table orders (id integer primary key, item text not null references items, day text, \
         state text not null check (state in ('open', 'paid')), check ((state = 'paid') = (day is not null))) strict",
        "create view paid as select * from orders where state = 'paid'",
        // To make a row for this takes some tries.
        "create table all_rules (id integer primary key, a int not null check (a >= 0 and a <> 1007), \
         b text not null check (length(b) = 1), c int not null check (c <> a and c in (4, 5)), \
         d text unique check (d like 'x%y'), check (c = 4 or b = 'A' or d is null)) strict",
    ];

    #[test]
    fn what_can_be_null() {
        let column =
            |table: &str, column: &str| Some(Null::Column(table.to_string(), column.to_string()));
        let missing = |table: &str| Some(Null::Missing(table.to_string()));
        for (query, values, expected) in [
            ("select name from items", &[] as &[&str], None),
            ("select price from items", &[], column("items", "price")),
            ("select price from items where price is not null", &[], None),
            ("select price from items where price > '2'", &[], None),
            ("select coalesce(price, '0') from items", &[], None),
            (
                "select price || 'x' from items where count > 2500",
                &[],
                column("items", "price"),
            ),
            ("select sum(count) from items", &[], missing("items")),
            ("select sum(count) from items group by name", &[], None),
            ("select count(*) from items", &[], None),
            (
                "select o.id from items i left join orders o on o.item = i.name",
                &[],
                missing("orders"),
            ),
            (
                "select count from orders left join items on item = name",
                &[],
                None,
            ),
            ("select day from orders", &[], column("orders", "day")),
            ("select day from orders where state = 'paid'", &[], None),
            ("select day from orders where state = ${}", &["paid"], None),
            ("select day from paid", &[], None),
            (
                "select id from orders where item = ${} and day is null",
                &["tea"],
                None,
            ),
            // This depends on what is in the columns, so nobody says anything.
            (
                "select date(day) from orders where state = 'paid'",
                &[],
                None,
            ),
            ("select date(${})", &["tea"], None),
            (
                "select case item when 'tea' then 1 end from orders",
                &[],
                None,
            ),
            ("select 1 / (count - 5000) from items", &[], None),
            // The same variable cannot be two values.
            (
                "select price from items where name < ${} and name = ${}",
                &["a", "a"],
                None,
            ),
            ("select c from all_rules", &[], None),
            ("select max(a) from all_rules", &[], missing("all_rules")),
            (
                "select d from all_rules where c = 5 and b <> 'A'",
                &[],
                column("all_rules", "d"),
            ),
        ] {
            let Some(Tried::Seen(seen)) = tried(&SHOP, query, values) else {
                panic!("{query}")
            };
            assert_eq!(seen[0].null, expected, "{query}");
        }
    }

    #[test]
    fn values_that_do_not_fit() {
        let misfit = |column: Option<(&str, &str)>, value| {
            let column = column.map(|(name, ty)| (name.to_string(), ty.to_string()));
            Some(Tried::Misfit(Misfit { column, value }))
        };
        let count = Some(("items.count", "INT"));
        let id = Some(("orders.id", "INTEGER"));
        for (query, values, expected) in [
            (
                "insert into items (name, count) values (${}, ${})",
                &["a", "b"] as &[&str],
                misfit(count, Some(1)),
            ),
            (
                "insert into items (name, count) values ('a', 'b')",
                &[],
                misfit(count, None),
            ),
            (
                "update items set count = ${} where name = ${}",
                &["a", "a"],
                misfit(count, Some(0)),
            ),
            ("update items set count = name", &[], misfit(count, None)),
            (
                "insert into orders (id, item, state) values (${}, 'a', 'open')",
                &["a"],
                misfit(id, Some(0)),
            ),
            (
                "delete from items where name in (select name from items limit ${})",
                &["a"],
                misfit(None, Some(0)),
            ),
            (
                "insert into items (name, count) values (${}, 5000)",
                &["a"],
                Some(Tried::Seen(vec![])),
            ),
            // It can be a number, and then this finds something.
            (
                "delete from items where count = ${}",
                &["a"],
                Some(Tried::Seen(vec![])),
            ),
        ] {
            assert_eq!(tried(&SHOP, query, values), expected, "{query}");
        }
        let loose = tried(&SHOP, "create table more (a int)", &[]);
        assert!(matches!(loose, Some(Tried::Fails(why)) if why.contains("has to be strict")));
    }
}
