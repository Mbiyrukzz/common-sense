//! A server that is there for tests, as `--database` says.
//!
//! `cns` has no copy of these servers in it. So each simulated run gets new databases on a real one,
//! and these are gone afterwards. This never touches any other database.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::rand;
use cns_vm::{Refused, SqlError, Value};

use crate::postgres::Known;
use crate::servers::{Connection, Target, connect_to};
use crate::sql::Dialect;
use crate::wire::Watch;

/// The names of all databases that this makes start with this. What follows is the name of the
/// program that has made them, and a number.
const PREFIX: &str = "cns_run_";

/// How many characters the name of a program has.
const NAME: usize = 16;

/// How long the server can take for one thing. This is time of the real clock, so after it, there is
/// no result at all.
pub const LONGEST: Duration = Duration::from_secs(60);

/// What PostgreSQL finds before its own functions, see `SEARCH_PATH`. Those show the time of its clock,
/// or something that is different each time. The time of a run is in two settings: when the transaction
/// has started, and when the query has. `words::with_our_time` needs those with a name in quotes.
///
/// Extensions come with functions of their own. These belong to the server, so only a superuser can
/// replace them.
const FUNCTIONS: &str = r#"do $do$ begin
create schema cns_simulated;
create function cns_simulated.now() returns timestamptz language sql stable as
    $$ select pg_catalog.current_setting('cns.now')::timestamptz $$;
create function cns_simulated.transaction_timestamp() returns timestamptz language sql stable as
    $$ select pg_catalog.current_setting('cns.now')::timestamptz $$;
create function cns_simulated.statement_timestamp() returns timestamptz language sql stable as
    $$ select pg_catalog.current_setting('cns.clock')::timestamptz $$;
create function cns_simulated.clock_timestamp() returns timestamptz language sql volatile as
    $$ select pg_catalog.current_setting('cns.clock')::timestamptz $$;
create function cns_simulated."current_timestamp"() returns timestamptz language sql stable as
    $$ select pg_catalog.current_setting('cns.now')::timestamptz $$;
create function cns_simulated."current_date"() returns date language sql stable as
    $$ select pg_catalog.current_setting('cns.now')::timestamptz::date $$;
create function cns_simulated."current_time"() returns timetz language sql stable as
    $$ select pg_catalog.current_setting('cns.now')::timestamptz::timetz $$;
create function cns_simulated."localtimestamp"() returns timestamp language sql stable as
    $$ select pg_catalog.current_setting('cns.now')::timestamptz::timestamp $$;
create function cns_simulated."localtime"() returns time language sql stable as
    $$ select pg_catalog.current_setting('cns.now')::timestamptz::time $$;
create function cns_simulated.gen_random_uuid() returns uuid language sql volatile as
    $$ select overlay(overlay(pg_catalog.md5(pg_catalog.random()::text || pg_catalog.random()::text)
    placing '4' from 13) placing '8' from 17)::uuid $$;
