//! Programs that use a database although some calls to it go wrong. Each has a mistake that people make, or
//! does it the right way.

use std::path::Path;

use super::programs::For;

/// Pays once, and checks that what it believes is true. `PAY` says how.
const PAYMENT: &str = r#"import std/sql

enum Outcome { Paid, NotPaid, Unknown }

fn open() -> Result<sql.Database, sql.Error> { return OPEN }

fn count(db: sql.Database) -> Result<Int, sql.Error> {
    let found: Option<Int> = db.first(sql"select count(*) from payments")?
    return Ok(match found { Some(count) => count, None => 0 })
}

fn insert(db: sql.Database, id: Option<String>) -> Result<Int, sql.Error> {
    return db.run(sql"insert into payments values (${id}, 5)")
}

// The same in a transaction, which first looks whether it is there already.
fn insert_new(db: sql.Database, id: String) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let known: Option<Int> = change.first(sql"select amount from payments where id = ${id}")?
    match known { Some(_) => {}, None => { change.run(sql"insert into payments values (${id}, 5)")? } }
    return change.commit()
}

PAY

fn main() {
    let db = match open() {
        Ok(db) => db
        Err(error) => {
            print(error)
            assert(false)
            return
        }
    }
    let outcome = pay(db)
    // Something can still be on its way.
    sleep(Duration.minutes(1))
    while true {
        match count(db) {
            Ok(count) => {
                match outcome {
                    Paid => { print("paid, ${count}"); assert(count == 1) }
                    NotPaid => { print("not paid, ${count}"); assert(count == 0) }
                    Unknown => { print("unknown, ${count}"); assert(count <= 1) }
                }
                return
            }
            Err(_) => {}
        }
    }
}
"#;

pub struct Way {
    pub name: &'static str,
    /// What it prints with the first seed that finds a mistake. Without one, this is the right way.
    pub wrong: &'static [&'static str],
    pay: &'static str,
}

pub const WAYS: &[Way] = &[
    Way {
        name: "after any error, nothing has happened",
        wrong: &["not paid, 1"],
        pay: r#"fn pay(db: sql.Database) -> Outcome {
    return match insert(db, None) { Ok(_) => Outcome.Paid, Err(_) => Outcome.NotPaid }
}"#,
    },
    Way {
        name: "again after each error",
        wrong: &["paid, 2", "paid, 3"],
        pay: r#"fn pay(db: sql.Database) -> Outcome {
    for _ in 0..10 { match insert(db, None) { Ok(_) => return Outcome.Paid, Err(_) => {} } }
    return Outcome.NotPaid
}"#,
    },
    Way {
        name: "without an answer, it will have worked",
        wrong: &["paid, 0"],
        pay: r#"fn pay(db: sql.Database) -> Outcome {
    for _ in 0..10 {
        match insert_new(db, "a") {
            Ok(_) => return Outcome.Paid
            Err(error) => match error { NoAnswer(_) => return Outcome.Paid, _ => {} }
        }
    }
    return Outcome.NotPaid
}"#,
    },
    // The first one can still be on its way then.
    Way {
        name: "looks whether it has worked, and pays again if not",
        wrong: &["paid, 2"],
        pay: r#"fn pay(db: sql.Database) -> Outcome {
    for _ in 0..10 {
        match insert(db, None) {
            Ok(_) => return Outcome.Paid
            Err(error) => match error { NoAnswer(_) => {}, _ => continue }
        }
        for _ in 0..10 {
            match count(db) {
                Ok(count) => { if count == 1 { return Outcome.Paid } else { break } }
                Err(_) => {}
            }
        }
    }
    return Outcome.NotPaid
}"#,
    },
    // It can have happened, and only the answer was still missing.
    Way {
        name: "if the time is up, nothing has happened",
        wrong: &["not paid, 1"],
        pay: r#"fn try_to_pay(db: sql.Database) -> Outcome {
    return match insert_new(db, "a") {
        Ok(_) => Outcome.Paid
        Err(error) => match error { NoAnswer(_) => Outcome.Unknown, _ => Outcome.NotPaid }
    }
}

fn pay(db: sql.Database) -> Outcome {
    scope {
        let task = spawn try_to_pay(db)
        return match task.wait_at_most(Duration.milliseconds(100)) { Some(outcome) => outcome, None => Outcome.NotPaid }
    }
}"#,
    },
    Way {
        name: "again only if nothing has happened",
        wrong: &[],
        pay: r#"fn pay(db: sql.Database) -> Outcome {
    for _ in 0..10 {
        match insert(db, None) {
            Ok(_) => return Outcome.Paid
            Err(error) => match error { Again(_) => {}, NotSent(_) => {}, _ => return Outcome.Unknown }
        }
    }
    return Outcome.NotPaid
}"#,
    },
    Way {
        name: "with an id that can only be there once",
        wrong: &[],
        pay: r#"fn pay(db: sql.Database) -> Outcome {
    var may_be_there = false
    for _ in 0..10 {
        match insert(db, Some("a")) {
            Ok(_) => return Outcome.Paid
            Err(error) => match error { Exists(_) => return Outcome.Paid, NoAnswer(_) => may_be_there = true, _ => {} }
        }
    }
    if may_be_there { return Outcome.Unknown }
    return Outcome.NotPaid
}"#,
    },
    Way {
        name: "looks in the same transaction",
        wrong: &[],
        pay: r#"fn pay(db: sql.Database) -> Outcome {
    var may_be_there = false
    for _ in 0..10 {
        match insert_new(db, "a") {
            Ok(_) => return Outcome.Paid
            Err(error) => match error { NoAnswer(_) => may_be_there = true, _ => {} }
        }
    }
    if may_be_there { return Outcome.Unknown }
    return Outcome.NotPaid
}"#,
    },
];

