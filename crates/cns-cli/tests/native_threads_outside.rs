//! Native programs in several threads that use HTTP, databases, files and the input. As in `native_threads.rs`, the
//! programs watch themselves, and count and compare what they get.

#![cfg(unix)]

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;
#[allow(dead_code)]
#[path = "common/threads.rs"]
mod threads;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use native::{Outcome, in_parallel, scratch, watched};
use threads::{AT_MOST, InTime, is_fine, made_for_gcc, options_for_gcc, run, times};

/// A port that nothing uses. Other files of tests start elsewhere, and from 32768 on, the system takes them for connections.
fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    loop {
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let start = std::process::id() as u16 % 270 * 10;
        let port = 30_000 + (start + next) % 2_700;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// Each program needs ports of its own.
fn with_ports(source: &str) -> String {
    let source = source.replace("PORT", &free_port().to_string());
    source.replace("HURRY", &free_port().to_string())
}

/// A server and those who ask it in one program. Many of the requests fail, each in another way, and take tasks with
/// them that others wait for.
const SERVICE: &str = r#"import std/http

struct Shop: http.Service {
    words: List<String>
    never: Channel<Int>

    fn answer(self, request: http.Request) -> http.Response {
        let number = number(request)
        let held = ["held ${number}", "by the request"]
        if request.is("GET", "/sum") { return http.text(200, "${sum(number)}") }
        if request.is("POST", "/words") {
            var size = 0
            for i in 0..200 {
                let word = self.words[(i * number) % self.words.len()]
                let both = [word, request.body]
                size += both[i % 2].len()
            }
            return http.text(200, "${size}")
        }
        if request.is("GET", "/tasks") {
            scope {
                var parts: List<Task<Int>> = []
                for i in 0..5 { parts.push(spawn sum(number + i)) }
                var all = 0
                for part in parts.wait_all() { all += part }
                return http.text(200, "${all}")
            }
        }
        if request.is("GET", "/nap") {
            sleep(Duration.milliseconds(number % 5))
            return http.text(200, held[0])
        }
        if request.is("GET", "/divide") { return http.text(200, "${1 / (held.len() - 2)}") }
        if request.is("GET", "/task") {
            scope {
                let sleeps = spawn rest(100_000)
                let calculates = spawn sum(200_000_000)
                let waits = spawn hear(self.never)
                // These two are stopped somewhere on their way to the network or to a file.
                spawn asks_on(number)
                spawn reads_on()
                let fails = spawn divide(sum(number % 9 * 30) * 0)
                return http.text(200, "${fails.wait()} ${sleeps.wait()} ${calculates.wait()} ${waits.wait()}")
            }
        }
        if request.is("GET", "/both") {
            scope {
                // All of them fail, some at the same moment and others a little later, but only one can end the request.
                for i in 0..6 { spawn divide(sum(20 + i * (number % 40)) * 0) }
            }
        }
        if request.is("GET", "/late") { while true { } }
        if request.is("GET", "/asleep") {
            scope {
                let sleeps = spawn rest(100_000)
                return http.text(200, "${hear(self.never)} ${sleeps.wait()} ${held[0]}")
            }
        }
        if request.is("GET", "/asks") {
            return http.text(200, "it says ${ask("divide", number)} ${ask("sum", number)}")
        }
        return http.text(404, "?")
    }
}

fn number(request: http.Request) -> Int {
    match request.query("n") {
        Some(n) => { match n.parse_int() { Some(n) => return n, None => { } } }
        None => { }
    }
    return 0
}

fn sum(n: Int) -> Int {
    var sum = 0
    for i in 0..n * 100 { sum = (sum * 31 + i) % 1009 }
    return sum
}

fn rest(time: Int) -> Int {
    sleep(Duration.milliseconds(time))
    return time
}

fn hear(way: Channel<Int>) -> Int { return match way.receive() { Some(n) => n, None => 0 } }

fn divide(by: Int) -> Int { return 1 / by }

fn asks_on(number: Int) { while true { let _ = ask("sum", number % 3) } }

fn reads_on() { while true { let _ = File.read("there is no such file") } }

fn shown(result: Result<http.Response, http.Error>) -> String {
    return match result {
        Ok(response) => "${response.status} ${response.body}"
        Err(error) => "${error}"
    }
}

fn ask(what: String, number: Int) -> String {
    return shown(http.get("http://localhost:PORT/${what}?n=${number}"))
}

/// Gives how many answers were wrong, which is 0 or 1.
fn compare(what: String, got: String, wanted: String) -> Int {
    if got == wanted { return 0 }
    print("${what}: `${got}` instead of `${wanted}`")
    return 1
}

fn asks(client: Int) -> Int {
    var wrong = 0
    for i in 0..ROUNDS {
        let n = client * 7 + i
        let good = "200 ${sum(n)}"
        wrong += compare("sum", ask("sum", n), good)
        wrong += compare("divide", ask("divide", n), "500 ")
        wrong += compare("nap", ask("nap", n), "200 held ${n}")
        wrong += compare("asks", ask("asks", n), "200 it says 500  ${good}")
        wrong += compare("task", ask("task", n), "500 ")
        wrong += compare("both", ask("both", n), "500 ")
        var all = 0
        for more in 0..5 { all += sum(n + more) }
        wrong += compare("tasks", ask("tasks", n), "200 ${all}")
        let text = "text ${n}"
        var request = http.Request.new("POST", "http://localhost:PORT/words?n=${n}")
        request.body = text
        wrong += compare("words", shown(http.send(request, Duration.seconds(30))), "200 ${100 * text.len() + 700}")
    }
    return wrong
}

/// These take longer than the other server lets them.
fn asks_late(what: String) -> Int {
    var wrong = 0
    for i in 0..ROUNDS { wrong += compare(what, shown(http.get("http://localhost:HURRY/${what}?n=${i}")), "503 ") }
    return wrong
}

fn main() {
    var words: List<String> = []
    for i in 0..64 { words.push("word ${10 + i}") }
    let never: Channel<Int> = Channel.new(1)
    let shop = Shop { words: words, never: never }
    var hurry = http.Settings.new(HURRY)
    hurry.at_most = Duration.milliseconds(150)
    scope {
        let server = spawn http.serve(PORT, shop)
        let other = spawn http.serve_with(hurry, shop)
        // They have to listen first.
        sleep(Duration.milliseconds(50))
        scope {
            var clients = [spawn asks_late("asleep")]
            // Together, these keep all threads busy, so that none has nothing to do when the time is up.
            for _ in 0..6 { clients.push(spawn asks_late("late")) }
            for i in 0..CLIENTS { clients.push(spawn asks(i)) }
            var wrong = 0
            for some in clients.wait_all() { wrong += some }
            print("${wrong} wrong")
        }
        server.cancel()
        other.cancel()
    }
    print("end")
}
"#;

/// How many requests of a client fail in each round. For those that take too long, there is no report.
const FAILS: usize = 4;

fn service(clients: usize, rounds: usize) -> String {
    let source = SERVICE.replace("CLIENTS", &clients.to_string());
    let source = source.replace("ROUNDS", &rounds.to_string());
    with_ports(&source)
}

/// Looks at what the service printed and reported.
fn is_right((code, out, report): Outcome, clients: usize, rounds: usize) -> Result<(), String> {
    let goes_on = report.matches("The server goes on").count();
    let errors = report.matches("[R0002]").count();
    let wanted = clients * rounds * FAILS;
    let few: String = report
        .lines()
        .take(40)
        .map(|line| format!("{line}\n"))
        .collect();
    if code != Some(0) || out != "0 wrong\nend\n" || [goes_on, errors] != [wanted; 2] {
        return Err(format!(
            "{code:?} {out} {goes_on} and {errors} of {wanted}\n{few}"
        ));
    }
    Ok(())
}

fn made(name: &str, source: &str) -> PathBuf {
    watched(&scratch(name), source, &[])
}

#[test]
fn an_error_ends_only_its_request() {
    in_parallel(4, |i| {
        let (clients, rounds) = ([3, 6, 10, 20][i], [5, 4, 3, 2][i]);
        let program = made(&format!("service_{i}"), &service(clients, rounds));
        for time in 0..times(6) {
            let seed = (time % 2 == 0).then_some(time as u64);
            is_right(
                run(&program, 1 + (time + i) % 5, seed, &[]),
                clients,
                rounds,
            )?;
        }
        Ok(())
    });
}

/// Money goes from one account to another, and some of it comes back. Whoever looks always sees all of it.
const BANK: &str = r#"import std/sql

struct Account: sql.Row { id: Int, balance: Int }

fn text(error: sql.Error) -> String { return "${error}" }

fn moves(db: sql.Database, by: Int) -> Result<Int, sql.Error> {
    var done = 0
    for i in 0..ROUNDS {
        let from = 1 + (i * by) % 8
        let to = 1 + (i * by + by) % 8
        let amount = 1 + (i + by) % 90
        let change = db.begin()?
        let left: List<Account> = change.all(sql"select id, balance from accounts where id = ${from}")?
        if left[0].balance < amount { continue }
        change.run(sql"update accounts set balance = balance + ${amount} where id = ${to}")?
        change.run(sql"update accounts set balance = balance - ${amount} where id = ${from}")?
        // Without a commit, nothing has happened.
        if i % 3 > 0 {
            change.commit()?
            done += 1
        }
    }
    return Ok(done)
}

fn looks(db: sql.Database) -> Result<Int, sql.Error> {
    var wrong = 0
    for _ in 0..ROUNDS {
        let all: List<Account> = db.all(sql"select id, balance from accounts order by id")?
        var sum = 0
        for account in all { sum += account.balance }
        if sum != 800 || all.len() != 8 { wrong += 1 }
    }
    return Ok(wrong)
}

/// The error is the task's own, so the others go on.
fn mistakes(db: sql.Database) -> Int {
    var errors = 0
    for i in 0..ROUNDS {
        match db.run(sql"insert into accounts (id, balance) values (${1 + i % 8}, 5)") {
            Ok(_) => { }
            Err(_) => errors += 1
        }
    }
    return errors
}

fn calculates(n: Int) -> Int {
    var sum = 0
    for i in 0..n { sum = (sum * 31 + i) % 1009 }
    return sum
}

fn place() -> String { return match Env.get("BANK") { Some(place) => place, None => "bank.db" } }

fn main() {
    let steps = [sql"create table accounts (id integer primary key, balance integer not null check (balance >= 0)) strict"]
    match sql.OPEN {
        Ok(db) => {
            for i in 1..9 {
                match db.run(sql"insert into accounts (id, balance) values (${i}, 100)") { Ok(_) => { }, Err(why) => print(text(why)) }
            }
            scope {
                var moving: List<Task<Result<Int, sql.Error>>> = []
                var looking: List<Task<Result<Int, sql.Error>>> = []
                var failing: List<Task<Int>> = []
                for i in 0..4 {
                    moving.push(spawn moves(db, 1 + i * 2))
                    looking.push(spawn looks(db))
                    failing.push(spawn mistakes(db))
                    spawn calculates(300_000)
                }
                for result in moving.wait_all() {
                    match result { Ok(done) => { if done == 0 { print("nothing") } }, Err(why) => print(text(why)) }
                }
                for result in looking.wait_all() {
                    match result { Ok(wrong) => { if wrong > 0 { print("${wrong} wrong") } }, Err(why) => print(text(why)) }
                }
                for errors in failing.wait_all() { if errors != ROUNDS { print("${errors} errors") } }
            }
            match looks(db) { Ok(wrong) => print("${wrong} at the end"), Err(why) => print(text(why)) }
        }
        Err(why) => print(text(why))
    }
}
"#;

#[test]
fn transactions_stay_whole() {
    let bank = |open, rounds: usize| {
        let source = BANK.replace("OPEN", open);
        source.replace("ROUNDS", &rounds.to_string())
    };
    let memory = made("bank_memory", &bank("memory(steps)", 40));
    let disk = made("bank_disk", &bank("open(place(), steps)", 12));
    let folder = scratch("bank_files");
    in_parallel(times(24), |i| {
        let seed = (i % 2 == 0).then_some(i as u64);
        let program = if i % 3 == 0 { &disk } else { &memory };
        let file = folder.join(format!("{i}.db"));
        let file = file.to_str().unwrap();
        let out = is_fine(run(program, 1 + i % 5, seed, &[("BANK", file)]), "bank")?;
        assert_eq!(out, "0 at the end\n");
        Ok(())
    });
}

/// Whoever reads a file sees all that somebody has written, or nothing of it. The last task is somewhere else.
const FILES: &str = r#"
fn text(by: Int) -> String {
    var text = "${by}"
    let size = 100 + by * 40_000
    while text.len() < size { text += text }
    return text
}

fn writes(place: String, by: Int) {
    let text = text(by)
    for i in 0..ROUNDS {
        match File.write("${place}/all", text) { Ok(_) => { }, Err(why) => print("${why}") }
        match File.append("${place}/lines", "${by} ${i}\n") { Ok(_) => { }, Err(why) => print("${why}") }
        match File.write("${place}/own ${by} ${i}", "") { Ok(_) => { }, Err(why) => print("${why}") }
    }
}

fn reads(place: String, texts: List<String>) -> Int {
    var wrong = 0
    for i in 0..ROUNDS {
        match File.read("${place}/all") {
            Ok(text) => { if !texts.contains(text) { wrong += 1 } }
            Err(why) => print("${why}")
        }
        if i % 8 == 0 {
            match File.list(place) { Ok(names) => { if names.len() < 2 { wrong += 1 } }, Err(why) => print("${why}") }
        }
    }
    return wrong
}

fn calculates(n: Int) {
    var sum = 0
    for i in 0..n { sum = (sum * 31 + i) % 1009 }
}

fn main() {
    let place = match Env.get("PLACE") { Some(place) => place, None => return }
    var texts: List<String> = []
    for by in 0..4 { texts.push(text(by)) }
    match File.make_folder(place) { Ok(_) => { }, Err(why) => print("${why}") }
    match File.write("${place}/all", texts[0]) { Ok(_) => { }, Err(why) => print("${why}") }
    match File.write("${place}/lines", "") { Ok(_) => { }, Err(why) => print("${why}") }
    scope {
        var all: List<Task<Int>> = []
        for by in 0..4 {
            spawn writes(place, by)
            all.push(spawn reads(place, texts))
            spawn calculates(100_000)
        }
        var wrong = 0
        for some in all.wait_all() { wrong += some }
        print("${wrong} wrong")
    }
    match File.read("${place}/lines") {
        Ok(text) => {
            let lines = text.split("\n")
            var found = 0
            for by in 0..4 { for i in 0..ROUNDS { if lines.contains("${by} ${i}") { found += 1 } } }
            print("${lines.len() - 1} ${found}")
        }
        Err(why) => print("${why}")
    }
    match File.list(place) { Ok(names) => print("${names.len()}"), Err(why) => print("${why}") }
}
"#;

fn files(rounds: usize) -> (String, String) {
    let all = 4 * rounds;
    let wanted = format!("0 wrong\n{all} {all}\n{}\n", all + 2);
    (FILES.replace("ROUNDS", &rounds.to_string()), wanted)
}

#[test]
fn nobody_sees_half_a_file() {
    let (source, wanted) = files(25);
    let program = made("files", &source);
    let folder = scratch("files_places");
    in_parallel(times(24), |i| {
        let place = folder.join(i.to_string());
        let seed = (i % 2 == 0).then_some(i as u64);
        let variables = [("PLACE", place.to_str().unwrap())];
        let out = is_fine(run(&program, 1 + i % 5, seed, &variables), "files")?;
        assert_eq!(out, wanted);
        std::fs::remove_dir_all(place).unwrap();
        Ok(())
    });
}

/// A program to which a test types something.
struct Typed {
    child: Child,
    out: BufReader<ChildStdout>,
    _in_time: InTime,
}

impl Typed {
    fn new(mut command: Command) -> Typed {
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn().unwrap();
        Typed {
            out: BufReader::new(child.stdout.take().unwrap()),
            _in_time: InTime::new(&child),
            child,
        }
    }

    fn types(&mut self, line: &str) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{line}").unwrap();
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        line.trim_end().to_string()
    }

    fn end(mut self) -> String {
        drop(self.child.stdin.take());
        let mut rest = String::new();
        self.out.read_to_string(&mut rest).unwrap();
        assert_eq!(self.child.wait().unwrap().code(), Some(0));
        rest
    }
}

