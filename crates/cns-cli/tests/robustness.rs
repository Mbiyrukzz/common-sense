//! Hostile input must be rejected or run within its limits, never crash.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::rc::Rc;

use cns_bytecode::VerifiedModule;
use cns_ir::NativeLimits;
use cns_syntax::Purpose;
use cns_vm::{
    Answer, Databases, Disk, Done, Exit, FileError, Host, Input, Limits, NoLine, Query, Refused,
    SqlError, Trap, Value, Wants,
};

/// A small deterministic random generator (xorshift), so failures reproduce.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// The files of a program, by where they are: first `main`, then others such as
/// `shop/orders`.
type Files = Vec<(String, String)>;

/// Every program in `tests/conformance`, and the games in `tests/godot`. Those with several files are folders.
fn programs() -> Vec<Files> {
    fn add(files: &mut Files, folder: &Path, prefix: &str) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_stem().unwrap().to_str().unwrap();
            if path.is_dir() {
                add(files, &path, &format!("{prefix}{name}/"));
            } else if path.extension().is_some_and(|ext| ext == "cns") {
                let source = std::fs::read_to_string(&path).unwrap();
                files.push((format!("{prefix}{name}"), source));
            }
        }
    }
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    let entries = |name: &str| std::fs::read_dir(tests.join(name)).unwrap();
    let paths = |name| entries(name).map(|entry| entry.unwrap().path());
    let mut paths: Vec<_> = paths("conformance").chain(paths("godot")).collect();
    paths.retain(|path| path.is_dir() || path.extension().is_some_and(|ext| ext == "cns"));
    paths.sort();
    let read = |path: std::path::PathBuf| {
        let mut files = Files::new();
        if path.is_file() {
            files.push(("main".to_string(), std::fs::read_to_string(path).unwrap()));
        } else if path.join("src").is_dir() {
            add(&mut files, &path.join("src"), "");
        } else {
            add(&mut files, &path, "");
        }
        files.sort_by_key(|(path, _)| (path != "main", path.clone()));
        files
    };
    paths.into_iter().map(read).collect()
}

/// Files that are only in memory. Damaged programs must never get to real ones.
#[derive(Default)]
struct Memory(RefCell<BTreeMap<String, Vec<u8>>>);

impl Disk for Memory {
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, FileError> {
        let files = self.0.borrow();
        let bytes = files.get(path).ok_or(FileError::NotFound)?;
        Ok(bytes.iter().copied().take(max + 1).collect())
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<u64, FileError> {
        self.0.borrow_mut().insert(path.to_string(), bytes.to_vec());
        Ok(bytes.len() as u64)
    }

    fn append(&self, path: &str, added: &[u8]) -> Result<u64, FileError> {
        let mut files = self.0.borrow_mut();
        let bytes = files.entry(path.to_string()).or_default();
        bytes.extend_from_slice(added);
        Ok(bytes.len() as u64)
    }

    fn list(&self, folder: &str) -> Result<Vec<String>, FileError> {
        match folder {
            "." => Ok(self.0.borrow().keys().cloned().collect()),
            _ => Err(FileError::Failed(folder.to_string())),
        }
    }

    fn remove(&self, path: &str) -> Result<bool, FileError> {
        Ok(self.0.borrow_mut().remove(path).is_some())
    }

    fn make_folder(&self, path: &str) -> Result<bool, FileError> {
        Ok(path.len().is_multiple_of(2))
    }
}

/// Has a line now and then, and otherwise lets the program wait.
#[derive(Default)]
struct Typist(Cell<usize>);

impl Input for Typist {
    fn line(&self, max: usize) -> Result<Option<String>, NoLine> {
        self.0.set(self.0.get() + 1);
        match self.0.get() {
            count if count % 3 == 0 => Err(NoLine::Later),
            count if count > 20 => Ok(None),
            count if count > max => Err(NoLine::TooLong),
            count => Ok(Some("?".repeat(count))),
        }
    }

    fn has_news(&self) -> bool {
        true
    }
}

/// Databases that have an answer for everything, whether it makes sense or not. Each word in a
/// query is the name of a column. Now and then, somebody else is using them, also for longer than
/// a program waits. Some calls take a while.
#[derive(Default)]
struct Parrot {
    /// How many databases and transactions the program has.
    open: Cell<usize>,
    asked: Cell<usize>,
    /// The calls that take a while.
    later: RefCell<BTreeMap<u64, Later>>,
}

struct Later {
    has_started: bool,
    result: Result<Done, Refused>,
}

impl Parrot {
    fn count(&self) -> usize {
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        asked
    }

