//! Tells while compiling what a server would say about a query. See `docs/queries.md`.
//!
//! The tables are in a new database there, which is gone afterwards. No query of the program runs, as it could do
//! anything that its user may do. The server only reads it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use cns_vm::{Refused, SqlError, Value, Wants};

use crate::checking::{Grammar, Missing, Mistake, NoTables};
use crate::postgres::number_type;
use crate::servers::{Described, Gives, Place, Prepared, Wrong, WrongKind, our_query};
use crate::sql::render;
use crate::test_servers::{Open, TestServer, at_most};
use crate::trying::Null;
use crate::words::{Token, tokens};

/// All columns that a program can use. The first two values are what a server calls the table and the column in a
/// description. The last one says whether the table allows `null`, and nothing in it speaks against that: no rule and
/// no trigger that could make something else of it.
const COLUMNS_IN_POSTGRES: &str = "\
    select c.oid::bigint::text, a.attnum::text, c.relname::text, a.attname::text, c.relkind in ('r', 'p') \
    and not a.attnotnull and not t.typnotnull and a.attgenerated = '' \
    and not exists (select from pg_constraint k where k.conrelid = c.oid and k.contype = 'c' and a.attnum = any(k.conkey)) \
    and not exists (select from pg_trigger g where g.tgrelid = c.oid and not g.tgisinternal) \
    from pg_class c join pg_namespace n on n.oid = c.relnamespace \
    join pg_attribute a on a.attrelid = c.oid join pg_type t on t.oid = a.atttypid \
    where c.relkind in ('r', 'p', 'v', 'm', 'f') and a.attnum > 0 and not a.attisdropped \
    and n.nspname not in ('information_schema', 'cns_simulated') and n.nspname not like 'pg\\_%' \
    and c.relname <> 'cns_steps' order by c.relname, c.oid, a.attnum";
const COLUMNS_IN_MYSQL: &str = "\
    select c.table_name, c.column_name, c.table_name, c.column_name, t.table_type = 'BASE TABLE' \
    and c.is_nullable = 'YES' and c.generation_expression = '' \
    and not exists (select 1 from information_schema.triggers g \
    where g.event_object_schema = c.table_schema and g.event_object_table = c.table_name) \
    and not exists (select 1 from information_schema.table_constraints k \
    join information_schema.check_constraints r using (constraint_schema, constraint_name) \
    where k.table_schema = c.table_schema and k.table_name = c.table_name \
    and locate(concat('`', c.column_name, '`'), r.check_clause) > 0) \
    from information_schema.columns c join information_schema.tables t using (table_schema, table_name) \
    where c.table_schema = database() and c.table_name <> 'cns_steps' order by c.table_name, c.ordinal_position";

/// The tables in MySQL to which others refer.
const REFERRED_TO: &str = "\
    select distinct referenced_table_name from information_schema.key_column_usage \
    where table_schema = database() and referenced_table_name is not null";

/// With one of these words, a query can leave out the rows with `null`, or has them from somebody else.
const CONDITIONS: [&str; 17] = [
    "where",
    "having",
    "join",
    "straight_join",
    "natural",
    "intersect",
    "except",
    "values",
    "insert",
    "update",
    "delete",
    "replace",
    "merge",
    "returning",
    "tablesample",
    "partition",
    "call",
];

/// These are `null` if there are no rows.
const SUMS: [&str; 6] = ["sum", "avg", "min", "max", "string_agg", "group_concat"];

/// The tables of a program, as they are on a server after its steps.
pub struct ServerTables {
    server: Rc<TestServer>,
    database: String,
    /// Nothing once this is over.
    connection: RefCell<Option<Open>>,
    /// What a description calls them, and what they are.
    columns: HashMap<(String, String), Column>,
    /// All tables and views, each with the names of its columns.
    all: Vec<(String, Vec<String>)>,
    referred_to: Vec<String>,
}

struct Column {
    table: String,
    name: String,
    can_be_null: bool,
}

