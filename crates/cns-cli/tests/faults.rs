//! Runs programs with `--faults`, where some requests and some calls to databases go wrong.
//! `simulated_servers.rs` does the same for databases on a server.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/payments.rs"]
mod payments;
#[allow(dead_code)]
#[path = "common/transactions.rs"]
mod programs;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

/// A folder with these files in it.
fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("faults")
        .join(name);
    std::fs::create_dir_all(&dir).unwrap();
    for (file, text) in files {
        std::fs::write(dir.join(file), text).unwrap();
    }
    dir
}

/// Runs a program, and gives the exit code and what it has written.
fn cns(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    let output = command.arg("run").args(args).current_dir(dir).output();
    let output = output.unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    let code = output.status.code().unwrap();
    (code, text(output.stdout), text(output.stderr))
}

fn all_good(seeds: usize) -> (i32, String, String) {
    let out = format!("no seed from 1 to {seeds} stops the program\n");
    (0, out, String::new())
}

/// Pays once, and checks that this is what has happened. `PAY` says how.
const PAYMENT: &str = r#"import std/http

struct Bank: http.Service {
    // The ids of all payments.
    payments: Channel<List<String>>

    fn answer(self, request: http.Request) -> http.Response {
        let done = match self.payments.receive() { Some(done) => done, None => [] }
        var all = copy(done)
        var is_new = true
        for id in done { if id == request.body { is_new = false } }
        if request.is("POST", "/payments") && (is_new || request.body == "") { all.push(request.body) }
        let count = all.len()
        self.payments.send(all)
        return http.text(200, "${count}")
    }
}

fn send(method: String, body: String) -> Result<http.Response, http.Error> {
    var request = http.Request.new(method, "http://localhost:8080/payments?password=1234")
    request.body = body
    return http.send(request, Duration.seconds(10))
}

PAY

fn main() {
    let payments: Channel<List<String>> = Channel.new(1)
    payments.send([])
    var is_sure = false
    scope {
        let bank = spawn http.serve(8080, Bank { payments: payments })
        is_sure = pay()
        sleep(Duration.minutes(5))
        bank.cancel()
    }
    let count = match payments.receive() { Some(all) => all.len(), None => 0 }
    print("paid ${count} times")
    assert(count == 1 || !is_sure && count == 0)
}
"#;

/// Each of these is a mistake that people make, or the right way. Gives true if it is certain
/// that the payment was made.
const WAYS: &[(&str, bool, &str)] = &[
    (
        "once",
        true,
        r#"fn pay() -> Bool {
            return match send("POST", "") { Ok(_) => true, Err(_) => false }
        }"#,
    ),
    (
        "again after each error",
        false,
        r#"fn pay() -> Bool {
            for i in 0..5 { match send("POST", "") { Ok(_) => return true, Err(_) => {} } }
            return false
        }"#,
    ),
    (
        "without an answer, it will have worked",
        false,
        r#"fn pay() -> Bool {
            for i in 0..5 {
                match send("POST", "") {
                    Ok(_) => return true
                    Err(error) => match error { NotSent(_) => {}, NoAnswer(_) => return true, BadAnswer(_) => {} }
                }
            }
            return false
        }"#,
    ),
    // The first one can still be on its way then.
    (
        "asks whether it has worked, and pays again if not",
        false,
        r#"fn pay() -> Bool {
            for i in 0..5 {
                match send("POST", "") { Ok(_) => return true, Err(_) => {} }
                match send("GET", "") {
                    Ok(answer) => { if answer.body == "1" { return true } }
                    Err(_) => return false
                }
            }
            return false
        }"#,
    ),
    (
        "again only if it was not sent",
        true,
        r#"fn pay() -> Bool {
            for i in 0..5 {
                match send("POST", "") {
                    Ok(_) => return true
                    Err(error) => match error { NotSent(_) => {}, NoAnswer(_) => return false, BadAnswer(_) => return false }
                }
            }
            return false
        }"#,
    ),
    (
        "with an id",
        true,
        r#"fn pay() -> Bool {
            for i in 0..5 { match send("POST", "payment 1") { Ok(_) => return true, Err(_) => {} } }
            return false
        }"#,
    ),
];