    fn has_opened(&self) {
        self.open.set(self.open.get() + 1);
    }

    /// Lets some calls take a while.
    fn or_later<T>(
        &self,
        result: Result<T, Refused>,
        done: impl Fn(T) -> Done,
        opens: impl Fn(&T) -> bool,
    ) -> Result<T, Refused> {
        let asked = self.count();
        if asked % 5 < 2 {
            let later = Later {
                has_started: !asked.is_multiple_of(4),
                result: result.map(done),
            };
            self.later.borrow_mut().insert(asked as u64, later);
            return Err(Refused::Later(asked as u64));
        }
        if result.as_ref().is_ok_and(opens) {
            self.has_opened();
        }
        result
    }

    fn answer(&self, id: u64, query: &Query, now: i64) -> Result<Answer, Refused> {
        let asked = self.count();
        if asked.is_multiple_of(7) {
            return Err(SqlError::Exists(id.to_string()).into());
        }
        if asked % 16 > 12 {
            return Err(Refused::Busy);
        }
        let text = query.texts.join(" ");
        let words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
        let mut columns: Vec<String> = Vec::new();
        for word in words.filter(|word| !word.is_empty()) {
            if !columns.iter().any(|known| known == word) {
                columns.push(word.to_string());
            }
        }
        let rows = match query.wants {
            Wants::Nothing => 0,
            Wants::AllRows => asked % 4,
            Wants::FirstRow => 1,
        };
        let own = [
            Value::Null,
            Value::Int(now),
            Value::Time(now),
            Value::Bytes(text.bytes().map(|byte| byte ^ 0x80).collect()),
            Value::Text(text),
        ];
        let values = own.iter().chain(query.values).cycle().skip(asked);
        let mut answer = Answer {
            changed: asked as u64,
            columns,
            values: Vec::new(),
            open: None,
            steps: asked as u64 * 10,
        };
        let mut room = query.room;
        for value in values.take(rows * answer.columns.len()) {
            room = room.checked_sub(value.size()).ok_or(Refused::NoRoom)?;
            answer.values.push(value.clone());
        }
        answer.open = asked.is_multiple_of(3).then_some(asked as u64);
        Ok(answer)
    }
}

impl Databases for Parrot {
    fn open(&self, path: Option<&str>, steps: &[&str], _: i64) -> Result<u64, Refused> {
        if path == Some("") {
            return Err(SqlError::Again(steps.concat()).into());
        }
        if self.count().is_multiple_of(5) {
            return Err(Refused::Busy);
        }
        self.or_later(Ok(steps.len() as u64), Done::Opened, |_| true)
    }

    fn connect(&self, url: &str, steps: &[&str], now: i64) -> Result<u64, Refused> {
        self.open(Some(url), steps, now)
    }

    fn ask(&self, id: u64, query: &Query, now: i64) -> Result<Answer, Refused> {
        let answer = self.answer(id, query, now);
        self.or_later(answer, Done::Answered, |answer| answer.open.is_some())
    }

    fn begin(&self, id: u64) -> Result<u64, Refused> {
        if self.count().is_multiple_of(4) {
            return Err(Refused::Busy);
        }
        self.or_later(Ok(id + 1), Done::Opened, |_| true)
    }

    fn commit(&self, id: u64) -> Result<u64, Refused> {
        match self.count() % 5 {
            0 => Err(SqlError::NoAnswer(id.to_string()).into()),
            1 => Err(Refused::Busy),
            _ => self.or_later(Ok(u64::MAX), Done::Committed, |_| false),
        }
    }

    fn fail(&self, _: u64, _: SqlError) {}

    fn count_over(&self) -> u64 {
        // Those who wait look again only sometimes.
        self.asked.get() as u64 / 10
    }

    fn close(&self, _: u64) {
        self.open.set(self.open.get() - 1);
    }

    fn poll(&self) -> Option<(u64, Result<Done, Refused>)> {
        let mut later = self.later.borrow_mut();
        let started = later.iter().rev().find(|(_, later)| later.has_started);
        let id = *started?.0;
        let Later { result, .. } = later.remove(&id)?;
        if let Ok(Done::Opened(_) | Done::Answered(Answer { open: Some(_), .. })) = &result {
            self.has_opened();
        }
        Some((id, result))
    }

    fn give_up(&self, id: u64) -> bool {
        let mut later = self.later.borrow_mut();
        // It can have started just now.
        if id.is_multiple_of(8) {
            later.get_mut(&id).unwrap().has_started = true;
            return false;
        }
        assert!(later.remove(&id).is_some());
        true
    }