/// What a server says about a query that works.
pub struct Look {
    pub columns: Vec<Given>,
    /// A text that does not fit where it is: which value it is, and the type that the server wants.
    pub misfit: Option<(usize, &'static str)>,
}

/// A column that a query gives.
pub struct Given {
    pub name: String,
    /// What its values are. Nothing if this does not say what the program will get.
    pub gives: Option<Gives>,
    /// How it can be `null`, if that is certain.
    pub null: Option<Null>,
    /// Whether it is a column of a table as it is.
    pub is_own: bool,
}

impl ServerTables {
    /// Makes a new database on the server, and carries out these steps in it.
    pub fn make(server: &Rc<TestServer>, steps: &[&str]) -> Result<ServerTables, NoTables> {
        let unknown = |refused: Refused| {
            server.note_problem(&crate::test_servers::why_not(refused));
            NoTables::Unknown
        };
        let mut tables = ServerTables {
            server: Rc::clone(server),
            database: server.make().map_err(unknown)?,
            connection: RefCell::default(),
            columns: HashMap::new(),
            all: Vec::new(),
            referred_to: Vec::new(),
        };
        let target = Arc::new(server.target.with_database(&tables.database));
        let mut connection = Open::to(&target, &Arc::default()).map_err(|e| unknown(e.into()))?;
        if let Err(refused) = connection.catch_up(steps, at_most()) {
            let wrong = connection.last_wrong();
            return Err(match refused {
                Refused::Error(SqlError::Failed(why)) => tables.wrong_step(&why, steps, wrong),
                refused => unknown(refused),
            });
        }
        *tables.connection.get_mut() = Some(connection);
        tables.read_columns().map_err(unknown)?;
        Ok(tables)
    }

    /// `why` starts with the number of the step.
    fn wrong_step(&self, why: &str, steps: &[&str], wrong: Option<Wrong>) -> NoTables {
        let found = why.strip_prefix("step ").and_then(|rest| {
            let (position, why) = rest.split_once(": ")?;
            let position: usize = position.parse().ok()?;
            Some((position, why, *steps.get(position.checked_sub(1)?)?))
        });
        match found {
            Some((position, why, step)) => {
                NoTables::Step(position, self.mistake(why, step.to_string(), wrong))
            }
            None => NoTables::Together(self.without_database(why)),
        }
    }

    fn read_columns(&mut self) -> Result<(), Refused> {
        let is_mysql = self.server.is_mysql();
        let Some(connection) = self.connection.get_mut() else {
            return Ok(());
        };
        let ask = if is_mysql {
            COLUMNS_IN_MYSQL
        } else {
            COLUMNS_IN_POSTGRES
        };
        let found = connection.look_up(&[ask], &[], at_most())?;
        for row in found.chunks(5) {
            let [
                Value::Text(table_id),
                Value::Text(column_id),
                Value::Text(table),
                Value::Text(name),
                can_be_null,
            ] = row
            else {
                continue;
            };
            let column = Column {
                table: table.clone(),
                name: name.clone(),
                can_be_null: matches!(can_be_null, Value::Bool(true) | Value::Int(1)),
            };
            match self.all.last_mut() {
                Some((last, columns)) if last == table => columns.push(name.clone()),
                _ => self.all.push((table.clone(), vec![name.clone()])),
            }
            let id = (table_id.clone(), column_id.clone());
            self.columns.insert(id, column);
        }
        if is_mysql {
            let found = connection.look_up(&[REFERRED_TO], &[], at_most())?;
            self.referred_to = found
                .into_iter()
                .filter_map(|table| match table {
                    Value::Text(table) => Some(table),
                    _ => None,
                })
                .collect();
        }
        Ok(())
    }

    /// All tables and views, each with the names of its columns.
    pub fn all(&self) -> &[(String, Vec<String>)] {
        &self.all
    }

    pub fn name(&self) -> &'static str {
        self.server.name()
    }

    pub fn is_mysql(&self) -> bool {
        self.server.is_mysql()
    }

