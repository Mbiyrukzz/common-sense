//! Programs as tools: their arguments, their exit code, and what they read from whoever started them. All of
//! it is the same with `cns run` and in a native program.

use std::io::Write;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;

use native::{build_watched, cns, scratch, text};

/// The exit code, stdout and stderr.
type Ended = (i32, String, String);

/// A program that `cns` runs, the native one, and the same such that it finds mistakes with memory.
struct Tool {
    source: PathBuf,
    native: PathBuf,
    watched: PathBuf,
}

impl Tool {
    fn new(name: &str, source: &str) -> Tool {
        let dir = scratch(name);
        let path = dir.join("tool.cns");
        std::fs::write(&path, source).unwrap();
        let (native, watched) = (dir.join("tool"), dir.join("watched"));
        let (from, to) = (path.to_str().unwrap(), native.to_str().unwrap());
        for args in [
            &["build", "--native", from, "-o", to][..],
            &["build", from, "--c", dir.to_str().unwrap()],
        ] {
            let built = cns(args);
            assert!(built.status.success(), "{}", text(&built.stderr));
        }
        build_watched(&dir, &watched).unwrap();
        Tool {
            source: path,
            native,
            watched,
        }
    }

    /// The ways to start it with these arguments.
    fn all(&self, args: &[&str]) -> [Command; 3] {
        let mut run = Command::new(env!("CARGO_BIN_EXE_cns"));
        run.arg("run").arg(&self.source).arg("--");
        let mut all = [run, Command::new(&self.native), Command::new(&self.watched)];
        all.iter_mut().for_each(|command| {
            command.args(args);
        });
        all
    }

    /// What it does if somebody types this. All ways have to do the same.
    fn run(&self, args: &[&str], typed: &[Typed]) -> Ended {
        let [first, native, watched] = self.all(args).map(|command| run(command, typed));
        assert_eq!(native, first, "{args:?}");
        assert_eq!(watched, first, "{args:?}");
        first
    }
}

enum Typed<'a> {
    Text(&'a [u8]),
    /// Nothing for so many milliseconds.
    Pause(u64),
}

use Typed::{Pause, Text};

fn run(mut command: Command, typed: &[Typed]) -> Ended {
    let pipes = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = pipes.stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            for typed in typed {
                match typed {
                    Pause(time) => sleep(Duration::from_millis(*time)),
                    // The program can be over before it has read everything.
                    Text(text) => stdin.write_all(text).unwrap_or(()),
                }
            }
        });
        let output = child.wait_with_output().unwrap();
        let code = output.status.code().unwrap();
        (code, text(&output.stdout), text(&output.stderr))
    })
}

fn ended(code: i32, out: &str, err: &str) -> Ended {
    (code, out.to_string(), err.to_string())
}

const ARGUMENTS: &str = r#"
enum Problem {
    Usage
    NoNumber(String)

    fn to_string(self) -> String {
        return match self {
            Usage => "say how it ends"
            NoNumber(text) => "`${text}`\nis no number"
        }
    }
}

fn main() -> Result<Int, Problem> {
    let args = Env.args()
    for arg in args { print("<${arg}>") }
    if args.len() == 0 { return Err(Problem.Usage) }
    return Ok(number(args[0])?)
}

fn number(text: String) -> Result<Int, Problem> {
    return match text.parse_int() { Some(number) => Ok(number), None => Err(Problem.NoNumber(text)) }
}

test "nobody gives arguments to a test" {
    match main() {
        Ok(_) => assert(false)
        Err(problem) => assert("${problem}" == "say how it ends")
    }
}
"#;

#[test]
fn arguments_and_exit_codes() {
    let tool = Tool::new("arguments", ARGUMENTS);
    assert_eq!(tool.run(&[], &[]), ended(1, "", "error: say how it ends\n"));
    assert_eq!(tool.run(&["0"], &[]), ended(0, "<0>\n", ""));
    assert_eq!(tool.run(&["255"], &[]), ended(255, "<255>\n", ""));
    // Whatever is there belongs to the program, also what looks like an option.
    assert_eq!(
        tool.run(&["7", "--seed", "--", "", "zwei Wörter", "-h"], &[]),
        ended(7, "<7>\n<--seed>\n<-->\n<>\n<zwei Wörter>\n<-h>\n", "")
    );
    assert_eq!(
        tool.run(&["x"], &[]),
        ended(1, "<x>\n", "error: `x`\nis no number\n")
    );
    // The system would only take the last 8 bits, and 256 would be a success.
    for code in ["256", "-1"] {
        let why = format!("[R0025] Stopped: an exit code is a number from 0 to 255, not {code}\n");
        let out = format!("<{code}>\n");
        assert_eq!(tool.run(&[code], &[]), ended(3, &out, &why));
    }

    let path = tool.source.to_str().unwrap();
    let output = cns(&["test", path]);
    assert!(output.status.success(), "{}", text(&output.stdout));
    // The other way to write it does not work, but says how to do it.
    let output = cns(&["run", path, "7"]);
    let why = "error: only one file can be given; what the program gets comes after `--`\n";
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stderr), why);
}