#[test]
fn payments_that_are_made_twice_or_never_are_found() {
    for (number, (name, is_right, pay)) in WAYS.iter().enumerate() {
        let source = PAYMENT.replace("PAY", pay);
        let dir = folder(&format!("way{number}"), &[("main.cns", &source)]);
        // Nobody would notice without faults.
        assert_eq!(cns(&dir, &["--seeds", "300", "main.cns"]), all_good(300));

        let (code, out, err) = cns(&dir, &["--seeds", "2000", "--faults", "main.cns"]);
        if *is_right {
            assert_eq!((code, out, err), all_good(2_000), "{name}");
            continue;
        }
        assert_eq!(code, 3, "{name}: {out}");
        let wrong = ["paid 0 times\n", "paid 2 times\n", "paid 3 times\n"];
        assert!(wrong.contains(&out.as_str()), "{name}: {out}");
        let lines: Vec<&str> = err.lines().collect();
        assert!(lines[0].starts_with("[R0021] Stopped: "), "{name}: {err}");
        let title = "This went wrong because of --faults:";
        assert_eq!(lines[2], title, "{name}: {err}");
        assert!(lines.len() > 4, "{name}: {err}");
        for line in &lines[3..lines.len() - 1] {
            // Without the password.
            let is_right = ["  POST ", "  GET "].iter().any(|method| {
                line.strip_prefix(method)
                    .is_some_and(|line| line.starts_with("localhost:8080/payments, sent after "))
            });
            assert!(is_right, "{name}: {err}");
        }

        // The last line says how to get the same again.
        let (report, hint) = err.trim_end().rsplit_once('\n').unwrap();
        let (hint, flags) = hint.split_once(". To repeat it, use ").unwrap();
        let seed = hint.strip_prefix("This was seed ").unwrap();
        assert_eq!(flags, format!("--seed {seed} --faults"), "{name}");
        let again = cns(&dir, &["--faults", "--seed", seed, "main.cns"]);
        assert_eq!(again, (3, out, format!("{report}\n")), "{name}");
        // The faults were the reason, and nothing else.
        assert_eq!(cns(&dir, &["--seed", seed, "main.cns"]).0, 0, "{name}");
    }
}

/// The same with a database. A change can happen although there was an error, and also come later.
#[test]
fn mistakes_with_a_database_are_found() {
    let dir = &folder("databases", &[]);
    std::thread::scope(|scope| {
        for (number, (way, source)) in payments::all(programs::For::Sqlite).enumerate() {
            let file = payments::write(dir, number, &source);
            scope.spawn(move || {
                payments::check(way, 1_000, &|args| cns(dir, &[args, &[&file]].concat()));
            });
        }
    });
}

/// Sends numbered requests with different limits, and says what came of each. So does the
/// service about those that it gets. Everything has the time in microseconds.
const NUMBERED: &str = r#"import std/http

struct Numbers: http.Service {
    start: Time

    fn answer(self, request: http.Request) -> http.Response {
        print("seen ${request.part(0)} ${since(self.start)}")
        return http.text(200, request.part(0))
    }
}

fn since(start: Time) -> Int { return (Time.now() - start).in_microseconds() }

fn ask(number: Int, limit: Int, start: Time) {
    sleep(Duration.microseconds(number * 7))
    let sent = since(start)
    let request = http.Request.new("GET", "http://localhost:8080/${number}")
    let outcome = match http.send(request, Duration.microseconds(limit)) {
        Ok(response) => "Ok ${response.body}"
        Err(error) => match error {
            NotSent(why) => "NotSent ${why}"
            NoAnswer(why) => "NoAnswer ${why}"
            BadAnswer(why) => "BadAnswer ${why}"
        }
    }
    print("got ${number} ${limit} ${sent} ${since(start)} ${outcome}")
}

