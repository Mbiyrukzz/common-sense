//! Runs programs that use a real server with PostgreSQL.
//!
//! `tests/postgres/run.sh` starts one, and says where it is. Without it, there is nothing to do here.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "common/alike.rs"]
mod alike;
#[allow(dead_code)]
#[path = "common/certificates.rs"]
mod certificates;
#[allow(dead_code)]
mod common;
#[path = "common/images.rs"]
mod images;
#[allow(dead_code)]
#[path = "common/queries.rs"]
mod queries;
#[allow(dead_code)]
#[path = "common/servers.rs"]
mod servers;
#[allow(dead_code)]
#[path = "common/start.rs"]
mod start;

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use certificates::{Certificate, Contents, GOOD, SIGNS};
use servers::{
    Kind, SOON, Server, address_for_others, as_text, command, connects, false_server, folder, hear,
    printed, relay_secure, run,
};

fn server() -> Option<&'static Server> {
    servers::server(Kind::Postgres)
}

#[test]
fn random_programs_do_the_same_with_sqlite() {
    let Some(server) = server() else { return };
    alike::check(server);
}

#[test]
fn a_value_can_be_the_same_as_null() {
    let Some(server) = server() else { return };
    alike::check_is(server);
}

#[test]
fn an_image_goes_through_a_service() {
    let Some(server) = server() else { return };
    let database = server.database("image");
    let open = format!("sql.connect({:?}, tables())", database.url());
    images::check("image", &open, "bytea", &[]);
}

// Values and errors.

const TYPES_PROGRAM: &str = r#"
struct Row: sql.Row {
    int: Int, small: Int, float: Float, real: Float, yes: Bool, text: String, short: String,
    number: Decimal, day: Date, at: Time, json: Json, id: String, mood: Mood
}
enum Mood: sql.Row { Fine, Bad as "very bad" }

fn show<T: ToJson>(what: String, found: Result<Option<T>, sql.Error>) {
    match found {
        Ok(found) => print("${what}: ${to_json(found)}")
        Err(error) => print("${what}: ${kind(error)} ${error}")
    }
}

fn number(text: String) -> Decimal { return match text.parse_decimal() { Some(n) => n, None => to_decimal(-1) } }
fn time(text: String) -> Time { return match text.parse_time() { Some(time) => time, None => Time.from_unix(0) } }

