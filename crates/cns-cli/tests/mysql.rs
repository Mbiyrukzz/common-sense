//! Runs programs that use a real server with MySQL.
//!
//! `tests/mysql/run.sh` starts one, and says where it is. Without it, there is nothing to do here.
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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use certificates::{Certificate, Contents, GOOD, SIGNS};
use servers::{
    Fate, Kind, SOON, Server, address_for_others, as_text, command, connects, false_server, folder,
    hear, in_parallel, printed, proxy, relay_secure, run, wait_until_quiet,
};

fn server() -> Option<&'static Server> {
    servers::server(Kind::Mysql)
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
    images::check("image", &open, "mediumblob", &[]);
}

// Values and errors.

const TYPES: &str = r#"
struct Row: sql.Row {
    int: Int, small: Int, tiny: Int, large: Decimal, float: Float, real: Float, yes: Bool, text: String, short: String,
    number: Decimal, day: Date, at: Time, stamp: Time, json: Json, mood: Mood, bits: Int
}
struct Values: sql.Row { a: Int, b: Float, c: Bool, d: Decimal, e: Date, f: Time, g: Json, h: String }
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
    let small = [-9223372036854775807 - 1, -32768, -128]
    let large = [9223372036854775807, 32767, 127]
    let json: List<Json> = [to_json(["a\"b", "\\", "ü😀"]), Json.Null]
    let _ = db.run(sql"insert into every values (${small[0]}, ${small[1]}, ${small[2]}, 0, ${-1.7976931348623157e308}, ${0.5}, ${false},
        ${""}, ${"abc"}, ${number("-0.000000000000000000000000000001")}, ${Date.new(1, 1, 1)}, ${time("0001-01-01T00:00:00Z")},
        ${time("1970-01-01T00:00:01Z")}, ${json[0]}, ${Mood.Fine}, 0)")?
    let _ = db.run(sql"insert into every values (${large[0]}, ${large[1]}, ${large[2]}, 18446744073709551615, ${5e-324}, ${-0.25}, ${true},
        ${"'; drop table every; --\\ \$1 ? a\0b ü😀\n"}, ${"é"}, ${number("12345678901234567890.12345")}, ${Date.new(9999, 12, 31)},
        ${time("9999-12-31T23:59:59.999999Z")}, ${time("2038-01-19T03:14:07.999999Z")}, ${json[1]}, ${Mood.Bad}, b'101')")?
    let rows: List<Row> = db.all(sql"select * from every order by `int`")?
    for row in rows {
        print("${row.int} ${row.small} ${row.tiny} ${row.large} ${row.float} ${row.real} ${row.yes} ${to_json(row.text)} ${row.short}")
        print("${row.number} ${row.day} ${row.at} ${row.stamp} ${row.json} ${row.bits}")
    }
    print(rows[0].int == small[0] && rows[1].int == large[0])
    print(rows[0].at == time("0001-01-01T00:00:00Z") && rows[1].at == time("9999-12-31T23:59:59.999999Z"))
    // Each of them finds its row as well, and a List of them.
    for row in rows {
        print(count(db, sql"select count(*) from every where `int` = ${row.int} and small = ${row.small} and `float` = ${row.float}
            and yes = ${row.yes} and text = ${row.text} and short = ${row.short} and number = ${row.number} and day = ${row.day}
            and at = ${row.at} and stamp = ${row.stamp} and json = ${row.json} and mood = ${row.mood} and large = ${row.large}"))
        print(count(db, sql"select count(*) from every where `int` in ${[row.int]} and `float` in ${[row.float, 1.0]}
            and yes in (${[row.yes]}) and text in ${[row.text, "a"]} and number in ${[row.number]} and day in ${[row.day]}
            and at in ${[row.at]} and mood in ${[row.mood]}"))
    }
    // MySQL would take each of these for a text if the query did not say what they are.
    let row: Option<Values> = db.first(sql"select ${small[0]} as a, ${0.1} as b, ${true} as c, ${number("-7.50")} as d,
        ${Date.new(2026, 12, 24)} as e, ${time("2026-12-24T09:30:00.123456Z")} as f, ${json[0]} as g, ${"18:30"} as h")?
    match row {
        Some(row) => print("${row.a} ${row.b} ${row.c} ${row.d} ${row.e} ${row.f} ${row.g} ${row.h}")
        None => print("nothing")
    }
    let some: List<Int> = db.all(sql"select n from (select 1 as n union all select 2 union all select 3) as t order by n limit ${1}, ${2}")?
    print(to_json(some))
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
    show(what, found)
}
fn text(db: sql.Database, what: String, query: Sql) {
    let found: Result<Option<String>, sql.Error> = db.first(query)
    show(what, found)
}

struct Small: sql.Row { small: Int16, share: Float32, level: UInt8 }

fn small(db: sql.Database) -> Result<Int, sql.Error> {
    let kept = Small { small: 300, share: 1.0 / 3.0, level: 200 }
    db.run(sql"insert into every (`int`, small, `real`) values (${kept.level}, ${kept.small}, ${kept.share})")?
    let found: Option<Small> = db.first(sql"select small, `real` as share, `int` as level from every where small = ${kept.small}")?
    if let Some(row) = found { print("${row.small} ${row.share} ${row.share == kept.share} ${row.level}") }
    let wrong: Result<Option<UInt8>, sql.Error> = db.first(sql"select small from every where small = ${kept.small}")
    match wrong { Ok(_) => print("fits"), Err(error) => print("too large for a UInt8: ${kind(error)} ${error}") }
    return db.run(sql"delete from every where small = ${kept.small}")
}

fn main() {
    let db = sql.connect(url("DATABASE_URL"), [
        sql"create table every (`int` bigint, small smallint, tiny tinyint, large bigint unsigned, `float` double, `real` float, yes boolean, text text,
            short varchar(3), number decimal(65, 30), day date, at datetime(6), stamp timestamp(6), json json, mood enum ('Fine', 'very bad'), bits bit(3))",
    ])
    match db {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            match work(db) { Ok(_) => {}, Err(error) => print("${kind(error)} ${error}") }
            match small(db) { Ok(_) => {}, Err(error) => print("${kind(error)} ${error}") }
            day(db, "no day", sql"select day from old")
            time_of(db, "no time", sql"select at from old")
            time_of(db, "duration", sql"select time'25:00:00'")
            text(db, "duration as text", sql"select time'-838:59:58.5'")
            decimal(db, "whole number", sql"select 7")
            int(db, "sum", sql"select sum(n) from (select 3 as n union all select 4) as t")
            int(db, "not whole", sql"select 7.5")
            int(db, "too large", sql"select 9223372036854775808")
            int(db, "year", sql"select cast('2026' as year)")
            float(db, "real", sql"select cast(0.1 as float)")
            float(db, "float", sql"select 1.5")
            text(db, "nothing", sql"select null")
            text(db, "bytes", sql"select x'00ff'")
            text(db, "place", sql"select point(1, 2)")
            decimal(db, "too many digits", sql"select ${number("0.0000000000000000000000000000001")}")
        }
    }
}
"#;

#[test]
fn every_type_comes_back_as_it_was() {
    let Some(server) = server() else { return };
    let database = server.database("types");
    // Tables from before version 5.7 can have these.
    database.ask(
        "create table old (day date, at datetime);
         set sql_mode = '';
         insert into old values ('0000-00-00', '0000-00-00 00:00:00')",
    );
    let printed = run(&folder("types", TYPES), &database.url());
    let expected = r#"
-9223372036854775808 -32768 -128 0 -1.7976931348623157e308 0.5 false "" abc
-0.000000000000000000000000000001 0001-01-01 0001-01-01T00:00:00Z 1970-01-01T00:00:01Z ["a\"b","\\","ü😀"] 0
9223372036854775807 32767 127 18446744073709551615 5e-324 -0.25 true "'; drop table every; --\\ $1 ? a\u0000b ü😀\n" é
12345678901234567890.12345000000000 9999-12-31 9999-12-31T23:59:59.999999Z 2038-01-19T03:14:07.999999Z null 5
true
true
1
1
1
1
-9223372036854775808 0.1 true -7.50 2026-12-24 2026-12-24T09:30:00.123456Z ["a\"b","\\","ü😀"] 18:30
[2,3]
300 0.33333334 true 200
too large for a UInt8: Failed expected a number from 0 to 255, found another
no day: Failed expected a date such as 2026-12-24, found another text
no time: Failed expected a time such as 2026-12-24T09:30:00Z, found another text
duration: Failed expected a time such as 2026-12-24T09:30:00Z, found another text
duration as text: "-838:59:58.500000"
whole number: 7
sum: 7
not whole: Failed expected a whole number, found another exact number
too large: Failed expected a whole number, found another exact number
year: 2026
real: 0.1
float: 1.5
nothing: Failed expected a text, found null
bytes: Failed expected a text, found bytes
place: Failed expected a text, found bytes
too many digits: Failed MySQL can only keep 30 digits after the point
"#;
    assert_eq!(printed.trim(), expected.trim());
    // What is really there, in the words of the server.
    let stored = database.ask(
        "set names utf8mb4; set time_zone = '+00:00';
         select small, `float`, yes, hex(text), number, day, at, stamp, json, mood, bits + 0 from every order by `int`",
    );
    let text: String = "'; drop table every; --\\ $1 ? a\0b ü😀\n"
        .bytes()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    let expected = format!(
        "-32768|-1.7976931348623157e308|0||-0.000000000000000000000000000001|0001-01-01|0001-01-01 00:00:00.000000\
         |1970-01-01 00:00:01.000000|[\"a\\\"b\", \"\\\\\", \"ü😀\"]|Fine|0\n\
         32767|5e-324|1|{text}|12345678901234567890.123450000000000000000000000000|9999-12-31\
         |9999-12-31 23:59:59.999999|2038-01-19 03:14:07.999999|null|very bad|5"
    );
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

fn add(db: sql.Database, name: String) -> Result<Int, sql.Error> {
    let work = db.begin()?
    let _ = work.run(sql"insert into numbered (name) values (${name})")?
    let id: Option<Int> = work.first(sql"select last_insert_id()")?
    let _ = work.commit()?
    return Ok(match id { Some(id) => id, None => -1 })
}

fn create(db: sql.Database) -> Result<Int, sql.Error> {
    let work = db.begin()?
    let _ = work.run(sql"insert into numbered (name) values ('lost')")?
    let _ = work.run(sql"create table more (id int)")?
    return work.commit()
}

fn main() {
    let steps = [
        sql"create table users (id bigint primary key, name varchar(50) not null unique, age smallint check (age > 0), team varchar(50), place int, unique both_of_them (team, place),
            born date, about json, unique ((id * 2)))",
        sql"create table notes (writer bigint not null, text varchar(5), foreign key (writer) references users (id))",
        sql"create trigger refuses before delete on notes for each row signal sqlstate '45000' set message_text = 'no notes on Sundays'",
        sql"create table numbered (id int auto_increment primary key, name varchar(50))",
        sql"create function writes() returns int begin insert into numbered (name) values ('by a function'); return 5; end",
    ]
    match sql.connect(url("DATABASE_URL"), steps) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            let secret = "hunter2"
            show("user", db.run(sql"insert into users values (1, ${secret}, 30, ${secret}, 1, null, null)"))
            show("same key", db.run(sql"insert into users (id, name) values (1, 'b')"))
            show("same name", db.run(sql"insert into users (id, name) values (2, ${secret})"))
            show("same place", db.run(sql"insert into users (id, name, team, place) values (2, 'b', ${secret}, 1)"))
            show("check", db.run(sql"insert into users (id, name, age) values (3, ${secret}, -5)"))
            show("not null", db.run(sql"insert into users (id, name) values (${4}, null)"))
            show("missing", db.run(sql"insert into users (id) values (${4})"))
            show("nobody", db.run(sql"insert into notes values (${5}, ${"hunt2"})"))
            show("too long", db.run(sql"insert into notes values (1, ${secret})"))
            show("note", db.run(sql"insert into notes values (1, 'a')"))
            show("refused", db.run(sql"delete from notes"))
            show("used", db.run(sql"delete from users"))
            show("not a number", db.run(sql"update users set age = ${secret}"))
            show("in the text", db.run(sql"update users set age = 'hunter2'"))
            show("compared", db.run(sql"update users set age = 5 where name = 0"))
            show("too large", db.run(sql"update users set age = ${100000}"))
            show("overflow", rows(db, sql"select ${9223372036854775807} + 1"))
            show("not a day", db.run(sql"update users set born = ${secret}"))
            show("not JSON", db.run(sql"update users set about = ${secret}"))
            show("not JSON either", rows(db, sql"select cast(${secret} as json)"))
            show("by zero", db.run(sql"update users set age = ${1} / ${0}"))
            show("a pattern", rows(db, sql"select 'a' where 'a' regexp ${"hunter2("}"))
            show("syntax", db.run(sql"selec ${secret}"))
            show("no table", db.run(sql"delete from missing"))
            show("no column", db.run(sql"update users set missing = 1"))
            show("two", db.run(sql"delete from notes; delete from users"))
            show("empty", db.run(sql" -- nothing"))
            show("begin", db.run(sql"begin"))
            show("setting", db.run(sql"set time_zone = '+03:00'"))
            show("variable", rows(db, sql"select @a"))
            show("last id", rows(db, sql"select last_insert_id()"))
            show("rows for run", db.run(sql"select 1"))
            show("rows for run again", db.run(sql"select writes()"))
            show("no rows", rows(db, sql"insert into users (id, name) values (9, 'i')"))
            show("a locked row", rows(db, sql"select name from users where id = 1 for update"))
            show("an int", rows(db, sql"select id from users"))
            show("users", Ok(count(db, sql"select count(*) from users")))
            show("nothing was added", Ok(count(db, sql"select count(*) from numbered")))
            show("a function", Ok(count(db, sql"select writes()")))
            show("a function again", Ok(count(db, sql"select writes()")))
            show("added", Ok(count(db, sql"select count(*) from numbered")))
            show("id", add(db, "a"))
            show("next id", add(db, "b"))
            show("a table in a transaction", create(db))
            show("nothing is lost", Ok(count(db, sql"select count(*) from numbered where name = 'lost'")))
            show("the same again", db.run(sql"update users set name = name"))
            show("a view", db.run(sql"create view names as select name from users"))
            show("with a value", db.run(sql"create table other (a int default ${5})"))
            show("nothing works any more", rows(db, sql"select name from names"))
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
    let near = "check the manual that corresponds to your MySQL server version for the right \
                syntax to use near";
    let expected = format!(
        r#"
user: 1
same key: Exists: there is already one with the same users.id
same name: Exists: there is already one with the same users.name
same place: Exists: there is already one with the same users.team, users.place
check: NotAllowed: this is not allowed: Check constraint 'users_chk_1' is violated.
not null: NotAllowed: this is not allowed: Column 'name' cannot be null
missing: NotAllowed: this is not allowed: Field 'name' doesn't have a default value
nobody: NotAllowed: this is not allowed: Cannot add or update a child row: a foreign key constraint fails (`DB`.`notes`, CONSTRAINT `notes_ibfk_1` FOREIGN KEY (`writer`) REFERENCES `users` (`id`))
too long: Failed: Data too long for column 'text' at row 1
note: 1
refused: NotAllowed: this is not allowed: no notes on Sundays
used: NotAllowed: this is not allowed: Cannot delete or update a parent row: a foreign key constraint fails (`DB`.`notes`, CONSTRAINT `notes_ibfk_1` FOREIGN KEY (`writer`) REFERENCES `users` (`id`))
not a number: Failed: a value does not fit for the column `age`
in the text: Failed: a value does not fit for the column `age`
compared: Failed: a value does not fit for its type
too large: Failed: Out of range value for column 'age' at row 1
overflow: Failed: a number is out of range
not a day: Failed: a value does not fit for the column `born`
not JSON: Failed: Invalid JSON text: "Invalid value." at position 0 in value for column 'users.about'.
not JSON either: Failed: Invalid JSON text in argument 1 to function cast_as_json: "Invalid value." at position 0.
by zero: Failed: Division by 0
a pattern: Failed: Mismatched parenthesis in regular expression.
syntax: Failed: You have an error in your SQL syntax; {near} 'selec ?' at line 1
no table: Failed: Table 'DB.missing' doesn't exist
no column: Failed: Unknown column 'missing' in 'field list'
two: Failed: this is more than one query
empty: Failed: there is no query in it
begin: Failed: `begin`, `commit` and the like cannot be used in a query; for a transaction, there is `db.begin()`
setting: Failed: `set` is for one connection, but the next query can have another one
variable: Failed: `@a` is for one connection, but the next query can have another one
last id: Failed: `last_insert_id()` could be about the row of another task; use it in a transaction, after the `insert`
rows for run: Failed: this query gives rows, so it needs `all` or `first`
rows for run again: Failed: this query gives rows, so it needs `all` or `first`
no rows: Failed: this query gives no rows, so it needs `run`
a locked row: 1
an int: Failed: expected a text, found a whole number
users: 1
nothing was added: 0
a function: 5
a function again: 5
added: 2
id: 3
next id: 4
a table in a transaction: Failed: MySQL cannot undo `create`, so it cannot be in a transaction
nothing is lost: 0
the same again: 1
a view: 0
with a value: Failed: You have an error in your SQL syntax; {near} 'cast(? as signed))' at line 1
nothing works any more: 1
"#
    )
    .replace("DB", &database.name);
    for (printed, expected) in printed.lines().zip(expected.trim().lines()) {
        assert_eq!(printed, expected);
    }
    assert_eq!(printed.trim(), expected.trim());
}

const ONLY_READS: &str = r#"
fn main() {
    match sql.connect(url("DATABASE_URL"), [sql"create table t (n bigint)"]) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            let add = sql"insert into t values (1)"
            let _ = db.run(add)
            // For a moment, this connection can change something without a transaction.
            let _ = db.run(sql"create table u (n bigint)")
            let rows: Result<List<Int>, sql.Error> = db.all(add)
            match rows { Ok(_) => print("there are rows"), Err(error) => print(error) }
            print(count(db, sql"select count(*) from t"))
        }
    }
}
"#;

#[test]
fn a_query_for_rows_changes_nothing_if_there_are_none() {
    let Some(server) = server() else { return };
    let database = server.database("only_reads");
    let printed = run(&folder("only_reads", ONLY_READS), &database.url());
    let why = "this query gives no rows, so it needs `run`";
    assert_eq!(printed, format!("{why}\n1\n"));
}

// Steps.

const STEPS: &str = r#"
fn main() {
    let how = url("STEPS")
    var steps = [
        sql"create table t (n bigint)",
        sql"insert into t select 1 + sleep(0.3)",
        sql"alter table t add column m int",
    ]
    if how == "older" { let _ = steps.pop() }
    if how == "changed" { steps[1] = sql"insert into t select 2" }
    if how == "newer" || how == "failing" || how == "same" { steps.push(sql"create table u (n bigint)") }
    if how == "failing" { steps.push(sql"insert into missing values (1)") }
    if how == "same" { steps.push(sql"create unique index n on t (n)") }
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
            "select (select count(*) from t), (select count(*) from cns_steps where is_done), (select count(*) from cns_steps),
             (select count(*) from information_schema.tables where table_schema = database())",
        )
    };
    assert_eq!(state(), "1|3|3|2");
    let database_name = &database.name;
    for (how, why) in [
        (
            "older",
            "this database has had 3 steps, but the program only knows 2, so the program is too \
             old for it"
                .to_string(),
        ),
        (
            "changed",
            "step 2 is not the one that this database has had; to change something, add a new \
             step at the end"
                .to_string(),
        ),
        // What was before it cannot be undone, so it stays.
        (
            "failing",
            format!("step 5: Table '{database_name}.missing' doesn't exist"),
        ),
    ] {
        assert_eq!(run(how), format!("Failed: {why}\n"));
    }
    assert_eq!(state(), "1|4|4|3");
    assert_eq!(run("newer"), "1\n");
    assert_eq!(state(), "1|4|4|3");
    // It did not work, so nothing has happened, and it can be done again.
    database.ask("insert into t values (1, 1)");
    let same = "Failed: step 5: there are already rows with the same t.n\n";
    assert_eq!([run("same"), run("same")], [same, same]);
    assert_eq!(state(), "2|4|4|3");
    database.ask("delete from t where m = 1");
    assert_eq!(run("same"), "1\n");
    assert_eq!(state(), "1|5|5|3");
}