fn main() {
    let start = Time.now()
    scope {
        let server = spawn http.serve(8080, Numbers { start: start })
        scope {
            for i in 0..400 {
                let limit = [900, 2_000, 50_000, 1_000_000, 30_000_000, 100_000_000][i % 6]
                spawn ask(i, limit, start)
            }
        }
        // For those that arrive when nobody waits any more.
        sleep(Duration.minutes(5))
        server.cancel()
    }
    // So that the faults are shown.
}
"#;

/// The microseconds in a text such as `1m 2.5s`.
fn micros(text: &str) -> i64 {
    let parts = text.split(' ').map(|part| {
        let (number, unit) = part.split_at(part.len() - 1);
        let unit = match unit {
            "m" => 60e6,
            "s" => 1e6,
            _ => panic!("{text}"),
        };
        (number.parse::<f64>().unwrap() * unit).round() as i64
    });
    parts.sum()
}

/// What the network says it has done, what the program was told, and what the service has
/// seen all have to fit together, to the microsecond.
#[test]
fn each_fault_does_what_it_says() {
    // The list of faults is too short for all of them, so there is one run for each request.
    let one = NUMBERED.replace("for i in 0..400 {", "for i in FIRST..FIRST + 8 {");
    let programs: Vec<String> = (0..6)
        .map(|first| one.replace("FIRST", &first.to_string()))
        .collect();
    let files: Vec<String> = (0..6).map(|first| format!("from{first}.cns")).collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(String::as_str)
        .zip(programs.iter().map(String::as_str))
        .collect();
    let dir = &folder("numbered", &files);
    let files = &files;
    let counts: Vec<BTreeMap<String, usize>> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|thread| {
                scope.spawn(move || {
                    let mut counts = BTreeMap::new();
                    for seed in (thread..1_200).step_by(4) {
                        let file = files[seed % files.len()].0;
                        let args = ["--seed", &seed.to_string(), "--faults", file];
                        check_faults(&cns(dir, &args), &mut counts);
                    }
                    counts
                })
            })
            .collect();
        let threads = threads.into_iter().map(|thread| thread.join().unwrap());
        threads.collect()
    });
    let mut total: BTreeMap<String, usize> = BTreeMap::new();
    for (kind, count) in counts.into_iter().flatten() {
        *total.entry(kind).or_default() += count;
    }
    // One in ten of 9,600, and each kind is as likely as the others.
    let fine = total["none"];
    assert!((8_500..8_800).contains(&fine), "{total:?}");
    let kinds = [
        "is not sent",
        "is sent late: Ok",
        "is sent late: NotSent",
        "gets lost",
        "loses its connection",
        "arrives late: Ok",
        "arrives late: NoAnswer",
        "its answer gets lost",
        "gets its answer late: Ok",
        "gets its answer late: NoAnswer",
    ];
    for kind in kinds {
        assert!(total.get(kind) > Some(&20), "{kind}: {total:?}");
    }
    for size in ["a bit late", "very late"] {
        assert!(total.get(size) > Some(&10), "{size}: {total:?}");
    }
}