fn work(db: sql.Database) -> Result<Int, sql.Error> {
    let small = [-9223372036854775807 - 1, -32768]
    let large = [9223372036854775807, 32767]
    let json: List<Json> = [to_json(["a\"b", "\\", "ü😀"]), Json.Null]
    let _ = db.run(sql"insert into every values (${small[0]}, ${small[1]}, ${-1.7976931348623157e308}, ${0.5}, ${false},
        ${""}, ${"abc"}, ${number("-0.000000000000000000000001")}, ${Date.new(1, 1, 1)}, ${time("0001-01-01T00:00:00Z")}, ${json[0]},
        ${"a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"}, ${Mood.Fine})")?
    let _ = db.run(sql"insert into every values (${large[0]}, ${large[1]}, ${5e-324}, ${-0.25}, ${true},
        ${"'; drop table every; --\\ \$1 ü😀\n"}, ${"é"}, ${number("12345678901234567890.12345")}, ${Date.new(9999, 12, 31)},
        ${time("9999-12-31T23:59:59.999999Z")}, ${json[1]}, ${"A0EEBC999C0B4EF8BB6D6BB9BD380A12"}, ${Mood.Bad})")?
    let rows: List<Row> = db.all(sql"select * from every order by int")?
    for row in rows {
        print("${row.int} ${row.small} ${row.float} ${row.real} ${row.yes} ${to_json(row.text)} ${row.short}")
        print("${row.number} ${row.day} ${row.at} ${row.json} ${row.id}")
    }
    print(rows[0].int == small[0] && rows[1].int == large[0])
    print(rows[0].at == time("0001-01-01T00:00:00Z") && rows[1].at == time("9999-12-31T23:59:59.999999Z"))
    // Each of them finds its row as well, and a List of them.
    for row in rows {
        print(count(db, sql"select count(*) from every where int = ${row.int} and small = ${row.small} and float = ${row.float}
            and yes = ${row.yes} and text = ${row.text} and short = ${row.short} and number = ${row.number} and day = ${row.day}
            and at = ${row.at} and json = ${row.json} and id = ${row.id} and mood = ${row.mood}"))
        print(count(db, sql"select count(*) from every where int in ${[row.int]} and float in ${[row.float, 1.0]}
            and yes in (${[row.yes]}) and text in ${[row.text, "a"]} and number in ${[row.number]} and day in ${[row.day]}
            and at in ${[row.at]} and id in ${[row.id]} and mood in ${[row.mood]}"))
    }
    let texts: List<String> = db.all(sql"select '1 day 2 hours'::interval::text union all select '{1,2}'::int[]::text")?
    for text in texts { print(text) }
    return Ok(0)
}

fn day(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Date>, sql.Error> = db.first(query)
    show(what, found)
}
fn time_of(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Time>, sql.Error> = db.first(query)
    show(what, found)
}
fn decimal(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Decimal>, sql.Error> = db.first(query)
    show(what, found)
}
fn int(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Int>, sql.Error> = db.first(query)
    show(what, found)
}
fn float(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<Float>, sql.Error> = db.first(query)
    match found {
        Ok(found) => match found { Some(n) => print("${what}: ${n}"), None => print("${what}: nothing") }
        Err(error) => print("${what}: ${kind(error)} ${error}")
    }
}
fn text(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<String>, sql.Error> = db.first(query)
    show(what, found)
}

struct Small: sql.Row { small: Int16, share: Float32, level: UInt8 }

fn small(db: sql.Database) -> Result<Int, sql.Error> {
    let kept = Small { small: 300, share: 1.0 / 3.0, level: 200 }
    db.run(sql"insert into every (int, small, real) values (${kept.level}, ${kept.small}, ${kept.share})")?
    let found: Option<Small> = db.first(sql"select small, real as share, int as level from every where small = ${kept.small}")?
    if let Some(row) = found { print("${row.small} ${row.share} ${row.share == kept.share} ${row.level}") }
    let wrong: Result<Option<UInt8>, sql.Error> = db.first(sql"select small from every where small = ${kept.small}")
    match wrong { Ok(_) => print("fits"), Err(error) => print("too large for a UInt8: ${kind(error)} ${error}") }
    return db.run(sql"delete from every where small = ${kept.small}")
}

fn main() {
    let db = sql.connect(url("DATABASE_URL"), [
        sql"create type mood as enum ('Fine', 'very bad')",
        sql"create table every (int bigint, small smallint, float float8, real real, yes boolean, text text, short varchar(3), number numeric,
            day date, at timestamptz, json jsonb, id uuid, mood mood)",
    ])
    match db {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            match work(db) { Ok(_) => {}, Err(error) => print("${kind(error)} ${error}") }
            match small(db) { Ok(_) => {}, Err(error) => print("${kind(error)} ${error}") }
            day(db, "endless day", sql"select 'infinity'::date")
            day(db, "late day", sql"select '12026-01-01'::date")
            day(db, "early day", sql"select '0044-03-15 BC'::date")
            time_of(db, "endless time", sql"select '-infinity'::timestamptz")
            time_of(db, "late time", sql"select '12026-01-01T00:00Z'::timestamptz")
            time_of(db, "time without a zone", sql"select '2026-12-24 09:30'::timestamp")
            decimal(db, "no number", sql"select 'NaN'::numeric")
            decimal(db, "whole number", sql"select 7::bigint")
            int(db, "sum", sql"select 7::numeric")
            int(db, "not whole", sql"select 7.5")
            int(db, "too large", sql"select 9223372036854775808")
            float(db, "no float", sql"select 'NaN'::float8")
            float(db, "float", sql"select 1.5")
            text(db, "zero", sql"select ${"a\0b"}::text")
            text(db, "nothing", sql"select null")
            text(db, "bytes", sql"select '\\x00ff'::bytea")
        }
    }
}
"#;

#[test]
fn every_type_comes_back_as_it_was() {
    let Some(server) = server() else { return };
    let database = server.database("types");
    let printed = run(&folder("types", TYPES_PROGRAM), &database.url());
    let expected = r#"
-9223372036854775808 -32768 -1.7976931348623157e308 0.5 false "" abc
-0.000000000000000000000001 0001-01-01 0001-01-01T00:00:00Z ["a\"b","\\","ü😀"] a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11
9223372036854775807 32767 5e-324 -0.25 true "'; drop table every; --\\ $1 ü😀\n" é
12345678901234567890.12345 9999-12-31 9999-12-31T23:59:59.999999Z null a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a12
true
true
1
1
1
1
1 day 02:00:00
{1,2}
300 0.33333334 true 200
too large for a UInt8: Failed expected a number from 0 to 255, found another
endless day: Failed expected a date such as 2026-12-24, found another text
late day: Failed expected a date such as 2026-12-24, found another text
early day: Failed expected a date such as 2026-12-24, found another text
endless time: Failed expected a time such as 2026-12-24T09:30:00Z, found another text
late time: Failed expected a time such as 2026-12-24T09:30:00Z, found another text
time without a zone: Failed expected a time such as 2026-12-24T09:30:00Z, found another text
no number: Failed expected an exact number, found a text
whole number: 7
sum: 7
not whole: Failed expected a whole number, found another exact number
too large: Failed expected a whole number, found another exact number
no float: NaN
float: 1.5
zero: Failed PostgreSQL cannot keep a text with a NUL character
nothing: Failed expected a text, found null
bytes: Failed expected a text, found bytes
"#;
    assert_eq!(printed.trim(), expected.trim());
    // What is really there, in the words of the server.
    let stored = database.ask(
        "set timezone = 'UTC';
         select small, float, yes, text, number, day, at, json, mood from every order by int",
    );
    let expected = r#"
-32768|-1.7976931348623157e+308|f||-0.000000000000000000000001|0001-01-01|0001-01-01 00:00:00+00|["a\"b", "\\", "ü😀"]|Fine
32767|5e-324|t|'; drop table every; --\ $1 ü😀
|12345678901234567890.12345|9999-12-31|9999-12-31 23:59:59.999999+00|null|very bad
"#;
    assert_eq!(stored.trim(), expected.trim());
}

const ERRORS: &str = r#"
fn show(what: String, result: Result<Int, sql.Error>) {
    match result { Ok(n) => print("${what}: ${n}"), Err(error) => print("${what}: ${kind(error)}: ${error}") }
}

fn rows(db: sql.Database, query: Sql) -> Result<Int, sql.Error> {
    let all: List<String> = db.all(query)?
    return Ok(all.len())
}

fn main() {
    let steps = [
        sql"create table users (id bigint primary key, name text not null unique, age smallint check (age > 0), team text, place int, unique (team, place))",
        sql"create table notes (writer bigint not null references users (id), text varchar(5))",
        sql"create function refuse() returns trigger language plpgsql as 'begin raise exception ''no notes on Sundays''; end'",
        sql"create trigger refuses before delete on notes for each row execute function refuse()",
    ]
    match sql.connect(url("DATABASE_URL"), steps) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            let secret = "hunter2"
            show("user", db.run(sql"insert into users values (1, ${secret}, 30, ${secret}, 1)"))
            show("same key", db.run(sql"insert into users values (1, 'b')"))
            show("same name", db.run(sql"insert into users values (2, ${secret})"))
            show("same place", db.run(sql"insert into users values (2, 'b', 3, ${secret}, 1)"))
            show("check", db.run(sql"insert into users values (3, ${secret}, -5)"))
            show("not null", db.run(sql"insert into users (id) values (${4})"))
            show("nobody", db.run(sql"insert into notes values (${5}, ${"hunt2"})"))
            show("too long", db.run(sql"insert into notes values (1, ${secret})"))
            show("note", db.run(sql"insert into notes values (1, 'a')"))
            show("refused", db.run(sql"delete from notes"))
            show("used", db.run(sql"delete from users"))
            show("not a number", db.run(sql"update users set id = ${secret}"))
            show("in the text", db.run(sql"update users set id = 'hunter2'"))
            show("too large", db.run(sql"update users set age = ${100000}"))
            show("not a day", rows(db, sql"select ${secret}::date::text"))
            show("not a time", rows(db, sql"select ${secret}::timestamptz::text"))
            show("not JSON", rows(db, sql"select ${secret}::jsonb::text"))
            show("not an id", rows(db, sql"select ${secret}::uuid::text"))
            show("by zero", rows(db, sql"select (${1} / ${0})::text"))
            show("a pattern", rows(db, sql"select 'a' where 'a' ~ ${"hunter2("}"))
            show("no type", rows(db, sql"select 'a' where ${secret} is null"))
            show("syntax", db.run(sql"selec ${secret}"))
            show("no table", db.run(sql"delete from missing"))
            show("no column", db.run(sql"update users set missing = 1"))
            show("two", db.run(sql"delete from notes; delete from users"))
            show("empty", db.run(sql" -- nothing"))
            show("begin", db.run(sql"begin"))
            show("setting", db.run(sql"set timezone = 'Africa/Nairobi'"))
            show("vacuum", db.run(sql"vacuum"))
            show("copy", db.run(sql"copy users to stdout"))
            show("rows for run", db.run(sql"insert into users values (9, 'i') returning id"))
            show("rows for run again", db.run(sql"insert into users values (9, 'i') returning id"))
            show("no rows", rows(db, sql"insert into users values (9, 'i')"))
            show("a locked row", rows(db, sql"select name from users where id = 1 for update"))
            show("an int", rows(db, sql"select id from users"))
            show("users", Ok(count(db, sql"select count(*) from users")))
        }
    }
}
"#;

#[test]
fn errors_say_what_is_wrong_but_no_values() {
    let Some(server) = server() else { return };
    let database = server.database("errors");
    let printed = run(&folder("errors", ERRORS), &database.url());
    assert!(!printed.contains("hunt"), "{printed}");
    let expected = r#"
user: 1
same key: Exists: there is already one with the same users.id
same name: Exists: there is already one with the same users.name
same place: Exists: there is already one with the same users.team, users.place
check: NotAllowed: this is not allowed: new row for relation "users" violates check constraint "users_age_check"
not null: NotAllowed: this is not allowed: null value in column "name" of relation "users" violates not-null constraint
nobody: NotAllowed: this is not allowed: insert or update on table "notes" violates foreign key constraint "notes_writer_fkey"
too long: Failed: a text is too long for its column
note: 1
refused: NotAllowed: this is not allowed: no notes on Sundays
used: NotAllowed: this is not allowed: update or delete on table "users" violates foreign key constraint "notes_writer_fkey" on table "notes"
not a number: Failed: a value does not fit for its type
in the text: Failed: a value does not fit for its type
too large: Failed: a number is out of range
not a day: Failed: a date or time is not valid
not a time: Failed: a date or time is not valid
not JSON: Failed: a value does not fit for its type
not an id: Failed: a value does not fit for its type
by zero: Failed: division by zero
a pattern: Failed: a value cannot be used like this (error 2201B of PostgreSQL)
no type: Failed: PostgreSQL cannot tell the type of value 1 in this query; for a String, write `${...}::text`
syntax: Failed: syntax error at or near "selec"
no table: Failed: relation "missing" does not exist
no column: Failed: column "missing" of relation "users" does not exist
two: Failed: this is more than one query
empty: Failed: there is no query in it
begin: Failed: `begin`, `commit` and the like cannot be used in a query; for a transaction, there is `db.begin()`
setting: Failed: `set` is for one connection, but the next query can have another one
vacuum: Failed: VACUUM cannot run inside a transaction block
copy: Failed: `copy` cannot be used here
rows for run: Failed: this query gives rows, so it needs `all` or `first`
rows for run again: Failed: this query gives rows, so it needs `all` or `first`
no rows: Failed: this query gives no rows, so it needs `run`
a locked row: 1
an int: Failed: expected a text, found a whole number
users: 1
"#;
    assert_eq!(printed.trim(), expected.trim());
}

// Steps.

const STEPS: &str = r#"
fn main() {
    let how = url("STEPS")
    var steps = [
        sql"create table t (n bigint)",
        sql"insert into t select 1 from pg_sleep(0.3)",
    ]
    if how == "older" { let _ = steps.pop() }
    if how == "changed" { steps[1] = sql"insert into t select 2" }
    if how == "newer" || how == "failing" { steps.push(sql"create table u (n bigint)") }
    if how == "failing" { steps.push(sql"insert into missing values (1)") }
    match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => print(count(db, sql"select count(*) from t"))
        Err(error) => print("${kind(error)}: ${error}")
    }
}
"#;

