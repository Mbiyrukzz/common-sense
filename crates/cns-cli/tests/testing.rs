//! `cns test`, and `test "..." { ... }` in the language.

#[cfg(unix)]
use std::process::Command;

#[allow(dead_code)]
mod common;

use common::{cns, folder};

/// Runs the tests in a single file, and gives the exit code and the output.
#[track_caller]
fn tests_in(name: &str, source: &str) -> (i32, String) {
    let dir = folder(name, &[("t.cns", source)]);
    let (code, out, err) = cns(&dir, &["test", "t.cns"]);
    assert_eq!(err, "", "{out}");
    (code, out)
}

/// The same for code with mistakes: what is said about them.
#[track_caller]
fn mistakes_in(name: &str, source: &str) -> String {
    let dir = folder(name, &[("t.cns", source)]);
    let (code, out, err) = cns(&dir, &["test", "t.cns"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    let (code, _, checked) = cns(&dir, &["check", "t.cns"]);
    assert!(code == 1, "{checked}");
    err
}

const MANIFEST: (&str, &str) = ("common.toml", "[package]\nname = \"shop\"\n");

const COUNTER: &str = r#"
fn add(counts: Channel<Int>) {
    match counts.receive() {
        Some(count) => { counts.send(count + 1) }
        None => {}
    }
}

fn count(tasks: Int) -> Int {
    let counts: Channel<Int> = Channel.new(tasks + 1)
    counts.send(0)
    scope { for i in 0..tasks { spawn add(counts) } }
    return match counts.receive() { Some(count) => count, None => 0 }
}

test "each task counts" {
    assert(count(5) == 5)
}
"#;

#[test]
fn a_project_shows_what_its_tests_say() {
    let main = r#"import counter
import orders

fn main() { print(orders.sum([1, 2])) }

test "a sum" { assert(orders.sum([1, 2, 3]) == 6) }
"#;
    // Mistakes in private functions, one of which needs a certain order of the tasks.
    let orders = r#"pub fn sum(numbers: List<Int>) -> Int {
    var sum = 0
    for n in numbers { sum = sum + n }
    return sum
}

struct Box { last: Channel<Int> }

fn put(box: Box, n: Int) { box.last.send(n) }

fn first(numbers: List<Int>) -> Result<Int, String> {
    if numbers.len() == 0 { return Err("there are none") }
    return Ok(numbers[0])
}

test "the first one is there" {
    print("looking")
    assert(first([7])? == 7)
    print(first([])?)
    print("never")
}

test "the order's the same" {
    let box = Box { last: Channel.new(2) }
    scope {
        spawn put(box, 1)
        spawn put(box, 2)
    }
    assert(box.last.receive()? == 1)
}
"#;
    let unused = "test \"nothing imports this\" { assert(1 + 1 == 2) }\n";
    let dir = folder(
        "project",
        &[
            MANIFEST,
            ("src/main.cns", main),
            ("src/counter.cns", COUNTER),
            ("src/orders.cns", orders),
            ("src/deep/unused.cns", unused),
        ],
    );
    let (code, all, err) = cns(&dir, &["test"]);
    let at = all
        .find("with seed ")
        .unwrap_or_else(|| panic!("{all}{err}"))
        + "with seed ".len();
    let seed: u64 = all[at..].lines().next().unwrap().parse().unwrap();
    let ordered = format!(
        "orders: the order's the same ... stopped with seed {seed}
[R0021] Stopped: `box.last.receive()? == 1` is false
  in test \"the order's the same\" (src/orders.cns:29:5)
To repeat it, use: cns test --seed {seed} \"the order's the same\"
"
    );
    let first = "orders: the first one is there ... stopped
looking
[R0024] Stopped: `first([])` gives an error: there are none
  in test \"the first one is there\" (src/orders.cns:19:11)
To repeat it, use: cns test \"the first one is there\"
";
    let expected = format!(
        "counter: each task counts ... ok\ndeep/unused: nothing imports this ... ok\n\
         main: a sum ... ok\n{first}\n{ordered}\n2 of 5 tests were stopped\n"
    );
    assert_eq!((code, all.as_str(), err.as_str()), (3, &expected[..], ""));

    // Some of them.
    let (code, out, _) = cns(&dir, &["test", "sum"]);
    assert_eq!(
        (code, out.as_str()),
        (0, "main: a sum ... ok\n1 test passed\n")
    );
    let (code, out, _) = cns(&dir, &["test", "src/counter.cns"]);
    assert_eq!(
        (code, out.as_str()),
        (0, "counter: each task counts ... ok\n1 test passed\n")
    );
    let (code, out, _) = cns(&dir, &["test", "a"]);
    assert!(
        code == 3 && out.ends_with("1 of 3 tests was stopped\n"),
        "{out}"
    );
    // A name can look like a file.
    let named = folder(
        "named",
        &[("a.cns", "test \"it reads b.cns\" { }\ntest \"no\" { }")],
    );
    let (code, out, _) = cns(&named, &["test", "a.cns", "it reads b.cns"]);
    assert_eq!(
        (code, out.as_str()),
        (0, "a: it reads b.cns ... ok\n1 test passed\n")
    );
    // The command that it shows, as a shell would take it.
    let seed = seed.to_string();
    let (code, out, _) = cns(&dir, &["test", "--seed", &seed, "the order's the same"]);
    assert_eq!(
        (code, out),
        (3, format!("{ordered}\n1 of 1 test was stopped\n"))
    );
    let (code, out, _) = cns(&dir, &["test", "src/orders.cns", "is there"]);
    let with_file = first.replace("cns test", "cns test src/orders.cns");
    assert_eq!(
        (code, out),
        (3, format!("{with_file}\n1 of 1 test was stopped\n"))
    );
    // In a folder of the project, the files are elsewhere.
    let (code, out, _) = cns(&dir.join("src/deep"), &["test", "is there"]);
    assert!(
        code == 3 && out.contains("(../../src/orders.cns:19:11)"),
        "{out}"
    );

    // One seed shows everything, also if all is well.
    let (code, out, _) = cns(&dir, &["test", "--seed", "7", "each task"]);
    let quiet = "counter: each task counts ... ok\n1 test passed\n";
    assert_eq!((code, out.as_str()), (0, quiet));
    let loud = folder("loud", &[("t.cns", "test \"loud\" { print(\"hello\") }")]);
    let (_, out, _) = cns(&loud, &["test", "t.cns"]);
    assert_eq!(out, "t: loud ... ok\n1 test passed\n");
    let (_, out, _) = cns(&loud, &["test", "t.cns", "--seed", "1"]);
    assert_eq!(out, "t: loud ... ok\nhello\n1 test passed\n");

    // The program itself knows nothing about them.
    assert_eq!(cns(&dir, &["run"]), (0, "3\n".into(), String::new()));
    assert_eq!(
        cns(&dir, &["check"]),
        (0, "no errors\n".into(), String::new())
    );
}

#[test]
fn it_says_what_is_missing() {
    let dir = folder(
        "missing",
        &[
            MANIFEST,
            ("src/main.cns", "fn main() { print(1) }"),
            ("alone.cns", "fn main() { }"),
            ("one.cns", "test \"one\" { }"),
        ],
    );
    for (args, code, why) in [
        (&["test"][..], 2, "there are no tests in the project shop;"),
        (
            &["test", "alone.cns"],
            2,
            "there are no tests in alone.cns;",
        ),
        (
            &["test", "one.cns", "two"],
            2,
            "no test in one.cns has `two` in its name",
        ),
        (&["test", "nobody", "pays"], 2, "put it in quotes"),
        (&["test", "a.cns", "b.cns"], 2, "only one file and one name"),
        (&["test", "no.cns"], 2, "cannot read no.cns"),
        (&["test", "--seeds", "0"], 2, "invalid number of seeds `0`"),
        (&["test", "--now", "x"], 2, "unknown option `--now`"),
        (
            &["test", "--seed", "1", "--seeds", "2"],
            2,
            "use one of them",
        ),
        (&["build", "alone.cns"], 0, ""),
        (&["test", "alone.csbc"], 2, "no test"),
    ] {
        let (found, _, err) = cns(&dir, args);
        assert!(found == code && err.contains(why), "{args:?}: {err}");
    }
    std::fs::rename(dir.join("alone.csbc"), dir.join("built.cns")).unwrap();
    let (code, _, err) = cns(&dir, &["test", "built.cns"]);
    assert!(
        code == 2 && err.contains("bytecode, which has no tests"),
        "{err}"
    );
    // Without a program, there can still be tests.
    let dir = folder(
        "library",
        &[
            MANIFEST,
            ("src/adding.cns", "test \"it adds\" { assert(1 + 1 == 2) }"),
        ],
    );
    let (code, out, err) = cns(&dir, &["test"]);
    let expected = "adding: it adds ... ok\n1 test passed\n";
    assert_eq!((code, out.as_str()), (0, expected), "{err}");
}

/// Mistakes that `cns run --seeds` finds are found in a test with the same seed.
#[test]
fn a_test_finds_the_same_as_a_program() {
    const DECLARED: &str = r#"import std/http
import std/sql

struct Box { counts: Channel<Int> }

fn change(box: Box) {
    match box.counts.receive() {
        Some(count) => { box.counts.send(count + 1) }
        None => {}
    }
}

fn send(numbers: Channel<Int>, n: Int) { numbers.send(n) }

fn first(numbers: Channel<Int>) -> Int { return or_zero(numbers.receive()) }

fn or_zero(n: Option<Int>) -> Int { return match n { Some(n) => n, None => 0 } }

fn close(numbers: Channel<Int>) { numbers.close() }

fn move_on(from: Channel<Int>, to: Channel<Int>) {
    match from.receive() {
        Some(n) => {
            to.receive()
            print(n)
        }
        None => {}
    }
}

fn buy(db: sql.Database) -> Result<Int, sql.Error> {
    let left: Option<Int> = db.first(sql"select count from items")?
    if or_zero(left) == 1 { db.run(sql"update items set count = count - 1")? }
    return Ok(0)
}

fn buys(db: sql.Database) { match buy(db) { Ok(_) => {}, Err(error) => print(error) } }

fn bought(db: sql.Database) -> Result<Option<Int>, sql.Error> {
    db.run(sql"insert into items values (1)")?
    scope {
        spawn buys(db)
        spawn buys(db)
    }
    return db.first(sql"select count from items")
}

fn dice(db: sql.Database) -> Result<Int, sql.Error> {
    let n: Option<Int> = db.first(sql"select abs(random()) % 20")?
    return Ok(or_zero(n))
}
"#;
    let same = |body: &str| {
        let program = format!("{DECLARED}\nfn main() {{{body}}}\n");
        let test = format!("{DECLARED}\ntest \"t\" {{{body}}}\n");
        let dir = folder("same", &[("p.cns", &program), ("t.cns", &test)]);
        let (code, _, err) = cns(&dir, &["run", "--seeds", "100", "p.cns"]);
        assert_eq!(code, 3, "{body}: {err}");
        let (code, out, _) = cns(&dir, &["test", "t.cns"]);
        assert_eq!(code, 3, "{body}: {out}");
        let seed = |text: &str, before: &str| {
            let at = text.find(before).unwrap_or_else(|| panic!("{text}")) + before.len();
            let digits = text[at..].chars().take_while(char::is_ascii_digit);
            digits.collect::<String>()
        };
        let found = seed(&err, "This was seed ");
        assert_eq!(seed(&out, "stopped with seed "), found, "{body}");
        // The reason is the same, too.
        let why = err.lines().find(|line| line.starts_with("[R0")).unwrap();
        assert!(out.contains(why), "{out}");
        (found.parse::<u64>().unwrap(), why.to_string())
    };
    let found = [
        // Who is first.
        same(
            "let box = Box { counts: Channel.new(2) }
             scope { spawn send(box.counts, 1); spawn send(box.counts, 2) }
             assert(first(box.counts) == 1)",
        ),
        // Two that wait for each other, if both have one of the two.
        same(
            "let a: Channel<Int> = Channel.new(1)
             let b: Channel<Int> = Channel.new(1)
             a.send(1)
             b.send(2)
             scope { spawn move_on(a, b); spawn move_on(b, a) }",
        ),
        // Sending what nobody can take any more.
        same(
            "let a: Channel<Int> = Channel.new(1)
             scope { spawn send(a, 1); spawn close(a) }",
        ),
        // Both see that there is one left.
        same(
            r#"match sql.memory([sql"create table items (count int not null) strict"]) {
                 Ok(db) => match bought(db) {
                     Ok(left) => { assert(or_zero(left) == 0) }
                     Err(error) => print(error)
                 }
                 Err(error) => print(error)
             }"#,
        ),
        // No tasks, but the numbers of the database.
        same(
            r#"match sql.memory([sql"create table items (count int not null) strict"]) {
                 Ok(db) => match dice(db) {
                     Ok(n) => { assert(n != 6) }
                     Err(error) => print(error)
                 }
                 Err(error) => print(error)
             }"#,
        ),
    ];
    // They are all about the order: otherwise, seed 1 would always be enough.
    assert!(found.iter().any(|(seed, _)| *seed > 1), "{found:?}");
    let codes: Vec<&str> = found.iter().map(|(_, why)| &why[..7]).collect();
    assert_eq!(
        codes,
        ["[R0021]", "[R0017]", "[R0018]", "[R0021]", "[R0021]"]
    );
}