fn check_faults((code, out, err): &(i32, String, String), counts: &mut BTreeMap<String, usize>) {
    assert_eq!(*code, 0, "{err}");
    let faults = err.lines().skip(1).map(|line| {
        let line = line.strip_prefix("  GET localhost:8080/").unwrap();
        let (number, line) = line.split_once(", sent after ").unwrap();
        let (time, what) = line.split_once(", ").unwrap();
        (number, (micros(time), what))
    });
    let faults: BTreeMap<&str, (i64, &str)> = faults.collect();
    let mut seen: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
    let mut got = BTreeMap::new();
    for line in out.lines() {
        let words: Vec<&str> = line.split(' ').collect();
        match words[0] {
            "seen" => seen
                .entry(words[1])
                .or_default()
                .push(words[2].parse().unwrap()),
            _ => {
                let [limit, sent, end] = [2, 3, 4].map(|at| words[at].parse::<i64>().unwrap());
                got.insert(words[1], (limit, sent, end, words[5]));
            }
        }
    }
    assert_eq!(got.len(), 8);
    for (number, (limit, sent, end, outcome)) in got {
        let what = match faults.get(number) {
            Some((time, what)) => {
                assert_eq!(*time, sent, "{number} in {out}{err}");
                *what
            }
            None => "",
        };
        let mut late = |before: &str, after: &str| {
            let time = micros(what.strip_prefix(before)?.strip_suffix(after)?);
            assert!((1_000..66_000_000).contains(&time), "{what}");
            if !(2_000..40_000_000).contains(&time) {
                let size = if time < 2_000 {
                    "a bit late"
                } else {
                    "very late"
                };
                *counts.entry(size.to_string()).or_default() += 1;
            }
            Some(time)
        };
        // Without a fault, it arrives after a millisecond, and is answered at once.
        let there = sent + 1_000;
        let in_time = |time: i64, or_else: (&'static str, i64)| match time <= sent + limit {
            true => ("Ok", time),
            false => or_else,
        };
        let (not_sent, no_answer) = (("NotSent", sent + limit), ("NoAnswer", sent + limit));
        // If the time is up before the request goes out, nothing else can happen to it.
        let is_short = limit < 1_000;
        let (kind, seen_at, wanted) = if what.is_empty() {
            let is_seen = (!is_short).then_some(there);
            ("none", is_seen, in_time(there, not_sent))
        } else if let Some(late) = late("is sent ", " late") {
            let wanted = in_time(there + late, not_sent);
            let is_seen = (wanted.0 == "Ok").then_some(there + late);
            ("is sent late", is_seen, wanted)
        } else if is_short {
            ("short", None, not_sent)
        } else if let Some(late) = late("arrives ", " late") {
            let wanted = in_time(there + late, no_answer);
            ("arrives late", Some(there + late), wanted)
        } else if what == "is not sent" {
            (what, None, ("NotSent", there))
        } else if what == "gets lost" {
            (what, None, ("NoAnswer", there))
        } else if let Some(late) = late("loses its connection, but arrives ", " later") {
            let wanted = ("NoAnswer", there);
            ("loses its connection", Some(there + late), wanted)
        } else if what == "arrives, but its answer gets lost" {
            ("its answer gets lost", Some(there), ("NoAnswer", there))
        } else if let Some(late) = late("gets its answer ", " late") {
            let wanted = in_time(there + late, no_answer);
            ("gets its answer late", Some(there), wanted)
        } else {
            panic!("{what}");
        };
        let found = (outcome, end);
        assert_eq!(found, wanted, "{number}: {what}\n{out}{err}");
        let seen = seen.remove(number).unwrap_or_default();
        let seen_at: Vec<i64> = seen_at.into_iter().collect();
        assert_eq!(seen, seen_at, "{number}: {what}\n{out}{err}");
        let kind = match kind.ends_with("late") {
            true => format!("{kind}: {outcome}"),
            false => kind.to_string(),
        };
        *counts.entry(kind).or_default() += 1;
    }
    assert!(seen.is_empty(), "{seen:?}");
}

/// Makes the same call in one new database after another. Says what came of it, when the next change was
/// done, and when each row was added. All times are in microseconds.
const CALLS: &str = r#"import std/sql

fn insert() -> Sql { return sql"insert into t values (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))" }

fn call(db: sql.Database, start: Time) -> Result<Int, sql.Error> {
    CALL
}

fn since(start: Time, time: Time) -> Int { return (time - start).in_microseconds() }

fn show(what: String, start: Time, result: Result<Int, sql.Error>) {
    let kind = match result {
        Ok(_) => "Ok"
        Err(error) => match error {
            Again(_) => "Again"
            NotSent(_) => "NotSent"
            NoAnswer(_) => "NoAnswer"
            _ => "${error}"
        }
    }
    print("${what} ${since(start, Time.now())} ${kind}")
}

fn rows(db: sql.Database) -> List<Time> {
    while true {
        let all: Result<List<Time>, sql.Error> = db.all(sql"select at from t")
        match all { Ok(all) => return all, Err(_) => {} }
    }
    return []
}