    fn forget(&self, id: u64) {
        assert!(self.later.borrow_mut().remove(&id).is_some());
    }
}

/// Runs a program with a clock that is of no use, as nothing may depend on it.
fn run(module: &VerifiedModule, limits: &Limits, out: &mut dyn Write) -> Result<Exit, Trap> {
    // Finds more ways for tasks to get in each other's way than taking turns.
    run_with(module, limits, out, 1)
}

fn run_with(
    module: &VerifiedModule,
    limits: &Limits,
    out: &mut dyn Write,
    seed: u64,
) -> Result<Exit, Trap> {
    let clock = &cns_vm::SimulatedClock::new(i64::MIN);
    let parrot = Rc::new(Parrot::default());
    let host = Host {
        out,
        clock,
        disk: &Memory::default(),
        env: &|name| (name.len() % 2 == 0).then(|| name.to_uppercase()),
        args: &["one".to_string(), String::new()],
        input: &Typist::default(),
        databases: Rc::<Parrot>::clone(&parrot),
        network: &cns_vm::SimulatedNetwork::default(),
        // More can go wrong if the others go on.
        failed: Some(&mut |_| {}),
        seed: Some(seed),
    };
    let result = cns_vm::run(module, limits, host);
    // However a program ends, it leaves none open.
    assert_eq!(parrot.open.get(), 0);
    result
}

fn compile(source: &str) -> Option<cns_bytecode::Module> {
    compile_files(&[("main".to_string(), source.to_string())])
}

fn compile_files(files: &[(String, String)]) -> Option<cns_bytecode::Module> {
    let mut find = |wanted: cns_syntax::Wanted| {
        let found = files.iter().find(|(known, _)| known == wanted.path);
        found.cloned().ok_or(cns_syntax::Missing {
            label: String::new(),
            help: None,
        })
    };
    let is_for_godot = files.iter().any(|(_, text)| text.contains("import godot"));
    let purpose = Purpose {
        is_for_godot,
        ..Purpose::default()
    };
    let (path, start, others) = match is_for_godot {
        true => {
            let others = files.iter().map(|file| (file.0.clone(), file.clone()));
            let nothing = ("(start)".to_string(), "fn main() { }".to_string());
            ("", nothing, others.collect())
        }
        false => ("main", files[0].clone(), Vec::new()),
    };
    let (tree, diags) = cns_syntax::load_with(purpose, path, start, others, &[], &mut find);
    if !diags.is_empty() {
        return None;
    }
    let program = cns_sema::check(&tree).ok()?;
    if is_for_godot {
        // Godot gets what becomes of the C. The bytecode is only for the tests in such a program.
        let limits = NativeLimits {
            memory: 1 << 30,
            tasks: 100,
            has_system: true,
            has_stacks: true,
        };
        let _ = cns_ir::to_c(&program, &tree.sources, limits);
    }
    cns_ir::compile(&program, &tree.sources).ok()
}

fn tight_limits() -> Limits {
    Limits {
        max_calls: 100,
        max_registers: 10_000,
        max_tasks: 20,
        max_string: 1_000,
        max_memory: 100_000,
        budget: Some(1_000),
    }
}

/// Runs `test` on every program, spread over the available cores, and returns
/// the sum of the results. Each program gets its own fixed random seed.
fn for_each_program(
    seed: u64,
    test: impl Fn(&[(String, String)], Random) -> usize + Sync,
) -> usize {
    let programs: Vec<(u64, Files)> = (1..).zip(programs()).collect();
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        let mut sum = 0;
        while let Some((i, files)) =
            programs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        {
            sum += test(files, Random(seed * i));
        }
        sum
    };
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
        threads.into_iter().map(|t| t.join().unwrap()).sum()
    })
}