/// Without tasks and random numbers, a second seed could only do the same again.
#[test]
fn it_only_tries_seeds_that_matter() {
    const ENDLESS: &str = "1000000000000";
    let plain = r#"import std/sql

test "plain" { assert([1, 2].len() == 2) }

test "a file" {
    File.write("a.txt", "a")?
    assert(File.read("a.txt")? == "a")
}

test "a database" {
    let db = sql.memory([sql"create table t (n int not null) strict"])?
    db.run(sql"insert into t values (1)")?
    let n: Option<Int> = db.first(sql"select n from t")?
    assert(n? == 1)
}

test "a clock" {
    let start = Time.now()
    sleep(Duration.hours(1))
    assert(Time.now() - start == Duration.hours(1))
}

test "an empty scope" { scope { assert(true) } }
"#;
    let dir = folder("matter", &[("t.cns", plain)]);
    let (code, out, err) = cns(&dir, &["test", "--seeds", ENDLESS, "t.cns"]);
    assert!(
        code == 0 && out.ends_with("all 5 tests passed\n"),
        "{out}{err}"
    );
    assert!(!dir.join("a.txt").exists());

    // These need another seed than the first. The reasons are well hidden.
    let hidden = r#"import std/sql

fn put(numbers: Channel<Int>, n: Int) { numbers.send(n) }

fn last() -> Int {
    let numbers: Channel<Int> = Channel.new(3)
    scope { for n in 0..3 { spawn put(numbers, n) } }
    numbers.receive()
    numbers.receive()
    return match numbers.receive() { Some(n) => n, None => 0 }
}

test "tasks in a function" { assert(last() != 0 || last() != 1) }

test "a default of a column" {
    let db = sql.memory([sql"create table t (n int not null, dice int not null default (random())) strict"])?
    db.run(sql"insert into t (n) values (1)")?
    let dice: Option<Int> = db.first(sql"select abs(dice) % 30 from t")?
    assert(dice? != 0)
}

test "a random order" {
    let db = sql.memory([sql"create table t (n int not null) strict"])?
    for n in 0..30 { db.run(sql"insert into t values (${n})")? }
    let first: Option<Int> = db.first(sql"select n from t order by random() limit 1")?
    assert(first? != 3)
}

test "bytes" {
    let db = sql.memory([])?
    let text: Option<String> = db.first(sql"select hex(randomblob(1))")?
    assert(text?.slice(0, 1) != "7")
}
"#;
    let (code, out) = tests_in("hidden", hidden);
    assert!(
        code == 3 && out.ends_with("4 of 4 tests were stopped\n"),
        "{out}"
    );
    for test in out.lines().filter(|line| line.contains(" ... ")) {
        assert!(
            test.contains("stopped with seed ") && !test.ends_with("seed 1"),
            "{test}"
        );
    }
}