fn round(start: Time) -> Result<Int, sql.Error> {
    let db = sql.memory([sql"create table t (at text not null) strict", sql"create table u (n int) strict"])?
    let result = call(db, start)
    show("got", start, result)
    let next = db.run(sql"insert into u values (1)")
    show("next", start, next)
    sleep(Duration.minutes(1))
    var text = "end"
    for time in rows(db) { text += " ${since(start, time)}" }
    print(text)
    return Ok(0)
}

fn main() {
    let start = Time.now()
    for _ in 0..12 {
        match round(start) {
            Ok(_) => {}
            Err(error) => {
                print(error)
                assert(false)
            }
        }
    }
}
"#;

/// Each of these prints `sent` right before the call that this is about. The number is how many calls
/// come after that one.
const KINDS_OF_CALLS: &[(&str, i64, &str)] = &[
    (
        "begin",
        2,
        r#"SENT
    let change = db.begin()?
    change.run(insert())?
    return change.commit()"#,
    ),
    (
        "read",
        1,
        r#"SENT
    let _: List<Time> = db.all(sql"select at from t")?
    return db.run(insert())"#,
    ),
    (
        "within",
        1,
        r#"let change = db.begin()?
    SENT
    change.run(insert())?
    return change.commit()"#,
    ),
    // Here, the program does not commit itself.
    (
        "returning",
        1,
        r#"SENT
    let _: List<Time> = db.all(insert() + sql" returning at")?
    return Ok(1)"#,
    ),
    (
        "commit",
        0,
        r#"let change = db.begin()?
    change.run(insert())?
    SENT
    return change.commit()"#,
    ),
    (
        "run",
        0,
        r#"SENT
    return db.run(insert())"#,
    ),
];

/// What the program was told, what the line about the fault says, and what is in the database in the end
/// all have to fit together, to the microsecond.
#[test]
fn each_fault_of_a_database_does_what_it_says() {
    let files = KINDS_OF_CALLS.iter().map(|(name, _, call)| {
        let call = call.replace("SENT", r#"print("sent ${since(start, Time.now())}")"#);
        (format!("{name}.cns"), CALLS.replace("CALL", &call))
    });
    let files: Vec<(String, String)> = files.collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, text)| (&**name, &**text))
        .collect();
    let dir = &folder("calls", &files);
    let total = Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let total = &total;
            scope.spawn(move || {
                for seed in (thread..1_800).step_by(4) {
                    let (name, more, _) = KINDS_OF_CALLS[seed % KINDS_OF_CALLS.len()];
                    let file = format!("{name}.cns");
                    let ran = cns(dir, &["--seed", &seed.to_string(), "--faults", &file]);
                    let mut counts = BTreeMap::new();
                    check_calls(name, more, &ran, &mut counts);
                    let mut total = total.lock().unwrap();
                    for (kind, count) in counts {
                        *total.entry(kind).or_insert(0) += count;
                    }
                }
            });
        }
    });
    let total = total.into_inner().unwrap();
    let count = |name: &str, kind: &str| total.get(&format!("{name}: {kind}")).copied();
    for (name, ..) in KINDS_OF_CALLS {
        let fine = count(name, "none").unwrap();
        let can_change = ["commit", "run"].contains(name);
        let mut wrong = 0;
        for (i, kind) in KINDS_OF_FAULTS.iter().enumerate() {
            let found = count(name, kind).unwrap_or(0);
            assert_eq!(found > 5, i < 3 || can_change, "{name}, {kind}: {total:?}");
            wrong += found;
        }
        // One in twenty.
        assert!((12..30).contains(&(fine / wrong)), "{name}: {total:?}");
    }
    // The commit that the program does not see can go wrong like any other.
    for kind in KINDS_OF_FAULTS {
        assert!(count("its commit", kind) > Some(3), "{kind}: {total:?}");
    }
}

/// How the lines about faults end. A program can only know after the first three what has happened.
const KINDS_OF_FAULTS: [&str; 6] = [
    "is not sent",
    "is refused, as if others were in the way",
    "gets its answer late",
    "gets lost",
    "loses its connection, but arrives later",
    "arrives, but its answer gets lost",
];