const ENDS: &str = r#"
fn main() {
    let steps = [
        sql"create table a (n bigint)",
        sql"insert into a values (1), (2), (3)",
        sql"create trigger b before delete on a for each row signal sqlstate '45000'",
        sql"alter table a add column c int",
        sql"update a set c = n + 1",
        sql"create table d (n int)",
    ]
    match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => print(count(db, sql"select sum(c) from a"))
        Err(error) => print("${kind(error)}: ${error}")
    }
}
"#;

const GIVES_UP: &str = r#"
fn open(how: String) {
    let steps = [
        sql"create table a (n bigint)",
        sql"create table b (primary key (n)) select 1 as n, sleep(5) as s",
    ]
    match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => print("${how}: ${count(db, sql"select count(*) from b")}")
        Err(error) => print("${how}: ${kind(error)}: ${error}")
    }
}

fn main() {
    // Everybody can see what their own connections do, in all databases.
    match sql.connect(url("OTHER_URL"), []) {
        Err(error) => print("cannot open: ${error}")
        Ok(other) => {
            for _ in 0..1 {
                scope {
                    spawn open("stopped")
                    while count(other, sql"select count(*) from information_schema.processlist where info like 'create table b %' and db = ${url("DATABASE")}") == 0 {
                        sleep(Duration.milliseconds(10))
                    }
                    continue
                }
            }
            open("again")
        }
    }
}
"#;