/// It makes no difference how many tests run at once.
#[cfg(target_os = "linux")]
#[test]
fn one_core_shows_the_same() {
    let mut source = COUNTER.to_string();
    source += "fn put(numbers: Channel<Int>, n: Int) { numbers.send(n) }\n";
    for i in 0..40 {
        source += &format!(
            "test \"number {i}\" {{
                 let numbers: Channel<Int> = Channel.new(9)
                 scope {{ for n in 0..{} {{ spawn put(numbers, n) }} }}
                 assert(numbers.receive()? != {})
             }}\n",
            i % 7 + 1,
            i % 10,
        );
    }
    let dir = folder("cores", &[("t.cns", &source)]);
    let many = cns(&dir, &["test", "t.cns"]);
    let mut one = Command::new("taskset");
    let one = one.args(["-c", "0", env!("CARGO_BIN_EXE_cns"), "test", "t.cns"]);
    let one = one.current_dir(&dir).output().unwrap();
    let one = String::from_utf8(one.stdout).unwrap();
    assert_eq!(many.1, one);
    assert!(many.0 == 3 && one.contains("number 39 ... "), "{one}");
}

#[test]
fn a_question_mark_stops_a_test() {
    let source = r#"import std/sql

enum Why { NoMoney(Int), Closed }

struct Broken {
    part: String
    why: Why

    fn to_string(self) -> String { return "the ${self.part} is broken" }
}

fn number(n: Int) -> Result<Int, String> { return if_odd(n) }
fn if_odd(n: Int) -> Result<Int, String> {
    if n % 2 == 1 { return Ok(n) }
    return Err("${n} is even")
}
fn pay(n: Int) -> Result<String, Why> {
    if n == 0 { return Err(Why.Closed) }
    if n > 10 { return Err(Why.NoMoney(n - 10)) }
    return Ok("paid")
}
fn repair() -> Result<Int, Broken> { return Err(Broken { part: "door", why: Why.Closed }) }
fn nobody() -> Result<Int, List<String>> { return Err([]) }
fn wait() -> Result<Int, Decimal> { return Err(1.50d) }
fn ask() -> Result<Int, Sql> { return Err(sql"select 1") }
// The compiler would find it if this were wrong, but it does not know what somebody gives it.
fn open(steps: List<Sql>) -> Result<sql.Database, sql.Error> { return sql.memory(steps) }
fn later(n: Int) -> Result<Int, String> { return number(n) }

test "values come out" {
    let names = ["a", "b"]
    let results: List<Result<String, String>> = [Ok("x"), Err("y")]
    var sum = number(1)? + number(3)?
    sum = sum + number(5)?
    assert(sum == 9 && pay(3)? == "paid")
    // Looking at an element takes nothing away.
    assert(results[0]? == "x" && results[0]?.len() == 1)
    let found = names.get(0)?
    assert(found == "a")
    scope {
        let both = [spawn later(1), spawn later(3)].wait_all()
        assert(both[0]? + both[1]? == 4)
    }
    match pay(1)? { "paid" => {}, _ => { assert(false) } }
}
"#
    .replace(
        "    match pay(1)? { \"paid\" => {}, _ => { assert(false) } }\n",
        "",
    );
    let (code, out) = tests_in("values", &source);
    assert_eq!(code, 0, "{out}");

    for (body, says) in [
        ("print(number(2)?)", "`number(2)` gives an error: 2 is even"),
        ("pay(0)?", "`pay(0)` gives an error: Closed"),
        ("let paid = pay(15)?", "`pay(15)` gives an error: NoMoney"),
        ("repair()?", "`repair()` gives an error: the door is broken"),
        ("wait()?", "`wait()` gives an error: 1.50"),
        ("nobody()?", "`nobody()` gives an error: List<String>"),
        ("ask()?", "`ask()` gives an error: Sql"),
        (
            "File.read(\"no.txt\")?",
            "`File.read(\"no.txt\")` gives an error: ",
        ),
        (
            "\"[\".parse_json()?",
            "`\"[\".parse_json()` gives an error: ",
        ),
        ("open([sql\"nonsense\"])?", " gives an error: "),
        ("[1, 2].get(5)?", "`[1, 2].get(5)` gives None"),
        ("let n: Option<Int> = None\n    print(n?)", "`n` gives None"),
        (
            "let all = [number(1), number(2)]\n    for one in all { assert(one? == 1) }",
            "`one` gives an error: 2 is even",
        ),
        (
            "var n = 1\n    while true { n = number(n)? + 1 }",
            "`number(n)` gives an error: 2 is even",
        ),
    ] {
        let source = format!("{source}\ntest \"last\" {{\n    {body}\n}}\n");
        let (code, out) = tests_in("stops", &source);
        let line = out.lines().find(|line| line.starts_with("[R"));
        let line = line.unwrap_or_else(|| panic!("{body}: {out}"));
        assert!(code == 3 && line.starts_with("[R0024] Stopped: "), "{out}");
        assert!(line.contains(says), "{body}: {line}");
    }

    // Everywhere else, it is as before.
    let err = mistakes_in(
        "elsewhere",
        "fn f() -> Option<Int> { return None }\nfn g() { print(f()?) }\ntest \"t\" { g() }",
    );
    assert!(err.contains("`?` cannot pass None on from here"), "{err}");
    let err = mistakes_in("no-text", "test \"t\" { print(1?) }");
    assert!(err.contains("`?` only works on Option and Result"), "{err}");
}