#[test]
fn only_one_program_at_a_time_carries_out_the_steps() {
    let Some(server) = server() else { return };
    let database = server.database("steps");
    let (dir, url) = (folder("steps", STEPS), database.url());
    let start = |how| {
        let mut command = command(&dir, &url);
        command.env("STEPS", how).stderr(Stdio::piped());
        command.stdout(Stdio::piped()).spawn().unwrap()
    };
    let run = |how| printed(start(how).wait_with_output().unwrap());
    // They all find an empty database.
    let all: Vec<_> = (0..8).map(|_| start("")).collect();
    for one in all {
        assert_eq!(printed(one.wait_with_output().unwrap()), "1\n");
    }
    let state = || {
        database.ask(
            "select (select count(*) from t), (select count(*) from cns_steps), to_regclass('u')",
        )
    };
    assert_eq!(state(), "1|2|");
    for (how, why) in [
        (
            "older",
            "this database has had 2 steps, but the program only knows 1, so the program is too \
             old for it",
        ),
        (
            "changed",
            "step 2 is not the one that this database has had; to change something, add a new \
             step at the end",
        ),
        ("failing", "step 4: relation \"missing\" does not exist"),
    ] {
        assert_eq!(run(how), format!("Failed: {why}\n"));
    }
    assert_eq!(state(), "1|2|");
    assert_eq!(run("newer"), "1\n");
    assert_eq!(state(), "1|3|u");
}

// Many tasks.