/// Stops tasks at the moment at which they get an answer from a database, or when there is no
/// memory left for it. `run` checks that no transaction stays open.
#[test]
fn answers_that_nobody_gets_leave_nothing_open() {
    const SOURCE: &str = r#"import std/sql

fn ask(db: sql.Database) -> Result<Int, sql.Error> {
    let change = db.begin()?
    // The answer has the values in it as well.
    let long = "xxxxxxxxxx".replace("x", "a text that takes some room, ")
    let texts: List<String> = change.all(sql"${long}")?
    let more: List<String> = db.all(sql"${long}")?
    return change.commit()
}

fn asks(db: sql.Database) { for i in 0..5 { let _ = ask(db) } }

// Both can get their answer at the same moment.
fn stops(db: sql.Database, count: Int) {
    scope {
        let task = spawn asks(db)
        for i in 0..count { let _ = db.run(sql"something") }
        task.cancel()
    }
}

fn main() {
    for i in 0..10 {
        match sql.memory([]) {
            Ok(db) => { scope { for i in 0..6 { spawn stops(db, i) } } }
            Err(_) => {}
        }
    }
}
"#;
    let module = compile(SOURCE).expect("this is right");
    let module = cns_bytecode::verify(module).unwrap();
    let (mut ended, mut stopped) = (0, 0);
    for seed in 1..=600 {
        let limits = Limits {
            max_memory: seed as usize * 50,
            ..Limits::default()
        };
        match run_with(&module, &limits, &mut std::io::sink(), seed) {
            Ok(_) => ended += 1,
            Err(_) => stopped += 1,
        }
    }
    assert!(ended > 100 && stopped > 100, "{ended} {stopped}");
}

/// Damaged bytecode either fails to decode, fails to verify, or runs safely.
/// The VM panics if it ever meets a value the verifier should have ruled out.
#[test]
fn damaged_bytecode_never_crashes() {
    let ran = for_each_program(0x5eed, |files, mut random| {
        let Some(module) = compile_files(files) else {
            return 0;
        };
        let original = cns_bytecode::encode(&module);
        let mut ran = 0;
        for _ in 0..4_000 {
            let mut bytes = original.clone();
            for _ in 0..=random.below(3) {
                let at = random.below(bytes.len());
                bytes[at] = match random.below(3) {
                    0 => random.next() as u8,
                    1 => bytes[at].wrapping_add(1),
                    _ => bytes[at].wrapping_sub(1),
                };
            }
            if let Ok(module) = cns_bytecode::decode(&bytes)
                && let Ok(module) = cns_bytecode::verify(module)
            {
                ran += 1;
                let _ = run(&module, &tight_limits(), &mut std::io::sink());
            }
        }
        ran
    });
    // Guards against the test quietly checking nothing.
    assert!(
        ran > 1_000,
        "only {ran} damaged modules got as far as running"
    );
}

/// Whatever the compiler accepts, the verifier must accept as well.
#[test]
fn damaged_source_never_crashes() {
    let compiled = for_each_program(0xc0de, |files, mut random| {
        let originals = files.iter().map(|(_, source)| source.chars().collect());
        let originals: Vec<Vec<char>> = originals.collect();
        let mut compiled = 0;
        for _ in 0..1_500 {
            let damaged = random.below(originals.len());
            let mut chars = originals[damaged].clone();
            for _ in 0..=random.below(3) {
                let from = random.below(chars.len());
                let to = random.below(chars.len());
                match random.below(3) {
                    0 => chars[to] = chars[from],
                    1 => drop(chars.remove(to)),
                    _ => {
                        let end = (from + random.below(20)).min(chars.len());
                        let piece = chars[from..end].to_vec();
                        chars.splice(to..to, piece);
                    }
                }
            }
            let mut files = files.to_vec();
            files[damaged].1 = chars.into_iter().collect();
            if let Some(module) = compile_files(&files) {
                compiled += 1;
                let module = cns_bytecode::verify(module)
                    .unwrap_or_else(|e| panic!("compiler produced bad code: {e}\n{files:?}"));
                let _ = run(&module, &tight_limits(), &mut std::io::sink());
            }
        }
        compiled
    });
    assert!(
        compiled > 1_000,
        "only {compiled} damaged programs compiled"
    );
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let n = 100_000;
    let wrap = |body: String| format!("fn main() {{\n{body}\n}}");
    for source in [
        wrap(format!("print({}1{})", "(".repeat(n), ")".repeat(n))),
        wrap(format!("print({}1)", "- ".repeat(n))),
        wrap(format!("print(1{})", " + 1".repeat(n))),
        wrap(format!("{}{}", "if true {".repeat(n), "}".repeat(n))),
        wrap(format!("{}{}", "scope {".repeat(n), "}".repeat(n))),
        wrap(format!("let a = {}f()", "spawn ".repeat(n))),
        wrap(format!("print({}1{})", "\"${".repeat(n), "}\"".repeat(n))),
        wrap(format!("let a = {}{}", "[".repeat(n), "]".repeat(n))),
        wrap(format!("let a = {}1{}", "[1: ".repeat(n), "]".repeat(n))),
        wrap(format!("a{} = 1", "[0]".repeat(n))),
        wrap(format!("print({}0{})", "a[".repeat(n), "]".repeat(n))),
        wrap(format!(
            "if let A = a {{ }}{}",
            " else if let A = a { }".repeat(n)
        )),
        wrap(format!(
            "let a = if b {{ 1 }}{} else {{ 1 }}",
            " else if b { 1 }".repeat(n)
        )),
        wrap(format!(
            "let a = {}1{}",
            "if b { 1 } else { ".repeat(n),
            " }".repeat(n)
        )),
        wrap(format!("let a = {}b", "if ".repeat(n))),
    ] {
        let (_, diags) = cns_syntax::parse(&source);
        assert!(!diags.is_empty());
    }
}