#[test]
fn test_is_only_special_before_a_name() {
    let (code, out) = tests_in(
        "word",
        r#"struct Exam { test: String, with: Int, faults: Int }

fn test(name: String) -> String { return "${name}!" }

test "test" {
    let test = test("test")
    let with = Exam { test: test, with: 1, faults: 2 }
    assert(with.test == "test!" && with.faults == 2)
}
test "a \"name\" with {}" with faults { }
"#,
    );
    let expected = "t: test ... ok\nt: a \"name\" with {} ... ok\nall 2 tests passed\n";
    assert_eq!((code, out.as_str()), (0, expected));

    for (source, says) in [
        ("test { }", "found `test`"),
        ("test \"\" { }", "a test needs a name"),
        ("test \"  \" { }", "a test needs a name"),
        ("test \"${1}\" { }", "the name of a test is always the same"),
        ("test \"a\\nb\" { }", "the name of a test is a single line"),
        ("test \"a\" with fault { }", "`faults`"),
        ("test \"a\" faults { }", "expected `{`"),
        ("test \"a\"", "expected `{`"),
        ("pub test \"a\" { }", "found `test`"),
        ("fn f() { test \"a\" { } }", "expected a new line"),
        (
            "test \"a\" { }\ntest \"a\" { }",
            "two tests in this file have the same name",
        ),
        ("test \"a\" { return 1 }", "error"),
        ("test \"a\" { print(b) }", "`b`"),
    ] {
        let err = mistakes_in("mistakes", source);
        assert!(err.contains(says), "{source}: {err}");
    }
}