    /// Lets the server read a query. Nothing comes back if it does not say anything about it.
    pub fn look_at(
        &self,
        texts: &[&str],
        values: &[Value],
        in_transaction: bool,
    ) -> Result<Option<Look>, Mistake> {
        let dialect = self.server.target.dialect;
        let query = our_query(Wants::AllRows, texts, values);
        let prepared = Prepared::new(dialect, &query, in_transaction).map_err(|error| {
            let text = render(dialect, texts, values).map_or(String::new(), |(text, _)| text);
            self.mistake(error.parts().1, text, None)
        })?;
        let mut connection = self.connection.borrow_mut();
        let Some(connection) = connection.as_mut() else {
            return Ok(None);
        };
        connection.last_wrong();
        let description = match connection.look_at(&prepared, at_most()) {
            Ok(description) => description,
            Err(Refused::Error(SqlError::Failed(why) | SqlError::NotAllowed(why))) => {
                let wrong = connection.last_wrong();
                if let Some(Wrong {
                    kind: WrongKind::CannotRead,
                    ..
                }) = wrong
                {
                    return Ok(None);
                }
                return Err(self.mistake(&why, prepared.text, wrong));
            }
            // Without an answer, nothing that comes from this can be trusted.
            Err(refused) => {
                self.server
                    .note_problem(&crate::test_servers::why_not(refused));
                return Ok(None);
            }
        };
        let shape = Shape::of(tokens(dialect, &prepared.text));
        let misfit = description.places.iter().zip(values).enumerate();
        let misfit = misfit.filter_map(|(i, (place, value))| {
            let Value::Text(text) = value else {
                return None;
            };
            // Whoever writes that it becomes a number knows what is in it.
            let after = texts.get(i + 1).map_or("", |text| text.trim_start());
            let before = texts[i].trim_end().to_ascii_lowercase();
            let is_meant = after.starts_with("::") || before.ends_with("cast(");
            let fits = is_meant || text.parse::<f64>().is_ok();
            number_type(*place).filter(|_| !fits).map(|ty| (i, ty))
        });
        let misfit = misfit.into_iter().next();
        let columns = description.columns.unwrap_or_default();
        let count = columns.len();
        let columns = columns.into_iter().enumerate();
        let columns = columns.map(|(i, column)| self.given(column, &shape, (i, count)));
        Ok(Some(Look {
            columns: columns.collect(),
            misfit,
        }))
    }

    fn given(&self, column: Described, shape: &Shape, (at, count): (usize, usize)) -> Given {
        let own = column.from.and_then(|from| self.columns.get(&from));
        let null = match own {
            Some(own) if own.can_be_null && column.can_be_null && !shape.has_condition => {
                Some(Null::Column(own.table.clone(), own.name.clone()))
            }
            // Only MySQL says this. The rows of the other table can be missing, unless each one refers to one of them.
            Some(own)
                if self.is_mysql()
                    && column.can_be_null
                    && !own.can_be_null
                    && shape.has_only_left_joins
                    && !self.referred_to.contains(&own.table)
                    && shape.is_joined(&own.table) =>
            {
                Some(Null::Missing(own.table.clone()))
            }
            Some(_) => None,
            None if shape.is_sum(at, count) && self.has_table(&shape.first_table) => {
                Some(Null::Nothing)
            }
            None => None,
        };
        // MySQL chooses the type of a value without one when the query runs.
        let is_open = self.is_mysql() && own.is_none() && shape.has_open_place;
        Given {
            name: column.name,
            gives: column.gives.filter(|_| !is_open),
            null,
            is_own: own.is_some(),
        }
    }

    fn has_table(&self, name: &str) -> bool {
        let mut all = self.all.iter();
        all.any(|(table, _)| table.eq_ignore_ascii_case(name))
    }

    fn mistake(&self, why: &str, text: String, wrong: Option<Wrong>) -> Mistake {
        let why = self.without_database(why);
        let Some(wrong) = wrong else {
            return Mistake::other(why, text);
        };
        let at = match &wrong.place {
            Place::Unknown => None,
            Place::Character(position) => {
                let mut all = text.char_indices().map(|(at, _)| at);
                Some(all.nth(position.saturating_sub(1)).unwrap_or(text.len()))
            }
            Place::Rest(rest) if text.ends_with(rest.as_str()) => Some(text.len() - rest.len()),
            Place::Rest(rest) => text.find(rest.as_str()),
        };
        let name = wrong.name.map(|name| self.without_database(&name));
        let name = name.or_else(|| Some(name_at(&text, at?)).filter(|name| !name.is_empty()));
        let is_end = at.is_some_and(|at| text[at..].trim().is_empty());
        let mut mistake = Mistake::other(why, text);
        mistake.is_about_words = !matches!(wrong.kind, WrongKind::Other);
        match (wrong.kind, name) {
            (WrongKind::NoTable, Some(name)) => mistake.missing = Some(Missing::Table(name)),
            (WrongKind::NoColumn, Some(name)) => mistake.missing = Some(Missing::Column(name)),
            (WrongKind::NoFunction, Some(name)) => mistake.missing = Some(Missing::Function(name)),
            (WrongKind::Grammar, _) if is_end => mistake.grammar = Some(Grammar::NotComplete),
            (WrongKind::Grammar, _) => mistake.grammar = Some(Grammar::Wrong),
            _ => {}
        }
        mistake.at = at.filter(|_| !is_end);
        mistake
    }