fn check_calls(
    name: &str,
    more: i64,
    (code, out, err): &(i32, String, String),
    counts: &mut BTreeMap<String, usize>,
) {
    assert_eq!(*code, 0, "{out}{err}");
    // There were too many for the list.
    if err.contains(" more ...") {
        return;
    }
    // What went wrong, by when it was sent.
    let faults = err.lines().skip(1).map(|line| {
        let (_, line) = line.split_once(", sent after ").unwrap();
        let (time, what) = line.split_once(", ").unwrap();
        (micros(time), what)
    });
    let faults: BTreeMap<i64, &str> = faults.collect();
    let shown = format!("{name}\n{out}{err}");
    for round in out.split_inclusive("end").collect::<Vec<_>>().windows(2) {
        // The rest of the last line is at the start of the next part.
        let rows = round[1].lines().next().unwrap().split_whitespace();
        let rows: Vec<i64> = rows.map(|time| time.parse().unwrap()).collect();
        let line = |what: &str| {
            let mut lines = round[0].lines();
            let line = lines.find_map(|line| line.strip_prefix(what)?.strip_prefix(' '))?;
            let (time, kind) = line.split_once(' ').unwrap_or((line, ""));
            Some((time.parse::<i64>().unwrap(), kind))
        };
        // Something before this call went wrong.
        let Some((sent, _)) = line("sent") else {
            continue;
        };
        let (got, next) = (line("got").unwrap(), line("next").unwrap());
        // Every call takes a millisecond.
        let mut there = sent + 1_000;
        let mut within = faults.range(there..=got.0);
        let (mut name, mut more) = (name, more);
        let fault = match (within.next(), within.next()) {
            (None, _) => None,
            (Some((&time, what)), None) if time == there => Some(*what),
            (Some((&time, what)), None) if name == "returning" => {
                (name, more, there) = ("its commit", 0, there + 1_000);
                assert_eq!(time, there, "{shown}");
                Some(*what)
            }
            // There are more of them, or it was another call.
            _ => continue,
        };
        let late = |before: &str, after: &str| {
            let time = micros(fault?.strip_prefix(before)?.strip_suffix(after)?);
            assert!((1_000..8_192_000).contains(&time), "{shown}");
            Some(time)
        };
        let end = there + 1_000 * more;
        // What it is told and when, when the row is there, and when others can go on.
        let (kind, wanted, row, free) = if let Some(late) = late("gets its answer ", " late") {
            (KINDS_OF_FAULTS[2], ("Ok", end + late), Some(there), 0)
        } else if let Some(late) = late("loses its connection, but arrives ", " later") {
            let at = there + late;
            (KINDS_OF_FAULTS[4], ("NoAnswer", there), Some(at), at)
        } else if let Some(kind) = fault {
            let (wanted, row) = match kind {
                "is not sent" => ("NotSent", None),
                "is refused, as if others were in the way" => ("Again", None),
                "gets lost" => ("NoAnswer", None),
                "arrives, but its answer gets lost" => ("NoAnswer", Some(there)),
                _ => panic!("{shown}"),
            };
            (kind, (wanted, there), row, 0)
        } else {
            ("none", ("Ok", end), Some(there), 0)
        };
        assert_eq!((got.1, got.0), wanted, "{kind} in {shown}");
        assert_eq!(rows.len(), usize::from(row.is_some()), "{kind} in {shown}");
        // For all others, the row is not from this call, or it is not visible at once. The time of a row is
        // only in milliseconds.
        if name == "run"
            && let Some(row) = row
        {
            assert!((rows[0] - row).abs() <= 1_000, "{kind} in {shown}");
        }
        // A transaction that is late holds up everybody. A single query does not need to have begun.
        if next.1 == "Ok" && !faults.range(got.0..=next.0).any(|_| true) {
            let free = if name == "run" { 0 } else { free };
            assert_eq!(next.0, free.max(got.0 + 1_000), "{kind} in {shown}");
        }
        *counts.entry(format!("{name}: {kind}")).or_default() += 1;
    }
}