/// A task that is stopped does not know what has become of its step.
#[test]
fn a_stopped_step_is_noticed() {
    let Some(server) = server() else { return };
    let database = server.database("gives_up");
    let other = server.database("gives_up_other");
    let mut command = command(&folder("gives_up", GIVES_UP), &database.url());
    command
        .env("OTHER_URL", other.url())
        .env("DATABASE", &database.name);
    let printed = printed(command.output().unwrap());
    let why = "again: Failed: a program has ended in the middle of step 2, and";
    assert!(printed.starts_with(why), "{printed}");
    let steps = database.ask("select position, is_done from cns_steps order by position");
    assert_eq!(steps, "1|1\n2|0");
}

/// The connection breaks at every point, so a program does not get any further, and the server
/// does not hear the rest.
#[test]
fn a_program_that_ends_in_the_middle_of_a_step_is_noticed() {
    let Some(server) = server() else { return };
    let dir = folder("ends", ENDS);
    /// From where until where to break it, for what goes to the server and what comes from there.
    /// Before it, nothing happens, and after it, all is done.
    const WHERE: [(usize, usize); 2] = [(1_000, 4_300), (700, 2_500)];
    let usual = match env!("CARGO_CRATE_NAME").starts_with("native_") {
        true => 40,
        false => 160,
    };
    let [whole, noticed, undone] = [const { AtomicUsize::new(0) }; 3];
    in_parallel(usual, |i| {
        let database = server.database(&format!("ends_{i}"));
        let mut breaks = [usize::MAX; 2];
        let (start, end) = WHERE[i % 2];
        breaks[i % 2] = start + i / 2 * (end - start) / (usual / 2);
        let (at, _) = proxy(&server.at, move |_| Fate {
            breaks,
            changes: None,
        });
        let first = run(&dir, &database.url_at(&at));
        wait_until_quiet(&database);
        // What is there of each step.
        let look = || {
            database.ask(
                "select (select count(*) from information_schema.tables where table_schema = database() and table_name = 'a'),
                 (select count(*) from information_schema.triggers where trigger_schema = database()),
                 (select count(*) from information_schema.columns where table_schema = database() and column_name = 'c'),
                 (select count(*) from information_schema.tables where table_schema = database() and table_name = 'd')",
            )
        };
        let steps = match database
            .ask("select count(*) from information_schema.tables where table_schema = database() and table_name = 'cns_steps'")
            .as_str()
        {
            "0" => String::new(),
            _ => database.ask("select is_done from cns_steps order by position"),
        };
        let done = steps.lines().filter(|line| *line == "1").count();
        let there = look();
        // Whatever is marked is there.
        let tables: Vec<bool> = there.split('|').map(|count| count == "1").collect();
        for (step, is_there) in [1, 3, 4, 6].into_iter().zip(&tables) {
            assert!(done < step || *is_there, "{done} steps, but {there}");
        }
        let second = run(&dir, &database.url());
        if steps.lines().all(|line| line == "1") {
            // It goes on where the first one has ended.
            assert_eq!(second, "9\n", "after {done} steps: {first}");
            whole.fetch_add(1, Ordering::Relaxed);
            return;
        }
        noticed.fetch_add(1, Ordering::Relaxed);
        let step = done + 1;
        let why =
            format!("a program has ended in the middle of step {step}, and MySQL cannot undo it");
        assert!(second.contains(&why), "{second}");
        // It says what to do.
        let is_there = match step {
            1 => tables[0],
            3 => tables[1],
            4 => tables[2],
            6 => tables[3],
            _ => panic!("step {step} can be undone"),
        };
        let which = if is_there { "update" } else { "delete" };
        undone.fetch_add(usize::from(!is_there), Ordering::Relaxed);
        let query = second
            .split('`')
            .find(|part| part.starts_with(which))
            .unwrap();
        database.ask(query);
        assert_eq!(run(&dir, &database.url()), "9\n", "{query}");
    });
    println!(
        "{whole:?} times it goes on, {noticed:?} times somebody has to look, and {undone:?} times it is not done"
    );
    assert!(whole.load(Ordering::Relaxed) > 0 && noticed.load(Ordering::Relaxed) > 0);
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
        let connections = count(db, sql"select count(*) from information_schema.processlist where db = database()")
        if connections > 10 { print("there are ${connections} connections") }
        sleep(Duration.milliseconds(2))
    }
}