if (select rolsuper from pg_roles where rolname = current_user) then
    create function cns_simulated.replace() returns event_trigger language plpgsql as $$
    declare name text; begin
        foreach name in array array['public.gen_random_uuid()', 'public.uuid_generate_v4()'] loop
            if to_regprocedure(name) is not null then
                execute 'create or replace function ' || name || ' returns uuid language sql volatile as
                    ''select cns_simulated.gen_random_uuid()''';
            end if;
        end loop;
    end $$;
    create event trigger cns_simulated on ddl_command_end when tag in ('CREATE EXTENSION')
        execute function cns_simulated.replace();
end if;
end $do$"#;

/// The schema with these functions comes before the one of PostgreSQL. What a program makes still goes
/// to `public`, as it does without this.
pub const SEARCH_PATH: &str = r#"set search_path = "$user", public, cns_simulated, pg_catalog"#;

/// A connection that says goodbye at the end.
pub struct Open(Option<Box<dyn Connection>>);

impl Open {
    pub fn to(target: &Arc<Target>, known: &Arc<Known>) -> Result<Self, SqlError> {
        let connection = connect_to(target, known, at_most())?;
        Ok(Open(Some(connection)))
    }
}

impl Deref for Open {
    type Target = dyn Connection;

    fn deref(&self) -> &Self::Target {
        self.0.as_deref().expect("it is there until the end")
    }
}

impl DerefMut for Open {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_deref_mut().expect("it is there until the end")
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        if let Some(connection) = self.0.take() {
            connection.close();
        }
    }
}

/// A server that is only there for tests.
pub struct TestServer {
    pub target: Target,
    /// Different for each program that uses the server.
    name: String,
    /// Makes and removes databases, and asks who waits for whom.
    control: RefCell<Open>,
    /// Only for MySQL: what was deleted since its transaction has started has to stay in the tables. Otherwise it
    /// goes at some time, and until then others can have to wait for it.
    keeper: Option<RefCell<Open>>,
    /// Only for PostgreSQL: the database that all others are copies of.
    template: Option<String>,
    /// How many databases there were so far.
    count: Cell<u64>,
    /// Why no run can be trusted any more.
    problem: RefCell<Option<String>>,
}

/// For something that nobody has to wait for.
pub fn at_most() -> Watch<'static> {
    Watch {
        is_gone: &|| false,
        until: Some(Instant::now() + LONGEST),
    }
}

/// What went wrong, for whoever has started the program.
pub fn why_not(refused: Refused) -> String {
    match refused {
        Refused::Error(error) => error.parts().1.to_string(),
        _ => "it does not answer".to_string(),
    }
}

fn new_name() -> Result<String, String> {
    let mut bytes = [0; NAME / 2];
    rand::fill(&mut bytes).map_err(|_| "this system has no random numbers".to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The name of the program that has made this database, if it is one of these.
fn made_by(database: &str) -> Option<&str> {
    let (name, count) = database.strip_prefix(PREFIX)?.split_once('_')?;
    let is_name =
        name.len() == NAME && name.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
    let is_count = !count.is_empty() && count.bytes().all(|c| c.is_ascii_digit());
    (is_name && is_count).then_some(name)
}

impl TestServer {
    /// Connects to the server, and removes what programs have left there that were killed.
    pub fn connect(url: &str) -> Result<Rc<Self>, String> {
        let target = Target::for_tests(url).map_err(|error| error.parts().1.to_string())?;
        let name = new_name()?;
        let connect = || {
            let target = Arc::new(target.clone());
            let connection = Open::to(&target, &Arc::default());
            connection.map_err(|error| error.parts().1.to_string())
        };
        let mut control = connect()?;
        let keeper = match target.dialect {
            Dialect::Mysql => {
                let mut keeper = connect()?;
                // Others only see what is there now, and never what comes later.
                let level = "set session transaction isolation level repeatable read";
                keeper.order(&[level], at_most()).map_err(why_not)?;
                Some(RefCell::new(keeper))
            }
            _ => None,
        };
        // As long as this connection is there, others can tell that somebody still needs the databases
        // with this name.
        let sign = match target.dialect {
            Dialect::Mysql => format!("do get_lock('{PREFIX}{name}', 0)"),
            _ => format!("set application_name = '{PREFIX}{name}'"),
        };
        control.order(&[&sign], at_most()).map_err(why_not)?;
        let mut server = TestServer {
            target,
            name,
            control: RefCell::new(control),
            keeper,
            template: None,
            count: Cell::new(0),
            problem: RefCell::default(),
        };
        if server.is_mysql() {
            let has_schema = server.look_up("select @@performance_schema", &[]);
            if has_schema.map_err(why_not)? != [Value::Int(1)] {
                let why = "its `performance_schema` is off, and only that says who waits for whom";
                return Err(server.target.cannot_use(why));
            }
        }
        // It could be that this user cannot ask.
        server.find_blockers(0).map_err(|refused| {
            let why = why_not(refused);
            let why = format!("it does not say who waits for whom: {why}");
            server.target.cannot_use(&why)
        })?;
        server.remove_old().map_err(why_not)?;
        if !server.is_mysql() {
            let made = server.make_template();
            server.template = Some(made.map_err(|refused| {
                let why = format!("it cannot make a database: {}", why_not(refused));
                server.target.cannot_use(&why)
            })?);
        }
        Ok(Rc::new(server))
    }

    fn make_template(&self) -> Result<String, Refused> {
        let database = self.make()?;
        let target = Arc::new(self.target.with_database(&database));
        let mut connection = Open::to(&target, &Arc::default())?;
        connection.begin();
        connection.order(&[FUNCTIONS], at_most())?;
        connection.commit(at_most())?;
        Ok(database)
    }

    pub fn name(&self) -> &'static str {
        self.target.dialect.name()
    }

    pub fn is_mysql(&self) -> bool {
        self.target.dialect == Dialect::Mysql
    }

    /// Why the runs so far cannot be trusted, if there is a reason.
    pub fn problem(&self) -> Option<String> {
        self.problem.borrow().clone()
    }

    pub fn note_problem(&self, why: &str) {
        let mut problem = self.problem.borrow_mut();
        problem.get_or_insert_with(|| self.target.cannot_use(why));
    }

    fn order(&self, texts: &[&str]) -> Result<(), Refused> {
        self.control.borrow_mut().order(texts, at_most())
    }

    fn look_up(&self, text: &str, values: &[Value]) -> Result<Vec<Value>, Refused> {
        let texts: Vec<&str> = text.split('?').collect();
        self.control.borrow_mut().look_up(&texts, values, at_most())
    }

    /// Changes something outside of all transactions.
    fn change(&self, text: &str) -> Result<(), Refused> {
        let first = match self.target.dialect {
            Dialect::Mysql => "set session transaction read write",
            _ => "set default_transaction_read_only = off",
        };
        self.order(&[first])?;
        self.order(&[text])
    }

    pub fn remove(&self, database: &str) -> Result<(), Refused> {
        if self.is_mysql() {
            return self.change(&format!("drop database if exists `{database}`"));
        }
        let text = format!("drop database if exists \"{database}\"");
        // PostgreSQL can be looking after the tables in there at that moment. With `force`, only some users
        // can end this. Without it, PostgreSQL does so by itself, but waits for all others.
        self.change(&format!("{text} with (force)"))
            .or_else(|_| self.change(&text))
    }

    /// Removes the databases of programs that are gone.
    fn remove_old(&self) -> Result<(), Refused> {
        let (all, is_there) = match self.target.dialect {
            Dialect::Mysql => (
                "select schema_name from information_schema.schemata",
                "select is_free_lock(?) = 0",
            ),
            _ => (
                "select datname::text from pg_database",
                "select exists (select from pg_stat_activity where application_name = ?)",
            ),
        };
        let mut known = HashMap::from([(self.name.clone(), true)]);
        for database in self.look_up(all, &[])? {
            let Value::Text(database) = database else {
                continue;
            };
            let Some(name) = made_by(&database) else {
                continue;
            };
            let is_needed = match known.get(name) {
                Some(is_needed) => *is_needed,
                None => {
                    let sign = Value::Text(format!("{PREFIX}{name}"));
                    let is_there = self.look_up(is_there, &[sign])?;
                    // If in doubt, it stays.
                    let is_gone = matches!(is_there[..], [Value::Bool(false) | Value::Int(0)]);
                    known.insert(name.to_string(), !is_gone);
                    !is_gone
                }
            };
            if !is_needed {
                // Somebody else can be doing the same.
                let _ = self.remove(&database);
            }
        }
        Ok(())
    }

    /// Makes a new database, and gives its name. There is nothing in it but our functions.
    pub fn make(&self) -> Result<String, Refused> {
        let count = self.count.get();
        self.count.set(count + 1);
        let database = format!("{PREFIX}{}_{count}", self.name);
        self.change(&match (self.target.dialect, &self.template) {
            (Dialect::Mysql, _) => format!("create database `{database}`"),
            (_, Some(template)) => {
                format!("create database \"{database}\" template \"{template}\"")
            }
            (_, None) => format!("create database \"{database}\""),
        })?;
        Ok(database)
    }

    /// From now on, nothing is gone from the tables until the next run starts.
    pub fn keep_deleted(&self) -> Result<(), Refused> {
        let Some(keeper) = &self.keeper else {
            return Ok(());
        };
        let texts = [
            "commit",
            "start transaction with consistent snapshot, read only",
        ];
        keeper.borrow_mut().order(&texts, at_most())
    }

    /// Which connections the one with this number waits for. If it waits, but nobody can tell for
    /// whom, there is a 0.
    pub fn find_blockers(&self, id: u32) -> Result<Vec<u32>, Refused> {
        let id = Value::Int(id.into());
        let found = match self.target.dialect {
            // The one that has made a lock is not always the one that has it. But whoever has locked a
            // row has made a lock for the table itself.
            Dialect::Mysql => self.look_up(
                "select t.processlist_id from performance_schema.threads r \
                 join performance_schema.data_lock_waits w on w.requesting_thread_id = r.thread_id \
                 join performance_schema.data_locks l \
                 on l.engine_transaction_id = w.blocking_engine_transaction_id and l.lock_type = 'TABLE' \
                 join performance_schema.threads t on t.thread_id = l.thread_id \
                 where r.processlist_id = ? \
                 union select 0 from performance_schema.threads \
                 where processlist_id = ? and processlist_state like 'Waiting for%lock'",
                &[id.clone(), id],
            ),
            _ => self.look_up(
                "select unnest(pg_blocking_pids(cast(? as int)))::bigint",
                &[id],
            ),
        }?;
        let found = found.iter().map(|id| match id {
            Value::Int(id) => u32::try_from(*id).unwrap_or(0),
            _ => 0,
        });
        Ok(found.collect())
    }

    /// Stops the query that this connection waits for. The connection stays.
    pub fn interrupt(&self, id: u32) -> Result<(), Refused> {
        match self.target.dialect {
            Dialect::Mysql => self.order(&[&format!("kill query {id}")]),
            _ => self.order(&[&format!("select pg_cancel_backend({id})")]),
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(template) = &self.template {
            // If this fails, the next program does it.
            let _ = self.remove(template);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_databases_are_removed() {
        let name = "0123456789abcdef";
        assert_eq!(made_by("cns_run_0123456789abcdef_0"), Some(name));
        assert_eq!(made_by("cns_run_0123456789abcdef_12"), Some(name));
        for other in [
            "shop",
            "cns_run_",
            "cns_run_shop_1",
            "cns_run_0123456789abcdef",
            "cns_run_0123456789abcdef_",
            "cns_run_0123456789abcdef_1a",
            "cns_run_0123456789abcdef_1_2",
            "cns_run_0123456789ABCDEF_1",
            "cns_run_0123456789abcde_1",
            "my_cns_run_0123456789abcdef_1",
            "CNS_RUN_0123456789abcdef_1",
        ] {
            assert_eq!(made_by(other), None, "{other}");
        }
        let names = [new_name().unwrap(), new_name().unwrap()];
        assert_ne!(names[0], names[1]);
        assert_eq!(
            made_by(&format!("{PREFIX}{}_7", names[0])),
            Some(&*names[0])
        );
    }
}