#[test]
#[cfg(unix)]
fn arguments_that_are_not_text() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let tool = Tool::new("bytes", ARGUMENTS);
    for mut command in tool.all(&["1"]) {
        command.arg(OsStr::from_bytes(b"a\xffb")).arg("2");
        let wanted = ended(1, "<1>\n<a\u{fffd}b>\n<2>\n", "");
        assert_eq!(run(command, &[]), wanted);
    }
}

/// Seeds find those that end with an error, or with another exit code than 0.
#[test]
fn seeds_look_at_how_a_program_ends() {
    let source = r#"
fn main() -> Result<Int, String> {
    let found: Channel<Int> = Channel.new(2)
    scope { for i in 0..2 { spawn find(i, found) } }
    let first = match found.receive() { Some(i) => i, None => 0 }
    if first == 0 { return Ok(0) }
    print("first: ${first}")
    if Env.args().len() == 1 { return Ok(first + 4) }
    return Err("the wrong one was first")
}

fn find(i: Int, found: Channel<Int>) { found.send(i) }
"#;
    let path = scratch("seeds").join("main.cns");
    std::fs::write(&path, source).unwrap();
    let path = path.to_str().unwrap();
    for (args, code, why) in [
        (&["--"][..], 1, "error: the wrong one was first\n"),
        (&["--", "code"], 5, ""),
    ] {
        let output = cns(&[&["run", path, "--seeds", "100"], args].concat());
        let (out, err) = (text(&output.stdout), text(&output.stderr));
        assert_eq!(output.status.code(), Some(code), "{out}{err}");
        assert_eq!(out, "first: 1\n");
        let seed = err.strip_prefix(why).unwrap();
        let seed = seed.split("--seed ").nth(1).unwrap().trim();
        let again = cns(&[&["run", path, "--seed", seed], args].concat());
        assert_eq!(
            (again.status.code(), text(&again.stderr)),
            (Some(code), why.into())
        );
    }
    let output = cns(&["run", path]);
    assert_eq!(output.status.code(), Some(0));
}

const LINES: &str = r#"
fn main() {
    var count = 0
    while true {
        match Input.line() {
            Some(line) => {
                count += 1
                print("${count}: <${line}>")
            }
            None => break
        }
    }
    // It stays like that.
    match Input.line() { Some(_) => print("more"), None => print("over") }
}
"#;

#[test]
fn lines() {
    let tool = Tool::new("lines", LINES);
    for (typed, wanted) in [
        (&b""[..], "over\n"),
        (b"\n", "1: <>\nover\n"),
        (b"one\r\n\r\ntwo", "1: <one>\n2: <>\n3: <two>\nover\n"),
        (b"a\xffb \xc3\xbc\n", "1: <a\u{fffd}b ü>\nover\n"),
    ] {
        assert_eq!(tool.run(&[], &[Text(typed)]), ended(0, wanted, ""));
    }
    let typed = [
        Text(b"on"),
        Pause(50),
        Text(b"e\nt"),
        Pause(50),
        Text(b"wo\n"),
    ];
    let wanted = "1: <one>\n2: <two>\nover\n";
    assert_eq!(tool.run(&[], &typed), ended(0, wanted, ""));
    // Without any input at all.
    for mut command in tool.all(&[]) {
        let output = command.stdin(Stdio::null()).output().unwrap();
        assert_eq!(text(&output.stdout), "over\n");
    }
    // In a simulated run, nobody types anything.
    let path = tool.source.to_str().unwrap();
    for options in [&["--seed", "1"][..], &["--now", "2026-12-24T09:30:00Z"]] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
        command.args(["run", path]).args(options);
        assert_eq!(run(command, &[Text(b"one\n")]), ended(0, "over\n", ""));
    }
}