const TRANSFERS: &str = r#"
fn text(n: Option<Int>) -> Int { return match n { Some(n) => n, None => -1 } }

fn move(db: sql.Database, source: Int, target: Int, amount: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let left: Option<Int> = change.first(sql"select amount from accounts where id = ${source}")?
    let _ = change.run(sql"update accounts set amount = ${text(left) - amount} where id = ${source}")?
    let had: Option<Int> = change.first(sql"select amount from accounts where id = ${target}")?
    let _ = change.run(sql"update accounts set amount = ${text(had) + amount} where id = ${target}")?
    let _ = change.run(sql"insert into moves values (${source}, ${target}, ${amount})")?
    return change.commit()
}

// A single query never has to be repeated by the program.
fn adder(db: sql.Database, me: Int) {
    for i in 0..50 {
        match db.run(sql"update counts set n = n + 1 where id = ${(me + i) % 100}") {
            Ok(n) => assert(n == 1)
            Err(error) => print("add: ${kind(error)} ${error}")
        }
    }
}

fn mover(db: sql.Database, me: Int, done: Channel<Int>) {
    var again = 0
    for i in 0..5 {
        var is_done = false
        while !is_done {
            match move(db, (me * 7 + i) % 20, (me * 3 + i * 11 + 1) % 20, me + i) {
                Ok(_) => is_done = true
                Err(error) => {
                    if kind(error) != "Again" { print("move: ${kind(error)} ${error}") }
                    again += 1
                    sleep(Duration.milliseconds((me + again) % 7))
                }
            }
        }
    }
    done.send(again)
}

fn watcher(db: sql.Database) {
    for _ in 0..50 {
        let sum = count(db, sql"select sum(amount) from accounts")
        if sum != 20000 { print("the sum is ${sum}") }
        let connections = count(db, sql"select count(*) from pg_stat_activity where datname = current_database() and backend_type = 'client backend'")
        if connections > 10 { print("there are ${connections} connections") }
        sleep(Duration.milliseconds(2))
    }
}

fn main() {
    // Once PostgreSQL has looked at such small tables, it reads all of one to find a row. Then everybody is in the
    // way of everybody, and on a busy computer, a query can wait for too long.
    let steps = [
        sql"create table accounts (id bigint primary key, amount bigint not null) with (autovacuum_enabled = false)",
        sql"create table moves (source bigint, target bigint, amount bigint) with (autovacuum_enabled = false)",
        sql"insert into accounts select n, 1000 from generate_series(0, 19) n",
        sql"create table counts (id bigint primary key, n bigint not null) with (autovacuum_enabled = false)",
        sql"insert into counts select n, 0 from generate_series(0, 99) n",
    ]
    match sql.connect(url("DATABASE_URL"), steps) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            let done: Channel<Int> = Channel.new(100)
            scope {
                for me in 0..40 { spawn mover(db, me, done) }
                for _ in 0..3 { spawn watcher(db) }
                for me in 0..40 { spawn adder(db, me) }
            }
            done.close()
            var again = 0
            for n in done { again += n }
            print("again: ${again}")
        }
    }
}
"#;

#[test]
fn transfers_keep_the_sum() {
    let Some(server) = server() else { return };
    let database = server.database("transfers");
    let (dir, url) = (folder("transfers", TRANSFERS), database.url());
    let printed = run(&dir, &url);
    let again = printed.trim().strip_prefix("again: ").expect(&printed);
    println!("{again} transactions had to start again");
    assert_ne!(again, "0");
    let query = "select sum(amount), (select count(*) from moves), (select sum(n) from counts)
                 from accounts";
    assert_eq!(database.ask(query), "20000|200|2000");
}

const STOPPED: &str = r#"
fn sleeps(db: sql.Database) -> Int { return count(db, sql"select 1 from pg_sleep(60)") }

fn adds(db: sql.Database) -> Result<Int, sql.Error> { return db.run(sql"insert into t select 1 from pg_sleep(60)") }

fn changes(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (2)")?
    let _ = change.run(sql"insert into t select 3 from pg_sleep(60)")?
    return change.commit()
}

fn holds(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (4)")?
    sleep(Duration.minutes(1))
    return change.commit()
}

fn rows(db: sql.Database) -> Int { return count(db, sql"select count(*) from (select generate_series(1, 100000000000)) n") }

fn attempt(db: sql.Database, how: Int) {
    if how == 0 { let _ = sleeps(db) }
    if how == 1 { let _ = rows(db) }
    if how == 2 { let _ = adds(db) }
    if how == 3 { let _ = changes(db) }
    if how == 4 { let _ = holds(db) }
    print("${how} came to an end")
}

fn clients(db: sql.Database) -> Int {
    return count(db, sql"select count(*) from pg_stat_activity where datname = current_database() and backend_type = 'client backend'")
}

// How many queries still do something, except for the one that asks.
fn left(db: sql.Database) -> Int {
    return count(db, sql"select count(*) from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid()
        and state <> 'idle' and backend_type = 'client backend'")
}

fn main() {
    match sql.connect(url("DATABASE_URL"), [sql"create table t (n bigint)"]) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            for round in 0..3 {
                // More than there are connections, so some of them are still in line.
                scope {
                    for i in 0..15 { spawn attempt(db, (i + round) % 5) }
                    sleep(Duration.milliseconds(400))
                    continue
                }
            }
            // The server needs a moment until it notices that somebody is gone.
            let start = Time.now()
            while left(db) > 0 || clients(db) > 10 { sleep(Duration.milliseconds(10)) }
            print(Time.now() - start < Duration.seconds(20))
            print(count(db, sql"select count(*) from t"))
        }
    }
}
"#;

#[test]
fn a_stopped_task_stops_its_query() {
    let Some(server) = server() else { return };
    let database = server.database("stopped");
    let start = Instant::now();
    let printed = run(&folder("stopped", STOPPED), &database.url());
    assert_eq!(printed, "true\n0\n");
    assert!(start.elapsed() < Duration::from_secs(50));
}

const TOO_EARLY: &str = r#"
fn sleeps(db: sql.Database) -> Int { return count(db, sql"select 1 from pg_sleep(60)") }