/// The tests of the example pass. They notice if the service forgets the ids, and if it can stop
/// between taking something from the stock and keeping the order.
#[test]
fn the_example_works() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/stock");
    let read = |name: &str| std::fs::read_to_string(example.join("src").join(name)).unwrap();
    let (code, out, err) = common::cns(&example, &["test"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.ends_with("all 3 tests passed\n"), "{out}");

    let forgets = [("values (${order.id}, ", "values (null, ")];
    let in_parts = [
        ("let change = db.begin()?", "let change = db"),
        ("change.commit()?", ""),
        ("change: sql.Transaction", "change: sql.Database"),
    ];
    let mistakes = [("forgets", &forgets[..]), ("in-parts", &in_parts)];
    for (name, changes) in mistakes {
        let mut shop = read("shop.cns");
        for (from, to) in changes {
            assert_eq!(shop.matches(from).count(), 1, "{from}");
            shop = shop.replace(from, to);
        }
        let [buying, tests] = ["buying.cns", "shop_test.cns"].map(read);
        let files = [
            ("shop.cns", shop.as_str()),
            ("buying.cns", &buying),
            ("shop_test.cns", &tests),
        ];
        let args = ["test", "shop_test.cns", "twice or forgotten"];
        let (code, out, _) = common::cns(&folder(name, &files), &args);
        assert_eq!(code, 3, "{name}: {out}");
        assert!(out.contains("[R0021] Stopped: "), "{name}: {out}");
    }
}

/// A status such as 503 is not a no. The customer of the example tries again, and gives up
/// without saying that nothing was ordered.
#[test]
fn a_customer_tries_again_if_the_service_has_a_problem() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/stock/src");
    let read = |name: &str| std::fs::read_to_string(example.join(name)).unwrap();
    let source = r#"import std/http
import buying
struct Busy: http.Service {
    statuses: Channel<Int>
    fn answer(self, request: http.Request) -> http.Response {
        return http.text(match self.statuses.receive() { Some(status) => status, None => 503 }, "answer")
    }
}
fn show(outcome: buying.Outcome) {
    match outcome { Ordered => print("ordered"), NotOrdered(why) => print("no: ${why}"), Unknown => print("unknown") }
}
fn main() {
    let statuses: Channel<Int> = Channel.new(10)
    for status in [503, 500, 201, 503, 409] { statuses.send(status) }
    scope {
        let server = spawn http.serve(8080, Busy { statuses: statuses })
        show(buying.order("a", "tea", 1))
        show(buying.order("b", "tea", 1))
        statuses.close()
        show(buying.order("c", "tea", 1))
        server.cancel()
    }
}
"#;
    let [buying, shop] = ["buying.cns", "shop.cns"].map(read);
    let files = [
        ("main.cns", source),
        ("buying.cns", &buying),
        ("shop.cns", &shop),
    ];
    let busy = "503 answer, trying again\n";
    let out = format!(
        "{busy}500 answer, trying again\nordered\n{busy}no: answer\n{}unknown\n",
        busy.repeat(5)
    );
    let result = cns(&folder("busy", &files), &["--seed", "1", "main.cns"]);
    assert_eq!(result, (0, out, String::new()));
}

/// Otherwise, some faults would only happen with some orders of the tasks.
#[test]
fn faults_do_not_depend_on_the_order() {
    let source = r#"import std/http
struct Nothing: http.Service {
    status: Int
    fn answer(self, request: http.Request) -> http.Response { return http.text(self.status, "") }
}
fn say(what: String, words: Channel<String>) { for i in 0..20 { words.send(what) } }
fn main() {
    let words: Channel<String> = Channel.new(100)
    scope {
        spawn say("a", words)
        spawn say("b", words)
    }
    words.close()
    var all = ""
    for word in words { all = all + word }
    // Nobody says that much in a row if each turn is short.
    let is_long = all.contains("aaaaaaaaaaaaaaa") || all.contains("bbbbbbbbbbbbbbb")
    scope {
        let server = spawn http.serve(8080, Nothing { status: 200 })
        let is_wrong = match http.get("http://localhost:8080/") { Ok(_) => false, Err(_) => true }
        print("${is_long} ${is_wrong}")
        server.cancel()
    }
}
"#;
    let dir = &folder("order", &[("main.cns", source)]);
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for seed in 1..=600 {
        let (code, out, err) = cns(dir, &["--seed", &seed.to_string(), "--faults", "main.cns"]);
        assert_eq!(code, 0, "{err}");
        *counts.entry(out.trim_end().to_string()).or_default() += 1;
    }
    // About one in fifteen gets an error, whatever the order.
    for order in ["true", "false"] {
        let [wrong, fine] = ["true", "false"].map(|is_wrong| {
            let count = counts.get(&format!("{order} {is_wrong}"));
            count.copied().unwrap_or(0)
        });
        assert!((8..30).contains(&(fine / wrong.max(1))), "{counts:?}");
    }
}