#[test]
fn code_at_the_nesting_limits_compiles() {
    let sum = format!("fn main() {{ print(1{}) }}", " + 1".repeat(248));
    assert!(compile(&sum).is_some());
    let nested = (0..45).fold("1".to_string(), |n, _| format!("to_int(to_float({n}))"));
    assert!(compile(&format!("fn main() {{ print({nested}) }}")).is_some());
    // Blocks inside expressions: each level holds the tallest allowed sum.
    let blocks = (0..24).fold("let y = 1".to_string(), |inner, _| {
        format!("let x = match E.A {{ A => {{ {inner}; return }}, B => 1 }}")
    });
    assert!(compile(&format!("enum E {{ A, B }} fn main() {{ {blocks} }}")).is_some());
    // One behind the other is not deep.
    let long = " else if a { print(2) }".repeat(20_000);
    let source = format!("fn main() {{ let a = false; if a {{ print(1) }}{long} }}");
    assert!(compile(&source).is_some());
    let values = (0..90).fold("1".to_string(), |inner, _| {
        format!("if a {{ {inner} }} else {{ 2 }}")
    });
    assert!(compile(&format!("fn main() {{ let a = true; print({values}) }}")).is_some());
    let index = (0..90).fold("0".to_string(), |at, _| format!("a[{at}]"));
    let source = format!("fn main() {{ var a = [0]; {index} = 1; a[{index}] += {index} }}");
    assert!(compile(&source).is_some());
    let items = "1, ".repeat(20_000);
    assert!(compile(&format!("fn main() {{ let a = [{items}] }}")).is_some());
    let arms = "else if false { }".repeat(5_000);
    assert!(compile(&format!("fn main() {{ if true {{ }} {arms} }}")).is_some());
}

#[test]
fn oversized_functions_are_an_error() {
    let vars: String = (0..5_000).map(|i| format!("let v{i} = {i}\n")).collect();
    let source = format!("fn main() {{\n{vars}\n}}");
    let (tree, _) = cns_syntax::parse(&source);
    let program = cns_sema::check(&tree).unwrap();
    let error = cns_ir::compile(&program, &tree.sources).unwrap_err();
    assert_eq!(error[0].code, "E0401");
}

#[test]
fn oversized_structs_are_an_error() {
    // Doubling at every level: 2^40 values if it were ever laid out.
    let mut doubling = "struct S0 { a: Int }\n".to_string();
    let mut chain = doubling.clone();
    for i in 1..=40 {
        doubling += &format!("struct S{i} {{ a: S{0}, b: S{0} }}\n", i - 1);
    }
    // Outermost first, so that measuring one has to go through all the others.
    for i in (1..=5_000).rev() {
        chain = format!("struct S{i} {{ a: S{} }}\n", i - 1) + &chain;
    }
    // The last one closes a circle through all the others.
    let circle = chain.replace("struct S0 { a: Int }", "struct S0 { a: S5000 }");
    let mut options = "struct S0 { a: Int }\n".to_string();
    for i in 1..=5_000 {
        options += &format!("enum S{i} {{ A(Option<S{0}>), B(S{0}) }}\n", i - 1);
    }
    for source in [doubling, chain, circle, options] {
        let (tree, diags) = cns_syntax::parse(&(source + "fn main() { }"));
        assert!(diags.is_empty());
        let errors = cns_sema::check(&tree).unwrap_err();
        assert!(errors.iter().all(|e| e.code == "E0318"));
    }
}

#[test]
fn types_that_grow_in_code_are_an_error() {
    for around in ["Some(_)", "[_]", "[1: _]", "Some([_])"] {
        let lets: String = (1..5_000)
            .map(|i| {
                format!(
                    "let v{i} = {}\n",
                    around.replace('_', &format!("v{}", i - 1))
                )
            })
            .collect();
        let source = format!("fn main() {{\nlet v0 = 1\n{lets}\n}}");
        let (tree, diags) = cns_syntax::parse(&source);
        assert!(diags.is_empty());
        let errors = cns_sema::check(&tree).unwrap_err();
        assert!(errors.iter().all(|e| e.code == "E0318"));
    }
}