    /// The name of the new database says nothing to anybody.
    fn without_database(&self, why: &str) -> String {
        let name = &self.database;
        why.replace(&format!("`{name}`."), "")
            .replace(&format!("{name}."), "")
    }
}

impl Drop for ServerTables {
    fn drop(&mut self) {
        // Nobody can be in it when it goes.
        drop(self.connection.get_mut().take());
        // If this fails, the next program does it.
        let _ = self.server.remove(&self.database);
    }
}

/// The name that starts here, with the one of its table.
fn name_at(text: &str, at: usize) -> String {
    let is_in_name = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let mut quoted = false;
    let rest = &text[at..];
    let end = rest.find(|c| {
        quoted ^= c == '"';
        c != '"' && !quoted && !is_in_name(c)
    });
    rest[..end.unwrap_or(rest.len())].to_string()
}

/// What the words of a query say about `null`. In doubt, they say nothing.
#[derive(Default)]
struct Shape {
    has_condition: bool,
    has_only_left_joins: bool,
    /// Whether there is a place for a value of which only the run says the type, and it can be in what comes out.
    has_open_place: bool,
    /// The first one after `from`.
    first_table: String,
    /// All after a `join`.
    joined: Vec<String>,
    /// For each column whether it is the sum of all rows, or something like it. Empty if this is about something else.
    sums: Vec<bool>,
}

impl Shape {
    fn of(tokens: Vec<Token>) -> Self {
        let word = |at: usize| match tokens.get(at) {
            Some(Token::Word(word)) => word.as_str(),
            _ => "",
        };
        let name = |at: usize| match tokens.get(at) {
            Some(Token::Word(name) | Token::Name(name)) => name.clone(),
            _ => String::new(),
        };
        let count = |wanted: &str| (0..tokens.len()).filter(|at| word(*at) == wanted).count();
        let has = |wanted: &str| count(wanted) > 0;
        // In MySQL, there can be code in a comment.
        let is_odd = tokens.contains(&Token::NoComment);
        let has_condition = is_odd || CONDITIONS.iter().any(|word| has(word));
        let is_simple = !is_odd && word(0) == "select" && count("select") == 1;

        let joins: Vec<usize> = (0..tokens.len()).filter(|at| word(*at) == "join").collect();
        let is_left = |at: &usize| {
            let before = at.checked_sub(if at.checked_sub(1).map(word) == Some("outer") {
                2
            } else {
                1
            });
            before.map(word) == Some("left")
        };
        let others = CONDITIONS.iter().filter(|word| **word != "join");
        let from = first_from(&tokens);
        let is_cast = |at: usize| at > 1 && word(at - 2) == "cast" && word(at + 1) == "as";
        let is_open = |at: usize| tokens[at] == Token::Place && !is_cast(at);
        let mut shape = Shape {
            has_condition,
            has_only_left_joins: is_simple
                && !joins.is_empty()
                && joins.iter().all(is_left)
                && !others.into_iter().any(|word| has(word)),
            has_open_place: (0..tokens.len())
                .any(|at| is_open(at) && (!is_simple || from.is_none_or(|from| at < from))),
            joined: joins.iter().map(|at| name(at + 1)).collect(),
            ..Shape::default()
        };
        let Some(from) = from.filter(|_| is_simple) else {
            return shape;
        };
        let is_grouped = ["group", "having", "over", "union", "right", "full"];
        // A function always gives the same rows, and there can be some.
        if is_grouped.iter().any(|word| has(word))
            || tokens.get(from + 2) == Some(&Token::Sign('('))
        {
            return shape;
        }
        shape.first_table = name(from + 1);
        let mut depth = 0;
        let columns = tokens[1..from].split(|token| {
            depth += match token {
                Token::Sign('(') => 1,
                Token::Sign(')') => -1,
                _ => 0,
            };
            depth == 0 && *token == Token::Sign(',')
        });
        shape.sums = columns.map(is_sum).collect();
        shape
    }

    fn is_sum(&self, at: usize, count: usize) -> bool {
        // With a `*`, there are more.
        self.sums.len() == count && self.sums[at]
    }