fn left(db: sql.Database) -> Int {
    return count(db, sql"select count(*) from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid()
        and state <> 'idle' and backend_type = 'client backend'")
}

fn main() {
    let db = match sql.connect(url("DATABASE_URL"), []) {
        Ok(db) => db
        Err(error) => {
            print(error)
            return
        }
    }
    let direct = match sql.connect(url("DIRECT_URL"), []) {
        Ok(db) => db
        Err(error) => {
            print(error)
            return
        }
    }
    print(count(db, sql"select 1"))
    scope {
        let task = spawn sleeps(db)
        let _ = task.wait_at_most(Duration.milliseconds(100))
    }
    // By now, the query has reached the server.
    sleep(Duration.seconds(1))
    let start = Time.now()
    while left(direct) > 0 && Time.now() - start < Duration.seconds(20) { sleep(Duration.milliseconds(10)) }
    print(Time.now() - start < Duration.seconds(10))
}
"#;

/// The server forgets that it has to stop a query if it has not started it yet.
#[test]
fn a_query_is_stopped_that_has_not_started_yet() {
    let Some(server) = server() else { return };
    let database = server.database("too_early");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let slow = database.url_at(&listener.local_addr().unwrap().to_string());
    std::thread::spawn(move || {
        for (i, client) in listener.incoming().enumerate() {
            let (client, there) = (client.unwrap(), TcpStream::connect(&server.at).unwrap());
            // Only what the first one says takes a while.
            let pause = Duration::from_millis(if i == 0 { 400 } else { 0 });
            let ways = [
                (client.try_clone(), there.try_clone(), pause),
                (Ok(there), Ok(client), Duration::ZERO),
            ];
            for (from, to, pause) in ways {
                let (mut from, mut to) = (from.unwrap(), to.unwrap());
                std::thread::spawn(move || {
                    let mut buffer = [0; 4096];
                    while let Ok(count @ 1..) = from.read(&mut buffer) {
                        std::thread::sleep(pause);
                        if to.write_all(&buffer[..count]).is_err() {
                            break;
                        }
                    }
                    let _ = (from.shutdown(Shutdown::Both), to.shutdown(Shutdown::Both));
                });
            }
        }
    });
    let mut command = command(&folder("too_early", TOO_EARLY), &slow);
    let command = command.env("DIRECT_URL", database.url());
    assert_eq!(printed(command.output().unwrap()), "1\ntrue\n");
}

const BUSY: &str = r#"
fn asks_outside(db: sql.Database, i: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (0)")?
    // Not all at once, or all of them give up in the same moment.
    sleep(Duration.milliseconds(500 + i * 100))
    // Every connection has a transaction, so this waits for one of them to end.
    let _: Option<Int> = db.first(sql"select 1")?
    return change.commit()
}

fn holds(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"update u set n = n + 1")?
    sleep(Duration.seconds(12))
    return change.commit()
}

fn show(what: String, start: Time, result: Result<Int, sql.Error>) {
    let waited = (Time.now() - start).in_seconds()
    let is_right = waited >= 9 && waited <= 16
    match result {
        Ok(_) => print("${what}: ok ${is_right}")
        Err(error) => print("${what}: ${kind(error)} ${error} ${is_right}")
    }
}

fn outside(db: sql.Database, i: Int) { show("outside", Time.now(), asks_outside(db, i)) }
fn hold(db: sql.Database) { show("holds", Time.now(), holds(db)) }
fn update(db: sql.Database) {
    sleep(Duration.milliseconds(500))
    show("update", Time.now(), db.run(sql"update u set n = n + 1"))
}

fn main() {
    let steps = [sql"create table t (n bigint)", sql"create table u (n bigint)", sql"insert into u values (0)"]
    match sql.connect(url("DATABASE_URL"), steps) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => match sql.connect("${url("DATABASE_URL")}?sslmode=prefer", steps) {
            Err(error) => print("cannot open: ${error}")
            Ok(other) => {
                scope {
                    for i in 0..10 { spawn outside(db, i) }
                    spawn hold(other)
                    spawn update(other)
                }
            }
        }
    }
}
"#;

#[test]
fn nobody_waits_for_longer_than_ten_seconds() {
    let Some(server) = server() else { return };
    let database = server.database("busy");
    let printed = run(&folder("busy", BUSY), &database.url());
    let mut lines: Vec<&str> = printed.lines().collect();
    lines.sort();
    lines.dedup();
    let others = "others were in the way:";
    let busy = format!(
        "outside: Again {others} the database was busy with something else for 10 seconds true"
    );
    // As soon as one of them has given up, there is a connection for the others.
    assert_eq!(lines.len(), 4, "{printed}");
    assert_eq!(lines[0], "holds: ok true");
    assert_eq!(lines[1], busy);
    assert_eq!(lines[2], "outside: ok true");
    let locked = format!("update: Again {others} something was locked for 10 seconds true");
    assert_eq!(lines[3], locked);
}

// Connections that end.

const ENDED: &str = r#"
// Ends all other connections to this database.
fn end_others(db: sql.Database) {
    let ended: Result<List<Int>, sql.Error> = db.all(sql"select case when pg_terminate_backend(pid) then pid else 0 end from pg_stat_activity where datname = current_database()
        and backend_type = 'client backend' and pid <> pg_backend_pid()")
    match ended {
        Ok(ended) => {
            while count(db, sql"select count(*) from pg_stat_activity where pid in ${ended}") > 0 { sleep(Duration.milliseconds(1)) }
            // What is between here and the server can take a moment to pass this on.
            sleep(Duration.milliseconds(200))
        }
        Err(error) => print("cannot end them: ${error}")
    }
}

fn asks(db: sql.Database) { let _ = count(db, sql"select 1 from pg_sleep(0.2)") }

fn add(db: sql.Database, n: Int) {
    match db.run(sql"insert into t values (${n})") { Ok(_) => {}, Err(error) => print("${n}: ${kind(error)} ${error}") }
}

fn change(db: sql.Database, all: sql.Database, before: Bool) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (100)")?
    if before { end_others(all) }
    let _ = change.run(sql"insert into t values (101)")?
    end_others(all)
    return change.commit()
}