/// There can be no broken connection where there is none.
#[test]
fn nothing_else_goes_wrong_if_nobody_is_there() {
    let source = r#"import std/http
fn main() {
    var slow = 0
    for i in 0..600 {
        match http.get("http://localhost:8080/${i}") {
            Ok(_) => assert(false)
            Err(error) => {
                // It can still take long to find out.
                if "${error}" == "it could not be sent within 30s" { slow += 1 } else {
                    assert("${error}" == "nothing answers at localhost, port 8080")
                }
            }
        }
    }
    assert(slow < 10)
}
"#;
    let dir = &folder("nobody", &[("main.cns", source)]);
    for seed in ["1", "2", "3"] {
        let (code, out, err) = cns(dir, &["--seed", seed, "--faults", "main.cns"]);
        assert_eq!((code, out.as_str()), (0, ""), "{err}");
        let requests: Vec<&str> = err.lines().filter(|line| line.contains("8080")).collect();
        let late = requests.iter().map(|line| {
            let (_, what) = line.split_once(", is sent ").unwrap();
            micros(what.strip_suffix(" late").unwrap())
        });
        // Also those that were not too late.
        assert!(late.min().unwrap() < 10_000_000, "{err}");
    }
}

#[test]
fn what_the_command_says() {
    let source = r#"import std/http
struct Nothing: http.Service {
    status: Int
    fn answer(self, request: http.Request) -> http.Response { return http.text(self.status, "") }
}
fn main() {
    scope {
        let server = spawn http.serve(8080, Nothing { status: 200 })
        for i in 0..600 { let _ = http.get("http://localhost:8080/${i}") }
        server.cancel()
    }
    print("done")
}
"#;
    let dir = &folder("command", &[("main.cns", source)]);
    // Something has to decide what goes wrong.
    let now = "2026-12-24T09:30:00Z";
    let why = "error: --faults needs --seed or --seeds, which decide what goes wrong\n";
    let refused = (2, String::new(), why.to_string());
    assert_eq!(cns(dir, &["--faults", "main.cns"]), refused);
    assert_eq!(cns(dir, &["--faults", "--now", now, "main.cns"]), refused);

    // Only the last ones are shown.
    let (code, out, err) = cns(dir, &["main.cns", "--seed", "1", "--now", now, "--faults"]);
    assert_eq!((code, out.as_str()), (0, "done\n"));
    let lines: Vec<&str> = err.lines().collect();
    assert_eq!(lines.len(), 12, "{err}");
    let hidden = lines[1].strip_prefix("  ... ").unwrap();
    let hidden: usize = hidden.strip_suffix(" more ...").unwrap().parse().unwrap();
    assert!((20..100).contains(&hidden), "{hidden}");
    let number = |line: &str| {
        let (_, line) = line.split_once(":8080/").unwrap();
        line.split_once(',').unwrap().0.parse::<usize>().unwrap()
    };
    let numbers: Vec<usize> = lines[2..].iter().map(|line| number(line)).collect();
    assert!(numbers.is_sorted() && numbers[0] > 300, "{numbers:?}");

    // Without a request, there is nothing to show.
    let dir = &folder("nothing", &[("main.cns", "fn main() { print(1) }")]);
    let args = ["--seed", "1", "--faults", "main.cns"];
    assert_eq!(cns(dir, &args), (0, "1\n".to_string(), String::new()));
}