fn main() {
    let steps = [
        sql"create table accounts (id bigint primary key, amount bigint not null)",
        sql"create table moves (source bigint, target bigint, amount bigint)",
        sql"insert into accounts with recursive n as (select 0 as i union all select i + 1 from n where i < 19) select i, 1000 from n",
        sql"create table counts (id bigint primary key, n bigint not null)",
        sql"insert into counts with recursive n as (select 0 as i union all select i + 1 from n where i < 99) select i, 0 from n",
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
    let printed = run(&folder("transfers", TRANSFERS), &database.url());
    let again = printed.trim().strip_prefix("again: ").expect(&printed);
    println!("{again} transactions had to start again");
    assert_ne!(again, "0");
    let query = "select sum(amount), (select count(*) from moves), (select sum(n) from counts)
                 from accounts";
    assert_eq!(database.ask(query), "20000|200|2000");
}

const STOPPED: &str = r#"
fn sleeps(db: sql.Database) -> Int { return count(db, sql"select sleep(60)") }

fn adds(db: sql.Database) -> Result<Int, sql.Error> { return db.run(sql"insert into t select 1 + sleep(60)") }

fn changes(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (2)")?
    let _ = change.run(sql"insert into t select 3 + sleep(60)")?
    return change.commit()
}

fn holds(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (4)")?
    sleep(Duration.minutes(1))
    return change.commit()
}

fn rows(db: sql.Database) -> Int {
    return count(db, sql"select count(*) from many a, many b, many c, many d, many e, many f where a.n + b.n + c.n + d.n + e.n + f.n = 1")
}

fn attempt(db: sql.Database, how: Int) {
    if how == 0 { let _ = sleeps(db) }
    if how == 1 { let _ = rows(db) }
    if how == 2 { let _ = adds(db) }
    if how == 3 { let _ = changes(db) }
    if how == 4 { let _ = holds(db) }
    print("${how} came to an end")
}

fn clients(db: sql.Database) -> Int {
    return count(db, sql"select count(*) from information_schema.processlist where db = database()")
}

// How many queries still do something, except for the one that asks.
fn left(db: sql.Database) -> Int {
    return count(db, sql"select count(*) from information_schema.processlist where db = database() and command <> 'Sleep' and id <> connection_id()")
}

fn main() {
    let steps = [
        sql"create table t (n bigint)",
        sql"create table many (n bigint)",
        sql"insert into many with recursive n as (select 0 as i union all select i + 1 from n where i < 300) select i from n",
    ]
    match sql.connect(url("DATABASE_URL"), steps) {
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

const STOPPED_ONCE: &str = r#"
fn main() {
    match sql.connect(url("DATABASE_URL"), []) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => {
            for _ in 0..1 {
                scope {
                    spawn count(db, sql"select sleep(20)")
                    sleep(Duration.milliseconds(300))
                    continue
                }
            }
            print(count(db, sql"select 6 * 7"))
        }
    }
}
"#;

/// Several servers can share an address, and each counts its connections by itself. So the number of
/// one belongs to somebody else on another server.
#[test]
fn a_query_is_only_stopped_on_its_own_server() {
    let Some(server) = server() else { return };
    let database = server.database("own");
    let dir = folder("own", STOPPED_ONCE);
    let name = database.ask("select @@server_uuid");
    assert_eq!(name.len(), 36);
    for is_same in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap().to_string();
        let heard = Arc::new(Mutex::new(Vec::<u8>::new()));
        let (everything, name, to) = (Arc::clone(&heard), name.clone(), server.at.clone());
        std::thread::spawn(move || {
            for (i, client) in listener.incoming().enumerate() {
                let (mut client, mut server) = (client.unwrap(), TcpStream::connect(&to).unwrap());
                let mut back = (server.try_clone().unwrap(), client.try_clone().unwrap());
                let (everything, name) = (Arc::clone(&everything), name.clone());
                std::thread::spawn(move || {
                    let mut buffer = [0; 4096];
                    while let Ok(count @ 1..) = client.read(&mut buffer) {
                        everything.lock().unwrap().extend(&buffer[..count]);
                        let _ = server.write_all(&buffer[..count]);
                    }
                    let _ = server.shutdown(Shutdown::Both);
                });
                std::thread::spawn(move || {
                    let mut buffer = [0; 4096];
                    while let Ok(count @ 1..) = back.0.read(&mut buffer) {
                        let said = &mut buffer[..count];
                        let place = said.windows(36).position(|part| part == name.as_bytes());
                        // From the second one on, it is another server.
                        if let (Some(place), true) = (place, i > 0 && !is_same) {
                            said[place] = if said[place] == b'0' { b'1' } else { b'0' };
                        }
                        let _ = back.1.write_all(said);
                    }
                    let _ = back.1.shutdown(Shutdown::Both);
                });
            }
        });
        assert_eq!(run(&dir, &database.url_at(&at)), "42\n");
        let heard = heard.lock().unwrap();
        let is_ended = heard.windows(6).any(|part| part == b"\x03kill ");
        assert_eq!(is_ended, is_same);
    }
}

// `u` and `v` are two tables, because an `update` also waits for an `alter table` that waits. After
// that, it has ten more seconds for the row.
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
    let _ = change.run(sql"update v set n = n + 1")?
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
fn alter(db: sql.Database) {
    sleep(Duration.milliseconds(500))
    show("alter", Time.now(), db.run(sql"alter table v add column m int"))
}

fn main() {
    let steps = [sql"create table t (n bigint)", sql"create table u (n bigint)", sql"insert into u values (0)", sql"create table v (n bigint)", sql"insert into v values (0)"]
    match sql.connect(url("DATABASE_URL"), steps) {
        Err(error) => print("cannot open: ${error}")
        Ok(db) => match sql.connect("${url("DATABASE_URL")}?ssl-mode=preferred", steps) {
            Err(error) => print("cannot open: ${error}")
            Ok(other) => {
                scope {
                    for i in 0..10 { spawn outside(db, i) }
                    spawn hold(other)
                    spawn update(other)
                    spawn alter(other)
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
    let locked = |what| format!("{what}: Again {others} something was locked for 10 seconds true");
    let busy = format!(
        "outside: Again {others} the database was busy with something else for 10 seconds true"
    );
    // As soon as one of them has given up, there is a connection for the others.
    let expected = [
        locked("alter"),
        "holds: ok true".to_string(),
        busy,
        "outside: ok true".to_string(),
        locked("update"),
    ];
    assert_eq!(lines, expected, "{printed}");
}

// Connections that end.

const ENDED: &str = r#"
// Ends all other connections to this database.
fn end_others(db: sql.Database) {
    let others: Result<List<Int>, sql.Error> = db.all(sql"select id from information_schema.processlist where db = database() and id <> connection_id()")
    match others {
        Ok(others) => {
            for id in others {
                // It is still in the list for a moment after it has ended.
                match db.run(sql"kill " + number(id)) { Ok(_) => {}, Err(_) => {} }
            }
            while count(db, sql"select count(*) from information_schema.processlist where id in ${others}") > 0 { sleep(Duration.milliseconds(1)) }
            // What is between here and the server can take a moment to pass this on.
            sleep(Duration.milliseconds(200))
        }
        Err(error) => print("cannot end them: ${error}")
    }
}

// `kill` takes no values.
fn number(n: Int) -> Sql {
    let digits = [sql"0", sql"1", sql"2", sql"3", sql"4", sql"5", sql"6", sql"7", sql"8", sql"9"]
    if n < 10 { return copy(digits[n]) }
    return number(n / 10) + copy(digits[n % 10])
}

fn asks(db: sql.Database) { let _ = count(db, sql"select sleep(0.2)") }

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
        Ok(db) => match sql.connect("${url("DATABASE_URL")}?ssl-mode=preferred", steps) {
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
    let lines: Vec<&str> = printed.lines().collect();
    let [all, first, second, after] = lines[..] else {
        panic!("{printed}");
    };
    assert_eq!([all, after], ["50", "50"], "{printed}");
    for line in [first, second] {
        assert!(
            line.starts_with("NotSent: this could not be sent: "),
            "{printed}"
        );
    }
}

const BROKEN: &str = r#"
fn change(db: sql.Database, id: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into t values (${id}, 1)")?
    let _ = change.run(sql"insert into t values (${id}, 2)")?
    return change.commit()
}

fn add(db: sql.Database, id: Int) -> Result<Int, sql.Error> {
    // The function also adds something.
    let added: Option<Int> = db.first(sql"select adds(${id})")?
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
    let steps = [
        sql"create table t (id bigint, part bigint, primary key (id, part))",
        sql"create function adds(id bigint) returns bigint begin insert into t values (id, 1), (id, 2); return id; end",
    ]
    for _ in 0..1000 {
        match sql.connect(url("DATABASE_URL"), steps) {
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
    let database = server.database("names");
    let name = &database.name;
    let port = at.rsplit_once(':').unwrap().1;
    let place = format!("cannot connect to the database at 127.0.0.1, port {port}: ");
    let at = format!("127.0.0.1:{port}");
    let connects = |url: String| {
        let said = connects(&url);
        assert!(!said.contains("hunter2"), "{said}");
        said.replace(&place, "")
    };
    assert_eq!(connects(format!("mysql://{who}@{at}/{name}")), "42");
    let user = who.split_once(':').unwrap().0;
    let denied = |said: String, user: &str| {
        let start = format!("Failed Access denied for user '{user}'@'");
        assert!(said.starts_with(&start), "{said}");
    };
    denied(
        connects(format!("mysql://{user}:hunter2@{at}/{name}")),
        user,
    );
    denied(connects(format!("mysql://{user}@{at}/{name}")), user);
    // The server does not say that there is nobody with this name. So it wants to check the password in
    // some way, which is not the same for all of them.
    for i in 0..10 {
        let user = format!("nobody{i}");
        for password in ["", ":hunter2"] {
            let said = connects(format!("mysql://{user}{password}@{at}/{name}"));
            denied(said, &user);
        }
    }
    // Whether it is missing is a secret.
    denied(connects(format!("mysql://{who}@{at}/missing")), user);
    // Nobody listens there any more.
    let free = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let said = connects(format!("mysql://{who}@{free}/{name}"));
    assert!(
        said.starts_with("NotSent ") && said.contains("refused"),
        "{said}"
    );
    // The server forgets who was there, and wants the password itself once more.
    server.ask_anywhere("flush privileges");
    assert_eq!(connects(format!("mysql://{who}@{at}/{name}")), "42");
    // One without a password.
    let guest = format!("{name}_guest");
    server.ask_anywhere(&format!(
        "drop user if exists {guest}; create user {guest}; grant all on {name}.* to {guest}"
    ));
    assert_eq!(connects(format!("mysql://{guest}@{at}/{name}")), "42");
    server.ask_anywhere(&format!("alter user {guest} require ssl"));
    let said = connects(format!("mysql://{guest}@{at}/{name}"));
    denied(said, &guest);
    server.ask_anywhere(&format!("drop user {guest}"));
    // An account from an older version, for which the server always wants the password itself.
    server.ask_anywhere(&format!(
        "create user {guest} identified with sha256_password by 'its:own'; grant all on {name}.* to {guest}"
    ));
    let with = |password: &str| connects(format!("mysql://{guest}{password}@{at}/{name}"));
    assert_eq!(with(":its%3Aown"), "42");
    denied(with(":hunter2"), &guest);
    denied(with(""), &guest);
    server.ask_anywhere(&format!("drop user {guest}"));
}

/// What MySQL would say first, with a nonce that consists of `n`.
fn hello(version: &str, can: u32) -> Vec<u8> {
    let can = can.to_le_bytes();
    packet(
        0,
        &[
            &[10],
            version.as_bytes(),
            &[0, 7, 0, 0, 0],
            b"nnnnnnnn\0",
            &can[..2],
            &[255, 2, 0],
            &can[2..],
            &[21],
            &[0; 10],
            b"nnnnnnnnnnnn\0",
            b"caching_sha2_password\0",
        ],
    )
}

/// Everything, but without a secure connection.
const ALL: u32 = 0xdfff_f7ff;

fn packet(number: u8, parts: &[&[u8]]) -> Vec<u8> {
    let inside = parts.concat();
    let size = (inside.len() as u32).to_le_bytes();
    [&size[..3], &[number], &inside].concat()
}

/// The password itself is only for the server. Whoever takes its place on the same computer can
/// ask for it, as the server can. But it never goes out as it is, and never in an old way.
#[test]
fn a_false_server_does_not_get_the_password_as_it_is() {
    let Some(_) = server() else { return };
    let strange = "NotSent it does not speak the language of MySQL";
    let old = "Failed it keeps the password in an old way that is not safe any more";
    let good = || hello("8.4.0", ALL);
    let other = |name: &str| packet(2, &[&[0xfe], name.as_bytes(), b"\0nnnnnnnnnnnnnnnnnnnn\0"]);
    let mut all = Vec::new();
    for (first, second, why) in [
        // What it says first.
        (
            hello("5.7.44", ALL),
            vec![],
            "Failed this version of MySQL is too old",
        ),
        (
            hello("8.0.18", ALL),
            vec![],
            "Failed this version of MySQL is too old",
        ),
        (
            hello("5.5.5-10.11.6-MariaDB", ALL),
            vec![],
            "Failed this is MariaDB",
        ),
        (
            hello("11.4.2-MariaDB-log", ALL),
            vec![],
            "Failed this is MariaDB",
        ),
        (
            hello("8.4.0", 0x200),
            vec![],
            "Failed this server cannot do what",
        ),
        (b"SSH-2.0-OpenSSH_9.6\r\n".to_vec(), vec![], strange),
        (packet(0, &[&[10], b"8.4.0"]), vec![], strange),
        (packet(0, &[]), vec![], strange),
        (packet(1, &[&good()[4..]]), vec![], strange),
        (
            packet(0, &[&[0xff, 0x10, 0x04], b"Too many connections"]),
            vec![],
            "NotSent Too many connections",
        ),
        (
            packet(
                0,
                &[&[0xff, 0x6a, 0x04], b"Host 'a' is not allowed to connect"],
            ),
            vec![],
            "Failed Host 'a' is not allowed to connect",
        ),
        (
            vec![],
            vec![],
            "NotSent the server has closed the connection",
        ),
        // How it wants to check the password.
        (good(), other("mysql_native_password"), old),
        (good(), packet(2, &[&[0xfe]]), old),
        (
            good(),
            other("mysql_clear_password"),
            "Failed it wants to check the password in an unknown way: `mysql_clear_password`",
        ),
        (
            good(),
            packet(2, &[&[0xfe], b"caching_sha2_password\0short\0"]),
            strange,
        ),
        (good(), packet(2, &[&[1, 9]]), strange),
        (good(), packet(5, &[&[1, 3]]), strange),
        (good(), packet(2, &[&[1, 4]]), "Failed it has no good key"),
        // It says that all is well, and then nothing makes sense.
        (good(), packet(2, &[&[0, 0, 0, 2, 0, 0, 0]]), strange),
    ] {
        all.push(false_server(Kind::Mysql, |stream, heard| {
            stream.write_all(&first).unwrap();
            if second.is_empty() {
                stream.shutdown(Shutdown::Write).unwrap();
                return;
            }
            hear(stream, heard);
            stream.write_all(&second).unwrap();
            hear(stream, heard);
            // Only one of them asks for a key, and any other hears what is not an answer.
            let _ = stream.write_all(&packet(4, &[&[1], b"-----BEGIN PUBLIC KEY-----"]));
        }));
        let said = &all.last().unwrap().0;
        assert!(said.starts_with(why), "{why}: {said}");
    }
    // It never says anything.
    all.push(false_server(Kind::Mysql, |stream, heard| {
        hear(stream, heard);
    }));
    assert_eq!(
        all.last().unwrap().0,
        "NotSent it does not answer\nit took long"
    );
    for (said, heard) in all {
        let heard = String::from_utf8_lossy(&heard);
        assert!(!heard.contains("hunter2"), "{said}: {heard}");
        assert!(!said.contains("hunter2"), "{said}");
    }
}

// Secure connections.

/// What somebody in front of the server does if a program wants a secure connection.
enum Secure {
    /// Says something else before it is secure.
    WithMore,
    With(Arc<rustls::ServerConfig>),
}

/// Stands in front of a server, and has another certificate.
fn in_front(to: &str, how: Secure) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (to, how) = (to.to_string(), Arc::new(how));
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let (mut client, to, how) = (client.unwrap(), to.clone(), Arc::clone(&how));
            std::thread::spawn(move || {
                let mut server = TcpStream::connect(to).unwrap();
                pass(&mut server, &mut client);
                // The program only says what it can do, and that it wants to be secure.
                let wish = pass(&mut client, &mut server);
                assert_eq!(wish.len(), 32 + 4);
                assert_ne!(wish[5] & 8, 0);
                match &*how {
                    Secure::WithMore => {
                        let more = packet(2, &[&[0xff, 0x15, 0x04], b"#28000read this"]);
                        client.write_all(&more).unwrap();
                        hear(&mut client, &mut Vec::new());
                    }
                    Secure::With(config) => {
                        let server = certificates::trusting(server);
                        server.sock.set_read_timeout(SOON).unwrap();
                        relay_secure(client, config, server);
                    }
                }
            });
        }
    });
    format!("localhost:{port}")
}

/// Hands one packet over.
fn pass(from: &mut TcpStream, to: &mut TcpStream) -> Vec<u8> {
    let mut packet = vec![0; 4];
    from.read_exact(&mut packet).unwrap();
    let size = usize::from(packet[0]) | usize::from(packet[1]) << 8;
    packet.resize(4 + size, 0);
    from.read_exact(&mut packet[4..]).unwrap();
    to.write_all(&packet).unwrap();
    packet
}

#[test]
fn a_secure_connection_is_only_for_the_right_server() {
    let Some(server) = server() else { return };
    let database = server.database("secure");
    let signs = Certificate::new("Tests", &SIGNS, None);
    let dir = start::place().join("trusted");
    std::fs::create_dir_all(&dir).unwrap();
    let trusted = dir.join("signs.pem");
    std::fs::write(&trusted, signs.text()).unwrap();
    let trusted = format!("ssl-ca={}", trusted.display());
    let connects = |at: &str, settings: &str| {
        let said = connects(&format!("{}?{settings}", database.url_at(at)));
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
        // The server wants the password itself the first time.
        server.ask_anywhere("flush privileges");
        assert_eq!(connects(&at, &trusted), "42");
        assert_eq!(connects(&at, &trusted), "42");
        // Nobody on this computer knows who has signed it.
        let said = connects(&at, "ssl-mode=REQUIRED");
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
    // Whoever is in between can add something that is not secure. Nobody believes it.
    let said = connects(&in_front(&server.at, Secure::WithMore), &trusted);
    assert!(
        said.starts_with("NotSent ") && !said.contains("read this"),
        "{said}"
    );
    println!("{said}");

    // Stopping a query needs another connection, which is as secure.
    let database = server.database("stopped_securely");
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
    for settings in ["", "?ssl-mode=DISABLED", "?ssl-mode=preferred"] {
        std::thread::scope(|scope| {
            let heard = scope.spawn(|| {
                let (mut stream, _) = listener.accept().unwrap();
                stream.write_all(&hello("8.4.0", ALL)).unwrap();
                let mut heard = Vec::new();
                hear(&mut stream, &mut heard);
                heard
            });
            let url = format!("mysql://me:hunter2@{address}:{port}/shop{settings}");
            let why = format!(
                "NotSent cannot connect to the database at {address}, port {port}: it has no TLS"
            );
            assert_eq!(connects(&url), why);
            assert_eq!(heard.join().unwrap(), []);
        });
    }
}

/// The server itself gets a certificate.
#[test]
fn mysql_can_be_secure_itself() {
    let Some(server) = server() else { return };
    // Nothing is different in native programs, and the server can only have one certificate.
    if env!("CARGO_CRATE_NAME").starts_with("native_") {
        return;
    }
    let certificate = Certificate::new("Server", &GOOD, None);
    // The server only writes files there that are new.
    let id = std::process::id();
    let place = server.ask_anywhere("select @@secure_file_priv");
    let [text, key] = [certificate.text(), certificate.key_text()];
    server.ask_anywhere(&format!(
        "select '{text}' into dumpfile '{place}{id}.pem';
         select '{key}' into dumpfile '{place}{id}.key';
         set global ssl_cert = '{place}{id}.pem';
         set global ssl_key = '{place}{id}.key';
         alter instance reload tls"
    ));
    let dir = folder(
        "secure",
        r#"
struct Status: sql.Row { Variable_name: String, Value: String }
fn main() {
    match sql.connect(url("DATABASE_URL"), []) {
        Ok(db) => {
            let status: Result<Option<Status>, sql.Error> = db.first(sql"show session status like 'Ssl_version'")
            match status { Ok(status) => match status { Some(status) => print(status.Value), None => print("?") }, Err(error) => print(error) }
        }
        Err(error) => print("${kind(error)} ${error}")
    }
}
"#,
    );
    let trusted = dir.join("trusted.pem");
    std::fs::write(&trusted, certificate.text()).unwrap();
    let database = server.database("itself");
    let secure = format!("{}?ssl-ca={}", database.url(), trusted.display());
    assert_eq!(run(&dir, &secure), "TLSv1.3\n");
    // On the same computer, nobody has to ask for it.
    assert_eq!(run(&dir, &database.url()), "\n");
    // Now, somebody has to.
    let user = format!("{}_secure", database.name);
    let name = &database.name;
    server.ask_anywhere(&format!(
        "drop user if exists {user}; create user {user} identified by 'secret' require ssl;
         grant all on {name}.* to {user}"
    ));
    let at = format!("mysql://{user}:secret@{}/{name}", server.at);
    let at = format!("{at}?ssl-ca={}", trusted.display());
    assert_eq!(run(&dir, &at), "TLSv1.3\n");
    // The server wants the password itself, which is safe here.
    server.ask_anywhere(&format!(
        "alter user {user} identified with sha256_password by 'secret'"
    ));
    assert_eq!(run(&dir, &at), "TLSv1.3\n");
    let said = run(&dir, &at.replace("secret", "hunter2"));
    assert!(
        said.starts_with("Failed ") && said.contains("Access denied"),
        "{said}"
    );
    server.ask_anywhere(&format!("drop user {user}"));
}

// What is large.

const LARGE: &str = r#"
fn texts(db: sql.Database, most: Int) -> Result<Int, sql.Error> {
    let all: List<String> = db.all(sql"select repeat('x', 1000) from many limit ${most}")?
    return Ok(all.len())
}

fn main() {
    let steps = [
        sql"create table many (n bigint)",
        sql"insert into many with recursive n as (select 0 as i union all select i + 1 from n where i < 999) select i from n",
        sql"insert into many select a.n from many a, many b where b.n < 60",
    ]
    match sql.connect(url("DATABASE_URL"), steps) {
        Ok(db) => {
            // Nobody waits for the rest of these.
            let one: Result<Option<String>, sql.Error> = db.first(sql"select repeat('x', 1000) from many a, many b")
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

const LONG: &str = r#"
fn long(size: Int) -> String {
    var text = "x"
    while text.len() * 2 <= size { text = text + text }
    return text + text.slice(0, size - text.len())
}

fn send(db: sql.Database, text: String) -> Result<Bool, sql.Error> {
    let size: Option<Int> = db.first(sql"select char_length(${text})")?
    let same: Option<String> = db.first(sql"select ${text}")?
    let is_same = match same { Some(same) => same == text, None => false }
    return Ok(is_same && match size { Some(size) => size == text.len(), None => false })
}

fn main() {
    match sql.connect(url("DATABASE_URL"), []) {
        Ok(db) => {
            // A packet can have 16777215 bytes. After a full one, there is always another, even an empty one.
            for size in 16777190..16777220 {
                match send(db, long(size)) {
                    Ok(is_same) => { if !is_same { print("${size} bytes are different") } }
                    Err(error) => print("${size}: ${error}")
                }
            }
            for size in [250, 251, 252, 65535, 65536, 33554430, 40000000] {
                match send(db, long(size)) { Ok(is_same) => print(is_same), Err(error) => print("${size}: ${error}") }
            }
            match send(db, long(67108864)) { Ok(_) => print("it takes everything"), Err(error) => print("${kind(error)}: ${error}") }
            print(count(db, sql"select 6 * 7"))
        }
        Err(error) => print(error)
    }
}
"#;

#[test]
fn long_values_need_several_packets() {
    let Some(server) = server() else { return };
    let database = server.database("long");
    let dir = folder("long", LONG);
    let mut command = start::cns(&dir, &["run", "--memory", "300", "main.cns"]);
    let output = command
        .env("DATABASE_URL", database.url())
        .output()
        .unwrap();
    assert_eq!(as_text(&output.stderr), "");
    let too_long = "Failed: this query is longer than the 67108860 bytes that the server takes; \
                    its `max_allowed_packet` says so";
    let expected = format!("{}{too_long}\n42\n", "true\n".repeat(7));
    assert_eq!(as_text(&output.stdout), expected);
}