fn show(result: Result<Int, sql.Error>) {
    match result { Ok(n) => print(n), Err(error) => print("${kind(error)}: ${error}") }
}

fn main() {
    // The URL is not the same, so neither are the connections.
    let steps = [sql"create table t (n bigint)"]
    match sql.connect(url("DATABASE_URL"), steps) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => match sql.connect("${url("DATABASE_URL")}?sslmode=prefer", steps) {
            Err(error) => print("cannot open: ${error}")
            Ok(other) => {
                for round in 0..5 {
                    // Now there are ten that have nothing to do.
                    scope { for _ in 0..10 { spawn asks(db) } }
                    end_others(other)
                    // Nobody notices that they are gone.
                    scope { for n in 0..10 { spawn add(db, round * 10 + n) } }
                }
                print(count(db, sql"select count(*) from t"))
                show(change(db, other, true))
                show(change(db, other, false))
                print(count(db, sql"select count(*) from t"))
            }
        }
    }
}
"#;

#[test]
fn a_connection_that_has_ended_is_replaced() {
    let Some(server) = server() else { return };
    let database = server.database("ended");
    let printed = run(&folder("ended", ENDED), &database.url());
    let why = "NotSent: this could not be sent: \
               terminating connection due to administrator command";
    assert_eq!(printed, format!("50\n{why}\n{why}\n50\n"));
}

const BROKEN: &str = r#"
fn change(db: sql.Database, id: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (${id}, 1)")?
    let _ = change.run(sql"insert into t values (${id}, 2)")?
    return change.commit()
}

fn add(db: sql.Database, id: Int) -> Result<Int, sql.Error> {
    let added: Option<Int> = db.first(sql"insert into t values (${id}, 1), (${id}, 2) returning id")?
    return Ok(match added { Some(id) => id, None => -1 })
}

fn work(db: sql.Database, me: Int) {
    for i in 0..COUNT {
        let id = me * 100000 + i
        var result: Result<Int, sql.Error> = Ok(0)
        if i % 3 == 0 { result = db.run(sql"insert into t values (${id}, 1), (${id}, 2)") }
        if i % 3 == 1 { result = add(db, id) }
        if i % 3 == 2 { result = change(db, id) }
        match result { Ok(_) => print("${id} Ok"), Err(error) => print("${id} ${kind(error)} ${error}") }
    }
}

fn main() {
    for _ in 0..1000 {
        match sql.connect(url("DATABASE_URL"), [sql"create table t (id bigint, part bigint, primary key (id, part))"]) {
            Err(error) => { if url("SHOW") != "" { print("open ${kind(error)} ${error}") } }
            Ok(db) => {
                scope { for me in 0..10 { spawn work(db, me) } }
                return
            }
        }
    }
    print("it never opens")
}
"#;

#[test]
fn a_program_knows_what_has_happened_when_a_connection_breaks() {
    let Some(server) = server() else { return };
    servers::check_broken(server, BROKEN);
}

#[test]
fn a_program_survives_whatever_a_server_says() {
    let Some(server) = server() else { return };
    servers::check_changed(server, BROKEN);
}

// Who the server is, and who the program.

#[test]
fn wrong_names_are_errors() {
    let Some(server) = server() else { return };
    let (at, who) = (&server.at, &server.who);
    let port = at.rsplit_once(':').unwrap().1;
    let place = format!("cannot connect to the database at 127.0.0.1, port {port}: ");
    let at = format!("127.0.0.1:{port}");
    let connects = |url: String| {
        let said = connects(&url);
        assert!(!said.contains("hunter2"), "{said}");
        said.replace(&place, "")
    };
    assert_eq!(connects(format!("postgres://{who}@{at}/postgres")), "42");
    let user = who.split_once(':').unwrap().0;
    assert_eq!(
        connects(format!("postgres://{user}:hunter2@{at}/postgres")),
        format!("Failed password authentication failed for user \"{user}\"")
    );
    assert_eq!(
        connects(format!("postgres://{user}@{at}/postgres")),
        "Failed it wants a password"
    );
    assert_eq!(
        connects(format!("postgres://{who}@{at}/missing")),
        "Failed database \"missing\" does not exist"
    );
    assert_eq!(
        connects(format!("postgres://nobody:hunter2@{at}/postgres")),
        "Failed password authentication failed for user \"nobody\""
    );
    // Nobody listens there any more.
    let free = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let said = connects(format!("postgres://{who}@{free}/postgres"));
    assert!(
        said.starts_with("NotSent ") && said.contains("refused"),
        "{said}"
    );
}

fn message(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let inside = parts.concat();
    let size = (inside.len() as u32 + 4).to_be_bytes();
    [&[kind][..], &size, &inside].concat()
}

/// Asks for the password in the usual way, and gives what the program chose.
fn ask_for_password(stream: &mut TcpStream, heard: &mut Vec<u8>) -> String {
    hear(stream, heard);
    let ways = message(b'R', &[&10_u32.to_be_bytes(), b"SCRAM-SHA-256\0\0"]);
    stream.write_all(&ways).unwrap();
    hear(stream, heard);
    let text = String::from_utf8_lossy(heard);
    let (_, nonce) = text.rsplit_once("r=").unwrap();
    nonce.to_string()
}