/// What runs is exactly the same, whatever tests there are.
#[test]
fn programs_leave_tests_out() {
    let program = "import std/sql\n\nfn main() { print(double(2)) }\nfn double(n: Int) -> Int { return n * 2 }\n";
    let tests = r#"
test "it doubles" { assert(double(4) == 8) }
test "a file, and types that nothing else has" with faults {
    File.write("a.txt", "a")?
    let deep = [[["a": 1.5]]]
    print("${deep} ${"{}".parse_json()?}")
}
"#;
    // Between the functions, they would only move the lines.
    let with = format!("{program}{tests}");
    let dir = folder("left-out", &[("a/p.cns", program), ("b/p.cns", &with)]);
    for (args, made) in [
        (&["build", "p.cns"][..], "p.csbc"),
        (&["build", "--c", "c", "p.cns"], "c/p.c"),
    ] {
        let [a, b] = ["a", "b"].map(|side| {
            let (code, _, err) = cns(&dir.join(side), args);
            assert_eq!(code, 0, "{err}");
            std::fs::read(dir.join(side).join(made)).unwrap_or_else(|e| panic!("{made}: {e}"))
        });
        assert!(a == b, "{args:?}");
    }
    let effects = |side: &str| cns(&dir.join(side), &["effects", "p.cns"]);
    assert_eq!(effects("a"), effects("b"));

    // Those with mistakes too. Only the grammar has to be right.
    let wrong = format!("{program}test \"wrong\" {{ print(nothing) }}\n");
    let broken = format!("{program}test \"broken\" {{ print( }}\n");
    let dir = folder("wrong", &[("wrong.cns", &wrong), ("broken.cns", &broken)]);
    assert_eq!(cns(&dir, &["run", "wrong.cns"]).1, "4\n");
    assert_eq!(cns(&dir, &["check", "wrong.cns"]).0, 1);
    assert_eq!(cns(&dir, &["run", "broken.cns"]).0, 1);
}