/// Reading many lines does not take long, and a line that never ends does not take all memory.
#[test]
fn large_input() {
    let tool = Tool::new(
        "large",
        r#"
fn main() {
    var count = 0
    var length = 0
    while true {
        match Input.line() {
            Some(line) => {
                count += 1
                length += line.len()
            }
            None => break
        }
    }
    print("${count} ${length}")
}
"#,
    );
    let many: String = (0..300_000).map(|i| format!("{i}\n")).collect();
    let length = many.len() - 300_000;
    let wanted = format!("300000 {length}\n");
    assert_eq!(
        tool.run(&[], &[Text(many.as_bytes())]),
        ended(0, &wanted, "")
    );
    let endless = vec![b'x'; 80 << 20];
    let (code, out, err) = tool.run(&[], &[Text(&endless)]);
    assert_eq!((code, out.as_str()), (3, ""));
    assert!(
        err.starts_with("[R0005] Stopped: string is too long\n  in main "),
        "{err}"
    );
}

/// While one task waits for a line, the others go on. Each line goes to one of those that wait, in
/// their order, and one that is cancelled takes none away. With several cores, the next task could
/// ask or print first, so there is some time between them.
#[test]
fn tasks_that_wait_for_lines() {
    let tool = Tool::new(
        "tasks",
        r#"
fn read(name: String) {
    match Input.line() {
        Some(line) => print("${name}: ${line}")
        None => print("${name}: nothing")
    }
}

fn tick() {
    for i in 0..3 {
        sleep(Duration.milliseconds(20))
        print("tick ${i}")
    }
}

fn main() {
    scope {
        let first = spawn read("first")
        for name in ["second", "third", "fourth"] {
            spawn read(name)
            sleep(Duration.milliseconds(50))
        }
        spawn tick()
        sleep(Duration.milliseconds(100))
        first.cancel()
        print("cancelled")
    }
    Input.line()
    print("last")
}
"#,
    );
    let typed = [
        Pause(800),
        Text(b"a\n"),
        Pause(50),
        Text(b"b\n"),
        Pause(50),
        Text(b"c\nd\n"),
    ];
    let wanted = "tick 0\ntick 1\ntick 2\ncancelled\nsecond: a\nthird: b\nfourth: c\nlast\n";
    assert_eq!(tool.run(&[], &typed), ended(0, wanted, ""));
}

/// The input, the network and a database can all have something new for a program.
#[test]
fn input_next_to_a_service() {
    let tool = Tool::new(
        "service",
        r#"
import std/http
import std/sql

struct Notes: http.Service {
    db: sql.Database

    fn answer(self, request: http.Request) -> http.Response {
        let count: Result<Option<Int>, sql.Error> = self.db.first(sql"select count(*) from notes")
        return match count { Ok(_) => http.text(200, "fine"), Err(error) => http.text(500, "${error}") }
    }
}

fn serve(port: Int, db: sql.Database) {
    match http.serve(port, Notes { db: db }) { Ok(_) => {}, Err(why) => print(why) }
}

fn add(db: sql.Database, line: String) -> Result<Int, String> {
    return match db.run(sql"insert into notes values (${line})") { Ok(n) => Ok(n), Err(error) => Err("${error}") }
}

fn main() -> Result<Int, String> {
    let port = match Env.args()[0].parse_int() { Some(port) => port, None => return Err("no port") }
    let db = match sql.memory([sql"create table notes (text text not null) strict"]) {
        Ok(db) => db
        Err(error) => return Err("${error}")
    }
    scope {
        let service = spawn serve(port, db)
        while true {
            let line = match Input.line() { Some(line) => line, None => break }
            add(db, line)?
            match http.get("http://localhost:${port}/") {
                Ok(response) => print("${line}: ${response.body}")
                Err(error) => print("${error}")
            }
        }
        service.cancel()
    }
    return Ok(4)
}
"#,
    );
    for command in tool.all(&[]) {
        let port = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut command = command;
        command.arg(port.local_addr().unwrap().port().to_string());
        drop(port);
        let typed = [Pause(300), Text(b"one\n"), Pause(50), Text(b"two\n")];
        let (code, out, err) = run(command, &typed);
        assert!(out.ends_with("one: fine\ntwo: fine\n"), "{out}{err}");
        assert_eq!(code, 4, "{err}");
    }
}