#[test]
fn endless_versions_are_an_error() {
    let many = |body: &str| {
        let names: Vec<String> = (0..16).map(|i| format!("T{i}")).collect();
        let params: Vec<String> = (0..16).map(|i| format!("p{i}: T{i}")).collect();
        let args = |order: &[usize]| {
            let args: Vec<String> = order.iter().map(|i| format!("p{i}")).collect();
            args.join(", ")
        };
        let turned: Vec<usize> = (1..16).chain([0]).collect();
        let swapped: Vec<usize> = [1, 0].into_iter().chain(2..16).collect();
        format!(
            "fn f<{}>({}) {{ {body} f({}) f({}) }} fn main() {{ f({}true) }}",
            names.join(", "),
            params.join(", "),
            args(&turned),
            args(&swapped),
            "1, ".repeat(8) + &"true, ".repeat(7),
        )
        .replace(") f(", ")\n f(")
    };
    let cases = [
        // Each call needs a larger type than the one before.
        (
            "fn f<T>(x: T) { f([copy(x)]) } fn main() { f(1) }".to_string(),
            "E0318",
        ),
        (
            "fn f<T>(x: T) { f(Some(copy(x)))\n f([copy(x)]) } fn main() { f(1) }".to_string(),
            "E0318",
        ),
        (
            "fn f<T>(x: T) { g([copy(x)]) } fn g<T>(x: T) { f(x) } fn main() { f(1) }".to_string(),
            "E0318",
        ),
        (
            "struct P<T> { a: T, b: T } fn f<T>(x: T) { f(P { a: copy(x), b: copy(x) }) }
             fn main() { f(1) }"
                .to_string(),
            "E0318",
        ),
        (
            "struct N<T> { a: List<N<List<T>>>, b: List<N<Option<T>>>, c: T }
             fn main() { let x: List<N<Int>> = [] }"
                .to_string(),
            "E0318",
        ),
        (
            "struct N<T: Text> { v: T
                 fn to_string(self) -> String { return \"${N { v: copy(self) }}\" } }
             fn main() { print(N { v: 1 }) }"
                .to_string(),
            "E0318",
        ),
        (
            "trait Go { fn go(self) }
             struct A<T: Go>: Go { v: T
                 fn go(self) { A { v: copy(self) }.go() } }
             struct Z: Go { x: Int
                 fn go(self) { } }
             fn main() { A { v: Z { x: 1 } }.go() }"
                .to_string(),
            "E0318",
        ),
        (
            "trait Go { fn go(self) { A { v: copy(self) }.go() } }
             struct A<T: Go>: Go { v: T }
             struct Z: Go { x: Int }
             fn main() { Z { x: 1 }.go() }"
                .to_string(),
            "E0318",
        ),
        (
            "fn one() -> Int { return 1 }
             fn f<T>(x: take T) { f([x]) }
             fn main() { scope { f(spawn one()) } }"
                .to_string(),
            "E0318",
        ),
        // Few types, but very many ways to combine them.
        (many(""), "E0336"),
        // Fewer versions, but long ones.
        (many(&"print(1)\n".repeat(2_000)), "E0336"),
    ];
    for (source, code) in cases {
        let (tree, diags) = cns_syntax::parse(&source);
        assert!(diags.is_empty(), "{source}");
        let errors = cns_sema::check(&tree).unwrap_err();
        assert!(
            errors.iter().all(|e| e.code == code),
            "{source}: {errors:?}"
        );
        assert!(errors.len() < 10, "{source}");
    }
}

#[test]
fn traits_can_only_require_so_many_others() {
    let chain = |count: usize| {
        let traits: Vec<String> = (0..count)
            .map(|i| format!("trait T{i}: T{} {{ }}\n", i + 1))
            .collect();
        let last = format!("trait T{count} {{ fn go(self) -> Int {{ return 5 }} }}\n");
        let rest = "struct A: T0 { x: Int }
                    fn go<T: T0>(x: T) -> Int { return x.go() }
                    fn main() { print(go(A { x: 1 })) }";
        traits.concat() + &last + rest
    };
    let module = compile(&chain(100)).unwrap();
    let module = cns_bytecode::verify(module).unwrap();
    let mut out = Vec::new();
    run(&module, &Limits::default(), &mut out).unwrap();
    assert_eq!(out, b"5\n");

    let (tree, diags) = cns_syntax::parse(&chain(5_000));
    assert!(diags.is_empty());
    let errors = cns_sema::check(&tree).unwrap_err();
    assert!(errors[0].code == "E0318" && errors.len() < 10, "{errors:?}");
}

#[test]
fn very_many_modules_are_no_problem() {
    // Each one imports the next, and the last one the first.
    let count = 20_000;
    let mut find = |wanted: cns_syntax::Wanted| {
        let path = wanted.path;
        let i: usize = path[1..].parse().unwrap();
        let next = if i == count { 1 } else { i + 1 };
        let value = if i == count {
            "1".to_string()
        } else {
            format!("m{next}.f()")
        };
        let text = format!("import m{next}\npub fn f() -> Int {{ return {value} }}");
        Ok((path.to_string(), text))
    };
    let main = "import m1\nfn main() { print(m1.f()) }".to_string();
    let (tree, diags) = cns_syntax::load(
        "main",
        ("main".to_string(), main),
        Vec::new(),
        &[],
        &mut find,
    );
    assert!(diags.is_empty());
    let program = cns_sema::check(&tree).unwrap();
    let module = cns_ir::compile(&program, &tree.sources).unwrap();
    let module = cns_bytecode::verify(module).unwrap();
    let mut out = Vec::new();
    let limits = Limits {
        max_calls: count + 10,
        ..Limits::default()
    };
    run(&module, &limits, &mut out).unwrap();
    assert_eq!(out, b"1\n");
}

#[test]
fn deeply_nested_matches_are_an_error_not_a_crash() {
    let sum = " + 1".repeat(200);
    for depth in [30, 1_000, 50_000] {
        let open = format!("print(1{sum} + match E.A {{ A => {{ ").repeat(depth);
        let source = format!("enum E {{ A }} fn main() {{ {open}");
        let (_, diags) = cns_syntax::parse(&source);
        assert!(!diags.is_empty());
    }
}

/// Many elements can share one long string, so the memory does not limit how
/// long it takes to compare them.
#[test]
fn sorting_uses_up_the_budget() {
    let source = "fn main() {
        var numbers: List<Int> = []
        for i in 0..10_000 { numbers.push(i) }
        numbers.sort()
        print(numbers[0])
    }";
    let module = cns_bytecode::verify(compile(source).unwrap()).unwrap();
    let run = |budget| {
        let limits = Limits {
            budget: Some(budget),
            ..Limits::default()
        };
        let result = run(&module, &limits, &mut std::io::sink());
        result.map_err(|trap| trap.kind.code())
    };
    // The loop takes 10,000 of it.
    assert_eq!(run(50_000), Err("R0006"));
    assert_eq!(run(200_000), Ok(Exit::default()));
}