#[test]
fn a_false_server_learns_nothing() {
    let Some(_) = server() else { return };
    const RIGHT: &[u8] = &[0; 4];
    const SALT: &str = "W22ZaJ0SNY7soEsUEjb6gQ==";
    let done = [message(b'R', &[RIGHT]), message(b'Z', &[b"I"])].concat();
    let unknown = "Failed it does not know the password, so it can be another server";
    let strange = "NotSent it does not speak the language of PostgreSQL";
    let first = |stream: &mut TcpStream, text: &str| {
        let answer = message(b'R', &[&11_u32.to_be_bytes(), text.as_bytes()]);
        stream.write_all(&answer).unwrap();
    };
    let mut all = Vec::new();

    // It says that the password was right, before and after it had to know it.
    all.push(false_server(Kind::Postgres, |stream, heard| {
        ask_for_password(stream, heard);
        stream.write_all(&done).unwrap();
    }));
    assert_eq!(all.last().unwrap().0, strange);
    all.push(false_server(Kind::Postgres, |stream, heard| {
        let nonce = ask_for_password(stream, heard);
        first(stream, &format!("r={nonce}more,s={SALT},i=4096"));
        hear(stream, heard);
        stream.write_all(&done).unwrap();
    }));
    assert_eq!(all.last().unwrap().0, strange);
    // It shows something wrong.
    for proof in [
        "v=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "v=",
        "e=no",
        "",
    ] {
        all.push(false_server(Kind::Postgres, |stream, heard| {
            let nonce = ask_for_password(stream, heard);
            first(stream, &format!("r={nonce}more,s={SALT},i=4096"));
            hear(stream, heard);
            let last = message(b'R', &[&12_u32.to_be_bytes(), proof.as_bytes()]);
            stream.write_all(&[last, done.clone()].concat()).unwrap();
        }));
        assert_eq!(all.last().unwrap().0, unknown);
    }
    // Something that others have said before, or that would take forever.
    for text in [
        format!("r=abc,s={SALT},i=4096"),
        format!("r=NONCE,s={SALT},i=4096"),
        format!("r=NONCEmore,s={SALT},i=4294967295"),
        format!("r=NONCEmore,s={SALT},i=0"),
        "r=NONCEmore,s=?,i=4096".to_string(),
        "e=other-error".to_string(),
        String::new(),
    ] {
        all.push(false_server(Kind::Postgres, |stream, heard| {
            let nonce = ask_for_password(stream, heard);
            first(stream, &text.replace("NONCE", &nonce));
        }));
        assert_eq!(all.last().unwrap().0, unknown, "{text}");
    }
    // Other ways to ask for it.
    let plain = message(b'R', &[&3_u32.to_be_bytes()]);
    let old = message(b'R', &[&5_u32.to_be_bytes(), b"salt"]);
    let other = message(b'R', &[&10_u32.to_be_bytes(), b"SCRAM-SHA-512\0\0"]);
    let newer = message(b'R', &[&99_u32.to_be_bytes()]);
    for (bytes, why) in [
        (plain, "Failed it wants the password itself"),
        (old, "Failed it wants the password in an old way (`md5`)"),
        (
            other,
            "Failed it wants to check the password in an unknown way",
        ),
        (
            newer,
            "Failed it wants to check who this is in an unknown way",
        ),
        // Not PostgreSQL at all, or not in the mood.
        (b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec(), strange),
        (b"E\x7f\xff\xff\xff".to_vec(), strange),
        (b"R\0\0\0\0".to_vec(), strange),
        (message(b'R', &[]), strange),
        (
            message(
                b'E',
                &[b"SFATAL\0VFATAL\0C53300\0Msorry, too many clients already\0\0"],
            ),
            "NotSent sorry, too many clients already",
        ),
        (Vec::new(), "NotSent the server has closed the connection"),
    ] {
        all.push(false_server(Kind::Postgres, |stream, heard| {
            hear(stream, heard);
            stream.write_all(&bytes).unwrap();
            if bytes.is_empty() {
                stream.shutdown(Shutdown::Both).unwrap();
            }
        }));
        let said = &all.last().unwrap().0;
        assert!(said.starts_with(why), "{said}");
    }
    // It never says anything.
    all.push(false_server(Kind::Postgres, |stream, heard| {
        hear(stream, heard);
    }));
    assert_eq!(
        all.last().unwrap().0,
        "NotSent it does not answer\nit took long"
    );
    for (_, heard) in all {
        let heard = String::from_utf8_lossy(&heard);
        assert!(heard.contains("user\0me\0database\0shop\0"), "{heard}");
        // Neither the password, nor what comes after it has worked.
        assert!(
            !heard.contains("hunter2") && !heard.contains("select"),
            "{heard}"
        );
    }
}

// Secure connections.

/// What somebody in front of the server does if a program wants a secure connection.
enum Secure {
    /// There is none.
    No,
    /// Something else comes together with the answer, from somebody who is in between.
    WithMore,
    With(Arc<rustls::ServerConfig>),
}

/// Stands in front of a server that has nothing secure of its own.
fn in_front(to: &str, how: Secure) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (to, how) = (to.to_string(), Arc::new(how));
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let (mut client, to, how) = (client.unwrap(), to.clone(), Arc::clone(&how));
            std::thread::spawn(move || {
                let mut wish = [0; 8];
                client.read_exact(&mut wish).unwrap();
                assert_eq!(wish, [0, 0, 0, 8, 4, 210, 22, 47]);
                match &*how {
                    Secure::No => client.write_all(b"N").unwrap(),
                    Secure::WithMore => {
                        let more = message(b'E', &[b"VFATAL\0C28000\0Mread this\0\0"]);
                        client.write_all(&[b"S".to_vec(), more].concat()).unwrap();
                    }
                    Secure::With(config) => {
                        client.write_all(b"S").unwrap();
                        let server = TcpStream::connect(to).unwrap();
                        server.set_read_timeout(SOON).unwrap();
                        relay_secure(client, config, server);
                    }
                }
            });
        }
    });
    format!("localhost:{port}")
}