/// Two tasks carry out some orders, and each of them has to be there in the end. `PLACE` says how.
const ORDERS: &str = r#"import std/sql

fn open() -> Result<sql.Database, sql.Error> { return OPEN }

fn sell(db: sql.Database, id: String) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let known: Option<Int> = change.first(sql"select amount from payments where id = ${id}")?
    match known { Some(_) => {}, None => {
        change.run(sql"update stock set count = count - 1")?
        change.run(sql"insert into payments values (${id}, 5)")?
    } }
    return change.commit()
}

PLACE

fn worker(db: sql.Database, orders: Channel<String>) { for id in orders { place(db, id) } }

fn look(db: sql.Database, query: Sql) -> Int {
    while true {
        let found: Result<Option<Int>, sql.Error> = db.first(query)
        match found { Ok(count) => match count { Some(count) => return count, None => return -1 }, Err(_) => {} }
    }
    return -1
}

fn main() {
    let db = match open() {
        Ok(db) => db
        Err(error) => {
            print(error)
            assert(false)
            return
        }
    }
    let orders: Channel<String> = Channel.new(10)
    for i in 0..6 { orders.send("order ${i}") }
    orders.close()
    scope {
        spawn worker(db, orders)
        spawn worker(db, orders)
    }
    sleep(Duration.minutes(1))
    let sold = look(db, sql"select count(*) from payments")
    let left = look(db, sql"select count from stock")
    print("${sold} sold, ${left} left")
    assert(sold + left == 10)
    assert(sold == 6)
}
"#;

pub const ORDER_WAYS: &[Way] = &[
    Way {
        name: "gives up after the first error",
        wrong: &["5 sold, 5 left", "4 sold, 6 left", "3 sold, 7 left"],
        pay: r#"fn place(db: sql.Database, id: String) {
    match sell(db, id) { Ok(_) => {}, Err(error) => print("${id}: ${error}") }
}"#,
    },
    Way {
        name: "again until it has worked",
        wrong: &[],
        pay: r#"fn place(db: sql.Database, id: String) {
    while true {
        match sell(db, id) { Ok(_) => return, Err(_) => sleep(Duration.milliseconds(10)) }
    }
}"#,
    },
];

/// Whether there are several tasks that use the database at the same time.
pub fn has_tasks(way: &Way) -> bool {
    ORDER_WAYS.iter().any(|other| other.name == way.name)
}

fn open(is_for: For) -> String {
    let (call, id, strict) = match is_for {
        For::Sqlite => ("memory(", "text", " strict"),
        For::Postgres => ("connect(\"postgres://me@db/shop\", ", "text", ""),
        For::Mysql => ("connect(\"mysql://me@db/shop\", ", "varchar(20)", ""),
    };
    format!(
        "sql.{call}[
        sql\"create table payments (id {id} unique, amount int not null){strict}\",
        sql\"create table stock (count int not null){strict}\",
        sql\"insert into stock values (10)\",
    ])"
    )
}

/// All programs, each with the way that it does it.
pub fn all(is_for: For) -> impl Iterator<Item = (&'static Way, String)> {
    let payments = WAYS
        .iter()
        .map(|way| (way, PAYMENT.replace("PAY\n", way.pay)));
    let orders = ORDER_WAYS
        .iter()
        .map(|way| (way, ORDERS.replace("PLACE\n", way.pay)));
    let open = open(is_for);
    payments
        .chain(orders)
        .map(move |(way, source)| (way, source.replace("OPEN", &open)))
}

/// Runs a program with these arguments, and gives the exit code and what was printed.
type Cns<'a> = &'a dyn Fn(&[&str]) -> (i32, String, String);

/// Runs a program with many seeds, and checks that a mistake in it is found, or that there is none.
pub fn check(way: &Way, seeds: usize, cns: Cns) {
    let name = way.name;
    let all_good = (
        0,
        format!("no seed from 1 to {seeds} stops the program\n"),
        String::new(),
    );
    let seeds = seeds.to_string();
    // Nobody would notice without faults.
    assert_eq!(cns(&["--seeds", "20"]).0, 0, "{name}");
    let found = cns(&["--seeds", &seeds, "--faults"]);
    if way.wrong.is_empty() {
        assert_eq!(found, all_good, "{name}");
        return;
    }
    let (code, out, err) = found;
    assert_eq!(code, 3, "{name}: {out}{err}");
    let last = out.lines().last().unwrap();
    assert!(way.wrong.contains(&last), "{name}: {out}{err}");
    let (_, faults) = err
        .split_once("This went wrong because of --faults:\n")
        .unwrap();
    assert!(faults.contains(", sent after "), "{name}: {err}");
    // It can be repeated, and the faults were the reason.
    let (_, seed) = err.rsplit_once("use --seed ").unwrap();
    let (seed, _) = seed.split_once(' ').unwrap();
    let again = cns(&["--faults", "--seed", seed]);
    assert_eq!((again.0, &again.1), (3, &out), "{name}");
    assert!(err.starts_with(&again.2), "{name}: {}", again.2);
    assert_eq!(cns(&["--seed", seed]).0, 0, "{name}");
    println!("{name}: seed {seed}, {last}");
}

/// Writes the program for this number, and gives its name.
pub fn write(dir: &Path, number: usize, source: &str) -> String {
    let name = format!("way{number}.cns");
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(&name), source).unwrap();
    name
}