impl Drop for Typed {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const LINES: &str = r#"
fn takes() -> Int {
    var sum = 0
    while true {
        match Input.line() {
            Some(line) => { match line.parse_int() { Some(n) => sum += n, None => print("no number") } }
            None => return sum
        }
    }
}

fn calculates(n: Int) {
    var sum = 0
    for i in 0..n { sum = (sum * 31 + i) % 1009 }
}

fn main() {
    scope {
        var all: List<Task<Int>> = []
        for _ in 0..5 {
            all.push(spawn takes())
            spawn calculates(200_000)
        }
        var sum = 0
        for some in all.wait_all() { sum += some }
        print("${sum}")
    }
}
"#;

#[test]
fn each_line_goes_to_one_task() {
    let program = made("lines", LINES);
    in_parallel(times(24), |i| {
        let mut command = Command::new(&program);
        command.env("CNS_THREADS", (1 + i % 5).to_string());
        let mut typed = Typed::new(command);
        let mut to = typed.child.stdin.take().unwrap();
        // Some of them arrive when everybody waits, and others together.
        for n in 0..300 {
            writeln!(to, "{n}").unwrap();
            if n % 50 < i % 4 {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        drop(to);
        assert_eq!(typed.end(), "44850\n");
        Ok(())
    });
}

/// Some tasks calculate, and three wait for a line and calculate after that. None of them ends before all lines were heard.
/// So a thread that is busy has to look for lines, also if several came at once. If there are more tasks than threads, they
/// look for something else to do anyway.
const ALL_BUSY: &str = r#"
fn hears() { match Input.line() { Some(line) => print("heard ${line}"), None => print("nothing") } }

fn calculates() { while true { } }

fn hears_on(waits: Channel<Int>) {
    waits.send(1)
    hears()
    calculates()
}

fn starts(waits: Channel<Int>) {
    let count = match Env.get("COUNT") { Some(text) => text.len(), None => 0 }
    scope {
        for _ in 0..count { spawn calculates() }
        for _ in 0..3 { spawn hears_on(waits) }
    }
}

fn main() {
    let waits: Channel<Int> = Channel.new(3)
    scope {
        let others = spawn starts(waits)
        for _ in 0..3 { let _ = waits.receive() }
        // They are first.
        sleep(Duration.milliseconds(5))
        hears()
        others.cancel()
    }
    print("end")
}
"#;

#[test]
fn what_arrives_is_noticed_while_all_threads_calculate() {
    let program = made("all_busy", ALL_BUSY);
    in_parallel(times(16), |i| {
        let threads = 1 + i / 2 % 4;
        let count = if i % 2 == 0 { threads } else { 0 };
        let mut command = Command::new(&program);
        command.env("CNS_THREADS", threads.to_string());
        command.env("COUNT", "x".repeat(count));
        let mut typed = Typed::new(command);
        std::thread::sleep(Duration::from_millis(40));
        typed.types("1\n2\n3");
        let mut heard = [(); 3].map(|()| typed.line());
        heard.sort();
        assert_eq!(heard, ["heard 1", "heard 2", "heard 3"]);
        typed.types("4");
        assert_eq!(typed.line(), "heard 4");
        assert_eq!(typed.end(), "end\n");
        Ok(())
    });
}

/// One task reads a file that is not there until this test says so, and another one is in C. The others still answer,
/// wake up, and read what somebody types.
const SLOW: &str = r#"import std/http

extern "rests.c" {
    fn rests(milliseconds: Int32)
}

struct Shop: http.Service {
    says: String

    fn answer(self, request: http.Request) -> http.Response { return http.text(200, self.says) }
}

fn reads() {
    match File.read("slow") { Ok(text) => print("read ${text}"), Err(why) => print("${why}") }
}

fn asks() {
    for i in 0..3 {
        sleep(Duration.milliseconds(5))
        match http.get("http://localhost:PORT/${i}") {
            Ok(response) => print("${i} ${response.body}")
            Err(why) => print("${why}")
        }
    }
}

fn types() {
    while true {
        match Input.line() { Some(line) => print("typed ${line}"), None => return }
    }
}

fn main() {
    scope {
        let server = spawn http.serve(PORT, Shop { says: "yes" })
        spawn reads()
        spawn types()
        sleep(Duration.milliseconds(50))
        spawn asks()
        IN_C
        server.cancel()
    }
    print("end")
}
"#;

/// This is loaded before the system's own functions. Whoever opens `slow` has to wait until there is a file `go`, or for
/// some 10 seconds if something is wrong.
const HOLDS_UP: &str = r#"
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdarg.h>
#include <string.h>
#include <unistd.h>
int open64(const char *path, int flags, ...) {
    va_list more;
    va_start(more, flags);
    int mode = va_arg(more, int);
    va_end(more);
    for (int i = 0; !strcmp(path, "slow") && i < 10000 && access("go", F_OK); i++) usleep(1000);
    int (*real)(const char *, int, ...) = (int (*)(const char *, int, ...))dlsym(RTLD_NEXT, "open64");
    return real(path, flags, mode);
}
"#;

const RESTS: &str = r#"
#include <time.h>
void rests(int milliseconds) {
    struct timespec time = {milliseconds / 1000, milliseconds % 1000 * 1000000L};
    nanosleep(&time, 0);
}
"#;

/// Makes a program for which the file `slow` is as slow as a test wants, and says how to start it. The rest is its folder.
fn with_slow_file(name: &str, source: &str, threads: usize) -> (Command, PathBuf) {
    let dir = scratch(name);
    let files = [
        ("rests.c", RESTS),
        ("holds_up.c", HOLDS_UP),
        ("slow", "at last"),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let program = watched(&dir, source, &[]);
    let [code, library] = ["holds_up.c", "holds_up.so"].map(|name| dir.join(name));
    let mut compiler = Command::new("cc");
    compiler.args(["-shared", "-fPIC", "-o"]);
    let made = compiler.args([&library, &code]).status();
    assert!(made.unwrap().success());
    let mut command = Command::new(program);
    command.current_dir(&dir).env("LD_PRELOAD", library);
    command.env("CNS_THREADS", threads.to_string());
    (command, dir)
}

#[test]
fn a_slow_file_holds_up_nobody_else() {
    // `main` rests in C for longer than all the others need, or it sleeps.
    let rests = [
        "unsafe { rests(1_500) }",
        "sleep(Duration.milliseconds(1_500))",
    ];
    in_parallel(rests.len() * 2, |i| {
        let source = with_ports(SLOW);
        let source = source.replace("IN_C", rests[i % 2]);
        // One is in C, one reads, and there is one more.
        let (mut command, dir) = with_slow_file(&format!("slow_{i}"), &source, 3 + i / 2);
        command.stderr(Stdio::null());
        let start = Instant::now();
        let mut typed = Typed::new(command);
        for i in 0..3 {
            assert_eq!(typed.line(), format!("{i} yes"));
        }
        for i in 0..3 {
            typed.types(&i.to_string());
            assert_eq!(typed.line(), format!("typed {i}"));
        }
        let time = start.elapsed();
        assert!(time < Duration::from_millis(1_400), "{time:?}");
        std::fs::write(dir.join("go"), "").unwrap();
        assert_eq!(typed.line(), "read at last");
        assert_eq!(typed.end(), "end\n");
        Ok(())
    });
}

/// First, `main` reads the slow file itself, while a task sleeps and there is no other thread yet. Then it does so while a
/// task waits for a line. At last, it stops a task that reads the file, and has to wait for that.
const ALONE: &str = r#"
fn naps(name: String) {
    sleep(Duration.milliseconds(60))
    print("${name} is awake")
}

fn reads() {
    match File.read("slow") { Ok(text) => print("read ${text}"), Err(why) => print("${why}") }
}

fn only_reads() { let _ = File.read("slow") }

fn hears() { match Input.line() { Some(line) => print("heard ${line}"), None => print("nothing") } }

fn main() {
    scope {
        spawn naps("one")
        sleep(Duration.milliseconds(1))
        reads()
    }
    let _ = Input.line()
    scope {
        spawn hears()
        sleep(Duration.milliseconds(1))
        reads()
    }
    let _ = Input.line()
    scope {
        let reader = spawn only_reads()
        sleep(Duration.milliseconds(20))
        spawn naps("two")
        sleep(Duration.milliseconds(1))
        reader.cancel()
        print("cancelled")
    }
}
"#;

#[test]
fn somebody_looks_at_the_clock_while_the_others_wait_for_a_file() {
    in_parallel(3, |i| {
        let (command, dir) = with_slow_file(&format!("alone_{i}"), ALONE, 2 + i);
        let go = dir.join("go");
        let mut typed = Typed::new(command);
        assert_eq!(typed.line(), "one is awake");
        std::fs::write(&go, "").unwrap();
        assert_eq!(typed.line(), "read at last");
        std::fs::remove_file(&go).unwrap();
        let start = Instant::now();
        typed.types("go on");
        // Everybody should wait before this.
        std::thread::sleep(Duration::from_millis(100));
        typed.types("this");
        assert_eq!(typed.line(), "heard this");
        std::fs::write(&go, "").unwrap();
        assert_eq!(typed.line(), "read at last");
        std::fs::remove_file(&go).unwrap();
        typed.types("go on");
        // With only two threads, one reads and the other one waits until that has stopped.
        if i > 0 {
            assert_eq!(typed.line(), "two is awake");
            let time = start.elapsed();
            assert!(time < Duration::from_secs(5), "{time:?}");
        }
        std::fs::write(&go, "").unwrap();
        assert_eq!(typed.line(), "cancelled");
        let rest = if i > 0 { "" } else { "two is awake\n" };
        assert_eq!(typed.end(), rest);
        Ok(())
    });
}

/// Says how many it has answered.
const BUSY: &str = r#"import std/http

struct Shop: http.Service {
    says: String

    fn answer(self, request: http.Request) -> http.Response {
        var sum = 0
        for i in 0..200_000 { sum = (sum * 31 + i) % 1009 }
        return http.text(200, "${self.says} ${sum}")
    }
}

fn main() {
    match http.serve(PORT, Shop { says: "yes" }) { Ok(count) => print("${count}"), Err(why) => print(why) }
}
"#;

/// Gives the status of the answer, or nothing if there is none.
fn ask(port: u16) -> Option<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(AT_MOST)).unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\r\n")
        .ok()?;
    let mut answer = String::new();
    // Whoever connects at the last moment gets a reset.
    stream.read_to_string(&mut answer).ok()?;
    Some(answer.split(' ').nth(1)?.to_string())
}

/// All threads are busy when the signal comes, and more requests arrive all the time.
#[test]
fn a_signal_ends_a_busy_server_in_order() {
    in_parallel(times(12).min(12), |i| {
        let port = free_port();
        let dir = scratch(&format!("busy_{i}"));
        let program = watched(&dir, &BUSY.replace("PORT", &port.to_string()), &[]);
        let mut command = Command::new(&program);
        command.env("CNS_THREADS", (2 + i % 3).to_string());
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _in_time = InTime::new(&child);
        let mut err = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        err.read_line(&mut line).unwrap();
        assert!(line.starts_with("Listening"), "{line}");
        let answered = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            // Only with many, several threads have connections.
            for _ in 0..[8, 90][i % 2] {
                scope.spawn(|| {
                    while let Some(status) = ask(port) {
                        assert_eq!(status, "200");
                        answered.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            std::thread::sleep(Duration::from_millis(100 + i as u64 * 7));
            let id = child.id().to_string();
            assert!(
                Command::new("kill")
                    .args(["-INT", &id])
                    .status()
                    .unwrap()
                    .success()
            );
        });
        let mut out = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(0));
        assert_eq!(out, format!("{}\n", answered.into_inner()));
        Ok(())
    });
}

/// GCC looks at each access to memory.
#[test]
fn gcc_finds_no_place_without_a_lock() {
    let bank = BANK
        .replace("OPEN", "memory(steps)")
        .replace("ROUNDS", "10");
    let folder = scratch("gcc_places");
    let (files, seen) = files(6);
    let sources = [
        ("gcc_service", service(4, 2), None),
        ("gcc_bank", bank, Some("0 at the end\n".to_string())),
        ("gcc_files", files, Some(seen)),
    ];
    let options = options_for_gcc();
    in_parallel(sources.len(), |i| {
        let (name, source, wanted) = &sources[i];
        let Some(program) = made_for_gcc(name, source) else {
            return Ok(());
        };
        for time in 0..times(6) {
            let seed = (time % 2 == 0).then_some(time as u64);
            let place = folder.join(format!("{i} {time}"));
            let variables = [
                ("PLACE", place.to_str().unwrap()),
                ("TSAN_OPTIONS", &options),
            ];
            let outcome = run(&program, 2 + time % 3, seed, &variables);
            match wanted {
                Some(wanted) => assert_eq!(&is_fine(outcome, name)?, wanted),
                None => is_right(outcome, 4, 2)?,
            }
        }
        Ok(())
    });
}