/// Runs `body` with a list of 10,000 numbers and too little memory to copy it.
fn run_without_room_for_a_copy(body: &str) -> Result<Exit, String> {
    let source = format!(
        "struct Box {{ items: List<Int>, label: String }}
         struct Node {{ value: Int, kids: List<Node> }}
         fn make() -> List<Int> {{
             var xs: List<Int> = []
             for i in 0..10_000 {{ xs.push(i) }}
             return xs
         }}
         fn add(xs: mut List<Int>) {{ xs.push(1) }}
         fn count(xs: List<Int>) -> Int {{ return xs.len() }}
         fn grow(xs: take List<Int>) -> List<Int> {{ var ys = xs; ys.push(1); return ys }}
         fn fill(b: mut Box) {{ b.items.push(1); add(mut b.items) }}
         fn wrap(xs: take List<Int>) -> Option<List<Int>> {{ return Some(xs) }}
         fn fail(xs: take List<Int>) -> Result<Int, List<Int>> {{ return Err(xs) }}
         fn pass(xs: take List<Int>) -> Result<Int, List<Int>> {{ return Ok(fail(xs)? + 1) }}
         fn unwrap(xs: take List<Int>) -> Option<Int> {{
             var ys = wrap(xs)?
             ys.push(1)
             return Some(ys.len())
         }}
         fn main() {{ {body} }}"
    );
    let module = compile(&source).unwrap_or_else(|| panic!("does not compile: {body}"));
    let module = cns_bytecode::verify(module).unwrap();
    // The list has room for 16,384 values of 8 bytes: 131 kB. Copying the
    // 10,000 in use takes another 80 kB.
    let limits = Limits {
        max_memory: 190_000,
        ..Limits::default()
    };
    let result = run(&module, &limits, &mut std::io::sink());
    result.map_err(|trap| trap.kind.code().to_string())
}