    fn is_joined(&self, table: &str) -> bool {
        let mut same = self.joined.iter();
        same.any(|name| name.eq_ignore_ascii_case(table))
            && !self.first_table.eq_ignore_ascii_case(table)
    }
}

/// Where the `from` of the first `select` is.
fn first_from(tokens: &[Token]) -> Option<usize> {
    let mut depth = 0;
    tokens.iter().position(|token| {
        depth += match token {
            Token::Sign('(') => 1,
            Token::Sign(')') => -1,
            _ => 0,
        };
        depth == 0 && *token == Token::Word("from".to_string())
    })
}

/// Whether this is such as `sum(count) as total`, and nothing around it.
fn is_sum(column: &[Token]) -> bool {
    let [Token::Word(first), Token::Sign('('), rest @ ..] = column else {
        return false;
    };
    let mut depth = 1;
    let end = rest.iter().position(|token| {
        depth += match token {
            Token::Sign('(') => 1,
            Token::Sign(')') => -1,
            _ => 0,
        };
        depth == 0
    });
    let is_name = match end.map(|end| &rest[end + 1..]) {
        Some([] | [Token::Word(_) | Token::Name(_)]) => true,
        Some([Token::Word(word), Token::Word(_) | Token::Name(_)]) => word == "as",
        _ => false,
    };
    is_name && SUMS.contains(&first.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::Dialect;

    fn shape(dialect: Dialect, text: &str) -> Shape {
        Shape::of(tokens(dialect, text))
    }

    #[test]
    fn a_sum_of_no_rows_is_null() {
        for (query, expected) in [
            ("select sum(count) from items", &[true] as &[bool]),
            (
                "select sum(count) as total, count(*) from items where name = $1",
                &[true, false],
            ),
            (
                "select max(lower(name)) \"last\", 1, min(price) low from items",
                &[true, false, true],
            ),
            ("select coalesce(sum(count), 0) from items", &[false]),
            ("select sum(count) + 1 from items", &[false]),
            ("select sum(count) over () from items", &[]),
            (
                "select sum(count) filter (where count > 1) from items",
                &[false],
            ),
            ("select sum(count) from items group by name", &[]),
            ("select max(n) from generate_series(1, 3) n", &[]),
            ("select max(n) from (select 1 as n) x", &[]),
            ("select max(1)", &[]),
            ("select 'sum(count) from items'", &[]),
        ] {
            assert_eq!(shape(Dialect::Postgres, query).sums, expected, "{query}");
        }
    }

    #[test]
    fn what_can_leave_rows_out() {
        for (query, has_condition, is_left) in [
            ("select * from items", false, false),
            (
                "select distinct price from items order by price limit 1",
                false,
                false,
            ),
            (
                "select 'where' as \"join\" from items -- where",
                false,
                false,
            ),
            ("select * from items where price is not null", true, false),
            (
                "select * from items i left join orders o on o.item = i.name",
                true,
                true,
            ),
            (
                "select * from items i left outer join orders o on true",
                true,
                true,
            ),
            (
                "select * from items i join orders o on o.item = i.name",
                true,
                false,
            ),
            (
                "select * from a left join b on a.x = b.x join c on c.y = b.y",
                true,
                false,
            ),
            (
                "select * from a left join b on a.x = b.x where b.x is not null",
                true,
                false,
            ),
            (
                "insert into items (price) values ('1') returning price",
                true,
                false,
            ),
            ("select price from items intersect select '1'", true, false),
        ] {
            let shape = shape(Dialect::Postgres, query);
            let found = (shape.has_condition, shape.has_only_left_joins);
            assert_eq!(found, (has_condition, is_left), "{query}");
        }
        assert!(shape(Dialect::Mysql, "select price from items /*! limit 0 */").has_condition);
    }

    #[test]
    fn mysql_chooses_some_types_later() {
        let is_open = |query| shape(Dialect::Mysql, query).has_open_place;
        assert!(is_open("select coalesce(?, count) from items"));
        assert!(!is_open("select cast(? as signed) from items"));
        assert!(!is_open("select count(*) from items where name = ?"));
        assert!(is_open("select n from (select ? as n) x"));
    }

    #[test]
    fn names_in_a_query() {
        assert_eq!(name_at("select i.cuont, 1", 7), "i.cuont");
        assert_eq!(name_at("select \"my table\".a from b", 7), "\"my table\".a");
        assert_eq!(name_at("select a = 1", 9), "");
    }
}