#[test]
fn a_secure_connection_is_only_for_the_right_server() {
    let Some(server) = server() else { return };
    let signs = Certificate::new("Tests", &SIGNS, None);
    let dir = start::place().join("trusted");
    std::fs::create_dir_all(&dir).unwrap();
    let trusted = dir.join("signs.pem");
    std::fs::write(&trusted, signs.text()).unwrap();
    let trusted = format!("sslrootcert={}", trusted.display());
    let connects = |at: &str, settings: &str| {
        let said = connects(&format!(
            "postgres://{}@{at}/postgres?{settings}",
            server.who
        ));
        let (_, port) = at.rsplit_once(':').unwrap();
        said.replace(
            &format!("cannot connect to the database at localhost, port {port}: "),
            "",
        )
    };
    let with = |certificate: &Certificate, versions| {
        in_front(
            &server.at,
            Secure::With(certificates::server(&[certificate], versions)),
        )
    };
    let good = Certificate::new("Server", &GOOD, Some(&signs));
    let versions = [&rustls::version::TLS13, &rustls::version::TLS12];
    for version in &versions {
        let at = with(&good, std::slice::from_ref(version));
        assert_eq!(connects(&at, &trusted), "42");
        // Nobody on this computer knows who has signed it.
        let said = connects(&at, "sslmode=require");
        assert!(
            said.starts_with("NotSent ") && said.contains("certificate"),
            "{said}"
        );
    }
    let old = Contents {
        years: (2001, 2002),
        ..GOOD
    };
    let other = Contents {
        hosts: &["example.com"],
        ..GOOD
    };
    let unknown = Certificate::new("Tests", &SIGNS, None);
    for certificate in [
        Certificate::new("Server", &old, Some(&signs)),
        Certificate::new("Server", &other, Some(&signs)),
        Certificate::new("Server", &GOOD, Some(&unknown)),
        Certificate::new("Server", &GOOD, None),
    ] {
        let said = connects(&with(&certificate, &versions), &trusted);
        println!("{said}");
        assert!(
            said.starts_with("NotSent ") && said.contains("certificate"),
            "{said}"
        );
    }
    let said = connects(&in_front(&server.at, Secure::No), &trusted);
    assert_eq!(said, "NotSent it has no TLS");
    // Whoever is in between can add something that is not secure. Nobody believes it.
    let said = connects(&in_front(&server.at, Secure::WithMore), &trusted);
    assert!(
        said.starts_with("NotSent ") && !said.contains("read this"),
        "{said}"
    );
    println!("{said}");

    // Stopping a query needs another connection, which is as secure.
    let database = server.database("secure");
    let at = with(&good, &versions);
    let printed = run(
        &folder("stopped_securely", STOPPED),
        &format!("{}?{trusted}", database.url_at(&at)),
    );
    assert_eq!(printed, "true\n0\n");
}

#[test]
fn a_server_on_another_computer_needs_a_secure_connection() {
    let Some(_) = server() else { return };
    let Some(address) = address_for_others() else {
        println!("this computer has no address for others");
        return;
    };
    let listener = TcpListener::bind((address, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    // It never comes to a password, whatever the URL says.
    for settings in ["", "?sslmode=disable", "?sslmode=prefer"] {
        std::thread::scope(|scope| {
            let heard = scope.spawn(|| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut heard = [0; 8];
                stream.read_exact(&mut heard).unwrap();
                stream.write_all(b"N").unwrap();
                let mut rest = heard.to_vec();
                hear(&mut stream, &mut rest);
                rest
            });
            let url = format!("postgres://me:hunter2@{address}:{port}/shop{settings}");
            let why = format!(
                "NotSent cannot connect to the database at {address}, port {port}: it has no TLS"
            );
            assert_eq!(connects(&url), why);
            assert_eq!(heard.join().unwrap(), [0, 0, 0, 8, 4, 210, 22, 47]);
        });
    }
}

/// The server itself gets a certificate.
#[test]
fn postgresql_can_be_secure_itself() {
    let Some(server) = server() else { return };
    // Nothing is different in native programs, and the server can only have one certificate.
    if env!("CARGO_CRATE_NAME").starts_with("native_") {
        return;
    }
    let certificate = Certificate::new("Server", &GOOD, None);
    // `|` stands for a new line.
    let [text, key] =
        [certificate.text(), certificate.key_text()].map(|text| text.replace('\n', "|"));
    let write = |text, file| {
        format!("copy (select '{text}') to program 'umask 077; tr \"|\" \"\\n\" > {file}';\n")
    };
    let settings = "alter system set ssl_cert_file = 'tests.pem';
                    alter system set ssl_key_file = 'tests.key';
                    alter system set ssl = on;
                    select pg_reload_conf()";
    server.ask(
        "postgres",
        &(write(text, "tests.pem") + &write(key, "tests.key") + settings),
    );

    let dir = folder(
        "secure",
        r#"
fn main() {
    match sql.connect(url("DATABASE_URL"), []) {
        Ok(db) => print(count(db, sql"select count(*) from pg_stat_ssl where pid = pg_backend_pid() and ssl"))
        Err(error) => print("${kind(error)} ${error}")
    }
}
"#,
    );
    let trusted = dir.join("trusted.pem");
    std::fs::write(&trusted, certificate.text()).unwrap();
    let place = format!("postgres://{}@{}/postgres", server.who, server.at);
    let secure = format!("{place}?sslrootcert={}", trusted.display());
    // It takes a moment until the server has read its new settings.
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let said = run(&dir, &secure);
        if said == "1\n" {
            break;
        }
        assert!(Instant::now() < end, "{said}");
        std::thread::sleep(Duration::from_millis(50));
    }
    // On the same computer, nobody has to ask for it.
    assert_eq!(run(&dir, &place), "0\n");
}

// Results that are too large.

const LARGE: &str = r#"
fn texts(db: sql.Database, most: Int) -> Result<Int, sql.Error> {
    let all: List<String> = db.all(sql"select repeat('x', 1000) from generate_series(1, ${most})")?
    return Ok(all.len())
}

fn main() {
    match sql.connect(url("DATABASE_URL"), []) {
        Ok(db) => {
            // Only one of these comes here.
            let one: Result<Option<String>, sql.Error> = db.first(sql"select repeat('x', 1000) from (select generate_series(1, 100000000)) n")
            print(match one { Ok(one) => match one { Some(text) => text.len(), None => 0 }, Err(_) => -1 })
            for most in [10, 500, 5000, 50000] { match texts(db, most) { Ok(n) => print(n), Err(error) => print(error) } }
        }
        Err(error) => print(error)
    }
}
"#;

#[test]
fn a_result_cannot_be_larger_than_the_memory() {
    let Some(server) = server() else { return };
    let database = server.database("large");
    let dir = folder("large", LARGE);
    let mut command = start::cns(&dir, &["run", "--memory", "10", "main.cns"]);
    let output = command
        .env("DATABASE_URL", database.url())
        .output()
        .unwrap();
    assert_eq!(as_text(&output.stdout), "1000\n10\n500\n5000\n");
    let why = as_text(&output.stderr);
    assert!(
        output.status.code() == Some(3) && why.contains("R0010"),
        "{why}"
    );
}