/// Lists are shared until they change, so a reference that is left behind
/// somewhere would not give wrong results, only make programs slow.
#[test]
fn changing_a_list_does_not_copy_it() {
    let copied = run_without_room_for_a_copy("let a = make(); var b = copy(a); b.push(1)");
    assert_eq!(copied, Err("R0010".to_string()), "the test is of no use");

    for body in [
        "var a = make(); a.push(1); a[0] = 2; a[1] += 1; a.insert(0, 1); a.remove(0); a.pop()",
        "var a = make(); a.sort(); a.push(1); var b = [a]; b[0].sort(); b[0].push(1)",
        "var a = make(); var b = a; b.push(1); a = b; a.push(1)",
        "var a = make(); add(mut a); a.push(count(a)); add(mut a)",
        "var a = make(); a = grow(a); a = grow(a)",
        "var a = make(); var b = Box { items: a, label: \"\" }; fill(mut b); a = b.items; a.push(1)",
        "var a = [make()]; a[0].push(1); a[0][5] = 1; a[0][6] += 1; add(mut a[0]); a[0].push(a[0][1])",
        "var a = [make()]; a[0].push(count(a[0])); print(a[0][3]); a[0].push(a[0].len()); a[0].push(1)",
        "var a = [make()]; if a[0][3] > 1 && a[0].len() > 1 { a[0].push(1) }",
        "var a = [make()]; while a[0].len() < 10_010 { a[0].push(1) }",
        "var a = [make()]; var b = a.remove(0); b.push(1); a.push(b); a[0].push(1)",
        "var a = [Box { items: make(), label: \"\" }]; a[0].items.push(1); fill(mut a[0]); a[0].items[1] = 2",
        "var a = [\"k\": make()]; a[\"k\"].push(1); a[\"k\"][0] = 1; add(mut a[\"k\"])",
        "var a = Node { value: 1, kids: [] }; for i in 0..5_000 { a.kids.push(Node { value: i, kids: [] }) }
         a.kids[7].kids.push(Node { value: 1, kids: [] }); a.kids[7].kids[0].value = 2",
        "var a = make(); for x in a { if x > 5 { break } }
         a.push(1)",
        "var a = make(); for i, x in a { if x == i { continue } }
         a.push(1)",
        "var a = [make()]; for x in a { print(x.len()) }
         a[0].push(1)",
        "var a = [make()]; for x in a[0] { if x > 5 { break } }
         a[0].push(1)",
        "var a = [\"k\": make()]; for k, v in a { print(v.len()) }
         a[\"k\"].push(1)",
        "var a = wrap(make()); match a { Some(x) => { var b = x; b.push(1) }, None => { } }",
        "var a = match wrap(make()) { Some(x) => x, None => [] }; a.push(1)",
        "match pass(make()) { Ok(_) => { }, Err(e) => { var b = e; b.push(1) } }",
        "let _ = unwrap(make())",
        "var a = [make()]; match a.get(0) { Some(x) => print(x.len()), None => { } }
         a[0].push(1)",
        "var a = [make()]; match a.pop() { Some(x) => { var b = x; b.push(1) }, None => { } }",
        "var a = [wrap(make())]; match a[0] { Some(x) => print(x.len()), None => { } }
         match a.remove(0) { Some(x) => { var b = x; b.push(1) }, None => { } }",
        "var a = make(); let n = count(a) + a.len(); a.push(n); print(\"${a.len()} ${count(a)}\"); a.push(1)",
        "for i in 0..20 { var a = make(); a.push(i) }",
        "for i in 0..20 { var a = make(); a.push(i); if i < 10 { continue }\n if i > 15 { break } }",
        "for i in 0..9 { let a = make(); let b = [a]; for x in b { let c = x.len(); if c > 1 { break } } }",
        "var i = 0\n while i < 9 { i += 1; if true { let a = make(); print(a.len()) }\n let b = make(); print(b.len()) }",
        "var a = make(); if a.len() > 1 { let b = copy(a); print(b.len()) }\n a.push(1)",
        "for i in 0..9 { match wrap(make()) { Some(x) => { let y = x; if y.len() > i { continue } }, None => { } } }",
    ] {
        assert_eq!(
            run_without_room_for_a_copy(body),
            Ok(Exit::default()),
            "{body}"
        );
    }
}