/// The tests of another package are its own business.
#[test]
fn packages_keep_their_tests() {
    let greet = "pub fn greet() -> String { return \"hi\" }\ntest \"not mine\" { assert(false) }\n\
                 test \"not even right\" { print(nothing) }\n";
    let app = "import greet\nfn main() { print(greet.greet()) }\n\
               test \"mine\" { assert(greet.greet() == \"hi\") }\n";
    let manifest = "[package]\nname = \"app\"\n[dependencies]\ngreet = { path = \"../greet\" }\n";
    let dir = folder(
        "packages",
        &[
            ("greet/common.toml", "[package]\nname = \"greet\"\n"),
            ("greet/src/lib.cns", greet),
            ("app/common.toml", manifest),
            ("app/src/main.cns", app),
        ],
    );
    let (code, out, err) = cns(&dir.join("app"), &["test"]);
    let expected = "main: mine ... ok\n1 test passed\n";
    assert_eq!((code, out.as_str()), (0, expected), "{err}");
    assert_eq!(cns(&dir.join("app"), &["check"]).0, 0);
}

#[test]
fn a_test_can_ask_for_faults() {
    let service = r#"import std/http

struct Service: http.Service {
    text: String

    fn answer(self, request: http.Request) -> http.Response { return http.text(200, self.text) }
}

test "it answers" {
    scope {
        let server = spawn http.serve(8080, Service { text: "hi" })
        assert(http.get("http://localhost:8080/")?.body == "hi")
        server.cancel()
    }
}
"#;
    let faulty = service.replace("answers\"", "answers\" with faults");
    let (code, out) = tests_in("no-faults", service);
    assert_eq!(
        (code, out.as_str()),
        (0, "t: it answers ... ok\n1 test passed\n")
    );
    let (code, out) = tests_in("faults", &faulty);
    assert!(
        code == 3
            && out.contains("it answers ... stopped with seed ")
            && out.contains(
                "[R0024] Stopped: `http.get(\"http://localhost:8080/\")` gives an error: "
            )
            && out.contains("This went wrong because of `with faults`:\n  "),
        "{out}"
    );
    // The same seeds as with the option.
    let program = service.replace("test \"it answers\" {", "fn main() {");
    let program = program.replace(
        "get(\"http://localhost:8080/\")?.body == \"hi\"",
        "get(\"http://localhost:8080/\").is_ok()",
    );
    let program = match program.contains("is_ok") {
        true => program.replace(
            "assert(http.get(\"http://localhost:8080/\").is_ok())",
            "match http.get(\"http://localhost:8080/\") { Ok(_) => {}, Err(_) => { assert(false) } }",
        ),
        false => unreachable!(),
    };
    let dir = folder("option", &[("p.cns", &program)]);
    let (_, _, err) = cns(&dir, &["run", "--faults", "--seeds", "1000", "p.cns"]);
    let seed = err
        .split("This was seed ")
        .nth(1)
        .unwrap_or_else(|| panic!("{err}"));
    let seed = seed.split('.').next().unwrap();
    assert!(
        out.contains(&format!("stopped with seed {seed}\n")),
        "{seed}: {out}"
    );
}
