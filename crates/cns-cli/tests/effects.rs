//! Checks which effects the compiler finds, against what the finished code does,
//! and what `cns effects` shows.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cns_bytecode::{Effect, Native};
use cns_sema::effects::Reached;
use cns_sema::hir;
use cns_syntax::{Diagnostic, STD, Span};

use common::{Compiled, JOBS, REPORT, Random, SHOP, cns, finished, folder, follow, needs};

/// The files of a program by their path as in an import. It starts at `main`.
type Texts = BTreeMap<String, String>;

fn compile(texts: &Texts) -> Result<Compiled, Vec<Diagnostic>> {
    common::compile(&[], &|_, path| texts.get(path).cloned())
}

fn single(source: &str) -> Texts {
    Texts::from([("main".to_string(), source.to_string())])
}

fn compiled(source: &str) -> Compiled {
    compile(&single(source)).unwrap_or_else(|diags| panic!("{diags:?}\n{source}"))
}

/// What was compared, so that a test can tell whether that was enough.
#[derive(Debug, Default)]
struct Seen {
    with: usize,
    without: usize,
    /// Ways through a function that only calls a method of an open type.
    chosen: usize,
    longest: usize,
    /// Programs that use the standard library.
    with_std: usize,
    /// Types of functions that are values.
    values: usize,
}

/// Compares the effects of functions as they are written with the finished code.
fn compare(compiled: &Compiled, effect: Effect, seen: &mut Seen) -> Result<(), String> {
    let (effects, finished) = (&compiled.checked.effects, finished(compiled, effect));
    let with_std = compiled.tree.modules.iter().any(|m| m.package == STD);
    seen.with_std += usize::from(with_std);
    for (i, func) in compiled.checked.funcs.iter().enumerate() {
        seen.values += usize::from(finished[i].chooses);
        let origin = finished[i].origin;
        if finished[i].chooses || effects.funcs[origin].in_std.is_some() {
            continue;
        }
        let found = effects.of(origin).any(|found| found == effect);
        let name = &func.name;
        if func.is_instance {
            // It can do more than what is written in it, with the types it got.
            if found && finished[i].length.is_none() {
                return Err(format!("`{name}` does not have the effect {effect}"));
            }
            continue;
        }
        if found != finished[i].length.is_some() {
            return Err(format!("does `{name}` have {effect}? found: {found}"));
        }
        let Some(way) = effects.way(origin, effect) else {
            seen.without += 1;
            continue;
        };
        seen.with += 1;
        seen.longest = seen.longest.max(way.steps.len());
        let is_open = |&(func, _): &(usize, Span)| effects.of(func).next().is_none();
        seen.chosen += usize::from(way.steps.iter().any(is_open));
        // What the standard library does inside does not make a way longer.
        if !with_std && Some(way.steps.len()) != finished[i].length {
            return Err(format!("there is a shorter way from `{name}`"));
        }
        follow(compiled, &finished, vec![i], &way).map_err(|e| format!("from `{name}`: {e}"))?;
    }
    Ok(())
}

/// All programs in `tests/conformance` and `examples` that have no packages.
fn programs() -> Vec<(PathBuf, Texts)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut all = Vec::new();
    for folder in ["tests/conformance", "examples"] {
        for entry in std::fs::read_dir(root.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            let read = |path: &Path| std::fs::read_to_string(path).unwrap();
            let mut texts = Texts::new();
            if path.is_dir() {
                let src = match path.join("src").is_dir() {
                    true => path.join("src"),
                    false => path.clone(),
                };
                let mut folders = vec![src.clone()];
                while let Some(folder) = folders.pop() {
                    for entry in std::fs::read_dir(folder).unwrap() {
                        let file = entry.unwrap().path();
                        if file.is_dir() {
                            folders.push(file);
                        } else if file.extension().is_some_and(|e| e == "cns") {
                            let name = file.strip_prefix(&src).unwrap().with_extension("");
                            texts.insert(name.to_str().unwrap().to_string(), read(&file));
                        }
                    }
                }
            } else if path.extension().is_some_and(|e| e == "cns") {
                texts.insert("main".to_string(), read(&path));
            }
            if texts.contains_key("main") {
                all.push((path, texts));
            }
        }
    }
    all.sort();
    all
}

/// For each function with a body: the same program, where that function removes a
/// file before it does anything else.
fn with_files(compiled: &Compiled, texts: &Texts) -> Vec<Texts> {
    let mut changed = Vec::new();
    let modules = compiled.tree.modules.iter().enumerate();
    for (m, module) in modules.filter(|(_, module)| module.package != STD) {
        let file = &module.file;
        let structs = file.structs.iter().flat_map(|decl| &decl.funcs);
        let enums = file.enums.iter().flat_map(|decl| &decl.funcs);
        let traits = file.traits.iter().flat_map(|decl| &decl.funcs);
        let all = file.funcs.iter().chain(structs).chain(enums).chain(traits);
        for func in all.filter(|func| func.has_body && !func.is_derived) {
            let start = compiled.tree.sources.files()[m].start;
            let at = (func.body.span.start - start) as usize;
            let mut texts = texts.clone();
            let text = texts.get_mut(&module.path).unwrap();
            assert_eq!(&text[at..=at], "{");
            text.insert_str(at + 1, "\nlet _ = File.remove(\"x\")\n");
            changed.push(texts);
        }
    }
    changed
}

#[test]
fn effects_are_what_the_finished_code_does() {
    let (mut seen, mut count) = (Seen::default(), 0);
    for (path, texts) in programs() {
        // The others are about mistakes.
        let Ok(original) = compile(&texts) else {
            continue;
        };
        count += 1;
        let changed = with_files(&original, &texts);
        for texts in std::iter::once(texts).chain(changed) {
            let compiled = compile(&texts).unwrap_or_else(|diags| {
                panic!("{}: {diags:?}\n{texts:#?}", path.display());
            });
            for effect in Effect::ALL {
                if let Err(problem) = compare(&compiled, effect, &mut seen) {
                    panic!("{}: {problem}\n{texts:#?}", path.display());
                }
            }
        }
    }
    println!("{count} programs, {seen:?}");
    assert!(count > 100 && seen.with > 1000 && seen.without > 1000);
    assert!(seen.chosen > 20 && seen.longest > 3 && seen.with_std > 50);
}

/// Random programs with traits, default methods, and generic types and functions
/// that hand values on to each other.
struct Programs {
    random: Random,
    structs: usize,
    kinds: Vec<Kind>,
    /// How many variables there are with a function in them.
    values: usize,
}

/// What parameters a generic function has.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    One,
    Two,
    Holds,
    Text,
}

impl Programs {
    /// The body of a function: maybe the use of a file or the network, then these lines.
    fn body(&mut self, percent: usize, lines: Vec<String>) -> String {
        let uses = [
            r#"let _ = File.read("a")"#,
            r#"let _ = File.write("a", "b")"#,
            r#"let _ = File.append("a", "b")"#,
            r#"let _ = File.list("a")"#,
            r#"let _ = File.remove("a")"#,
            r#"let _ = http.get("a")"#,
            r#"let _ = http.post("a", Json.Null)"#,
            "let _ = sql.memory([])",
            r#"let _ = sql.open("a", [sql"b"])"#,
            r#"let _ = sql.connect("a", [sql"b"])"#,
            "let _ = unsafe { c_one(1) }",
            "unsafe { c_two() }",
            "let _: Pointer<Int> = unsafe { raw.allocate(1) }",
            "if true {\nlet place: Pointer<Int> = raw.at(80)\nunsafe { place.write(0, 1) }\n}",
            // Uses the network, and does what this type does in `answer`.
            "let _ = http.serve(80, V { n: 1 })",
        ];
        let mut all = lines;
        if self.random.percent(percent) {
            let at = self.random.below(all.len().max(1));
            all.insert(at, self.random.pick(&uses).to_string());
        }
        format!("{{\n{}\n}}\n", all.join("\n"))
    }

    /// Names a function as a value, and maybe calls it. In a function with a value `x`, that one can go into it.
    fn named(&mut self, func: usize, has_x: bool) -> String {
        let (first, second) = (
            self.random.below(self.structs),
            self.random.below(self.structs),
        );
        let kind = self.kinds[func];
        let (ty, value) = match has_x && kind != Kind::Text && self.random.percent(50) {
            // It depends on the version of the function around this which one it is.
            true => ("T".to_string(), "x".to_string()),
            false => (format!("S{first}"), format!("S{first} {{ n: 4 }}")),
        };
        self.values += 1;
        let name = format!("v{}", self.values);
        match (kind, self.random.below(5)) {
            // This needs a type of its own, so it is only called.
            (Kind::Holds, _) => format!("hand(f{func}, Box {{ inner: S{first} {{ n: 4 }} }})"),
            (Kind::Two, 0) => format!("let {name} = P{func}\n{name}(S0 {{ n: 5 }}, S1 {{ n: 5 }})"),
            (Kind::Two, 1) => format!("let {name}: fn({ty}, S{second}) = f{func}"),
            (Kind::Two, _) => format!(
                "let {name}: fn({ty}, S{second}) = f{func}\n{name}({value}, S{second} {{ n: 5 }})"
            ),
            (_, 0) => format!("P{func}(S0 {{ n: 5 }})"),
            (_, 1) => format!("let {name} = P{func}"),
            (_, 2) => format!("let {name}: List<fn({ty})> = [rest, f{func}]\n{name}[1]({value})"),
            (_, _) => format!("hand(f{func}, {value})"),
        }
    }

    fn one_of(&mut self, calls: &[&str]) -> Vec<String> {
        let call = self.random.pick(calls);
        let lines = [call, "return"].into_iter().filter(|line| !line.is_empty());
        lines.map(str::to_string).collect()
    }

    /// Something that has the trait `B`.
    fn value(&mut self, depth: usize) -> String {
        if depth < 2 && self.random.percent(35) {
            return format!("Box {{ inner: {} }}", self.value(depth + 1));
        }
        format!("S{} {{ n: 1 }}", self.random.below(self.structs))
    }

    fn call(&mut self, func: usize, args: &[&str]) -> String {
        let is_name = |arg: &str| arg.len() == 1;
        let mut arg = self.random.pick(args).to_string();
        let kind = self.kinds[func];
        if kind == Kind::Holds || (is_name(&arg) && self.random.percent(30)) {
            let inner = if is_name(&arg) {
                format!("copy({arg})")
            } else {
                arg
            };
            arg = format!("Box {{ inner: {inner} }}");
        }
        match kind {
            Kind::One | Kind::Holds => format!("f{func}({arg})"),
            Kind::Two => format!("f{func}({arg}, {})", self.random.pick(args)),
            Kind::Text => format!("f{func}(S{} {{ n: 2 }})", self.random.below(self.structs)),
        }
    }

    fn program(seed: u64) -> String {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let structs = 2 + random.below(3);
        let all = [
            Kind::One,
            Kind::One,
            Kind::Two,
            Kind::Two,
            Kind::Holds,
            Kind::Text,
        ];
        let kinds = (0..3 + random.below(4))
            .map(|_| random.pick(&all))
            .collect();
        let mut programs = Programs {
            random,
            structs,
            kinds,
            values: 0,
        };
        programs.write()
    }

    fn write(&mut self) -> String {
        let mut out = "import std/http\nimport std/raw\nimport std/sql\n".to_string();
        let lines = vec!["return http.Response.new(200)".to_string()];
        out += "extern \"c\" {\nfn c_one(a: Int) -> Int\nfn c_two()\n}\n";
        out += "struct V: http.Service {\nn: Int\n";
        out += "fn answer(self, request: http.Request) -> http.Response ";
        out += &format!("{}}}\n", self.body(50, lines));
        let lines = self.one_of(&["self.a()", "self.a3()", ""]);
        let a2 = self.body(15, lines);
        let lines = self.one_of(&["self.a()", "self.a2()", ""]);
        let a3 = self.body(15, lines);
        out += &format!("trait A {{\nfn a(self)\nfn a2(self) {a2}fn a3(self) {a3}}}\n");
        let lines = self.one_of(&["self.a2()", "self.b()", ""]);
        let b2 = self.body(15, lines);
        out += &format!("trait B: A {{\nfn b(self)\nfn b2(self) {b2}}}\n");
        let lines = self.one_of(&["self.held().a()", "self.held().a2()", ""]);
        let touch = self.body(10, lines);
        out += &format!("trait Holds<X: A> {{\nfn held(self) -> X\nfn touch(self) {touch}}}\n");

        for i in 0..self.structs {
            let nothing = vec!["return".to_string()];
            out += &format!("struct S{i}: B {{\nn: Int\n");
            out += &format!("fn a(self) {}", self.body(20, nothing.clone()));
            let lines = self.one_of(&["self.a()", "self.a2()", ""]);
            out += &format!("fn b(self) {}", self.body(20, lines));
            for own in ["a2", "b2"] {
                if self.random.percent(30) {
                    out += &format!("fn {own}(self) {}", self.body(20, nothing.clone()));
                }
            }
            let text = vec!["return \"s\"".to_string()];
            out += &format!("fn to_string(self) -> String {}}}\n", self.body(20, text));
        }
        // Holds something and passes calls on, also in a trait with a type of its own.
        out += "struct Box<T: B>: B + Holds<T> {\ninner: T\n";
        let calls = ["self.inner.a()", "self.inner.b()", "self.inner.a2()", ""];
        let lines = self.one_of(&calls);
        out += &format!("fn a(self) {}", self.body(10, lines));
        let lines = self.one_of(&["self.inner.b2()", "self.a()", ""]);
        out += &format!("fn b(self) {}", self.body(10, lines));
        let lines = vec!["return copy(self.inner)".to_string()];
        out += &format!("fn held(self) -> T {}}}\n", self.body(10, lines));

        for i in 0..self.kinds.len() {
            let mut lines = Vec::new();
            let kind = self.kinds[i];
            match kind {
                Kind::One | Kind::Two => {
                    let args: &[&str] = if kind == Kind::One {
                        &["x"]
                    } else {
                        &["x", "y"]
                    };
                    for arg in args {
                        if self.random.percent(50) {
                            let method = self.random.pick(&["a", "a2", "a3", "b", "b2"]);
                            lines.push(format!("{arg}.{method}()"));
                        }
                    }
                    let other = format!("S{} {{ n: 3 }}", self.random.below(self.structs));
                    let all = [args, &[&other]].concat();
                    for _ in 0..self.random.below(3) {
                        let after = self.kinds.len() - i - 1;
                        if after > 0 {
                            let func = i + 1 + self.random.below(after);
                            lines.push(match self.random.percent(25) {
                                true => self.named(func, true),
                                false => self.call(func, &all),
                            });
                        }
                    }
                    if self.random.percent(20) {
                        lines.push(format!("f{i}({})", args.join(", ")));
                    }
                }
                Kind::Holds => {
                    let calls = ["x.touch()", "x.held().a()", "let y = x.held()\ny.a3()"];
                    lines.push(self.random.pick(&calls).to_string());
                }
                Kind::Text => {
                    let calls = ["let _ = to_string(x)", "let _ = \"${x}\"", "print(x)"];
                    lines.push(self.random.pick(&calls).to_string());
                }
            }
            lines.push("return".to_string());
            let head = match kind {
                Kind::One => "<T: B>(x: T)",
                Kind::Two => "<T: B, U: B>(x: T, y: U)",
                Kind::Holds => "<X: B, T: Holds<X>>(x: T)",
                Kind::Text => "<T: Text>(x: T)",
            };
            out += &format!("fn f{i}{head} {}", self.body(10, lines));
            let of = match kind {
                Kind::One | Kind::Text => "S0",
                Kind::Two => "S0, S1",
                Kind::Holds => "Box<S0>",
            };
            out += &format!("const P{i}: fn({of}) = f{i}\n");
        }
        // What these do depends on who calls them, and does not count for them.
        out += "fn hand<W>(f: fn(W), x: W) { f(x) }\nfn rest<W>(x: W) { return }\n";
        for i in 0..4 {
            let mut lines = Vec::new();
            for _ in 0..1 + self.random.below(2) {
                let (func, value) = (self.random.below(self.kinds.len()), self.value(0));
                lines.push(match self.random.percent(25) {
                    true => self.named(func, false),
                    false => self.call(func, &[&value]),
                });
            }
            if self.random.percent(30) {
                let (func, value) = (self.random.below(self.kinds.len()), self.value(0));
                lines.push(format!("scope {{ spawn {} }}", self.call(func, &[&value])));
            }
            lines.push("return".to_string());
            out += &format!("fn p{i}() {}", self.body(5, lines));
        }
        out + "fn main() {\np0()\np1()\np2()\np3()\n}\n"
    }
}

#[test]
fn effects_are_right_in_random_programs() {
    let mut seen = Seen::default();
    for seed in 1..=1500 {
        let source = Programs::program(seed);
        let compiled = compiled(&source);
        for effect in Effect::ALL {
            if let Err(problem) = compare(&compiled, effect, &mut seen) {
                panic!("seed {seed}: {problem}\n{source}");
            }
        }
    }
    println!("{seen:?}");
    assert!(seen.with > 2000 && seen.without > 2000);
    assert!(seen.chosen > 500 && seen.longest > 5 && seen.values > 500);
}

/// A program with this in its last function.
type Shape<'a> = dyn Fn(&str) -> String + 'a;

/// How long the checker takes for such a program, and what it finds.
fn time(source: &Shape, last: &str) -> (Duration, hir::Program) {
    let (tree, diags) = cns_syntax::parse(&source(last));
    assert!(diags.is_empty(), "{diags:?}");
    let start = Instant::now();
    let checked = cns_sema::check(&tree);
    let time = start.elapsed();
    (time, checked.unwrap_or_else(|diags| panic!("{diags:?}")))
}

#[test]
fn large_programs_take_little_time() {
    let count = 20_000;
    let row = |last: &str| {
        let calls = (1..count).map(|i| format!("fn f{i}() {{ f{}() }}\n", i - 1));
        let calls: String = calls.collect();
        format!(
            "fn f0() {{ {last} }}\n{calls}fn main() {{ f{}() }}",
            count - 1
        )
    };
    let circle = |last: &str| {
        let calls = (0..count).map(|i| format!("fn f{i}() {{ f{}() }}\n", (i + 1) % count));
        let calls: String = calls.collect();
        format!("{calls}fn main() {{ f0()\n{last} }}")
    };
    // There can only be so many versions, so this does not start at the end.
    let generic = |last: &str| {
        let calls = (1..count).map(|i| {
            let before = i - 1;
            format!("fn f{i}<T: Job>(job: T) {{ f{before}(job) }}\n")
        });
        let calls: String = calls.collect();
        format!(
            "trait Job {{ fn run(self) }}\n\
             struct Save: Job {{ n: Int\nfn run(self) {{ {last} }} }}\n\
             fn f0<T: Job>(job: T) {{ job.run() }}\n{calls}\
             fn main() {{ f5000(Save {{ n: 1 }}) }}"
        )
    };
    // Calls only go to functions further up.
    let called = |i: usize| (1..=40).map(move |j| 31 * j * j % i);
    let wide = |last: &str| {
        let calls = (1..2000).map(|i| {
            let calls = called(i).map(|callee| format!("f{callee}()\n"));
            format!("fn f{i}() {{ {} }}\n", calls.collect::<String>())
        });
        let calls: String = calls.collect();
        format!("fn f0() {{ {last} }}\n{calls}fn main() {{ f1999() }}")
    };
    let mut lengths = vec![1];
    for i in 1..2000 {
        let shortest = called(i).map(|callee| lengths[callee]).min().unwrap();
        lengths.push(shortest + 1);
    }
    let methods = |last: &str| {
        let with = |text: &dyn Fn(usize) -> String| (0..20).map(text).collect::<String>();
        let asked = with(&|i| format!("fn m{i}(self)\n"));
        let own = with(&|i| format!("fn m{i}(self) {{ {last} }}\n"));
        let calls = with(&|i| format!("a.m{i}()\nb.m{i}()\n"));
        let row = (1..2000).map(|i| {
            let before = i - 1;
            format!("fn f{i}<A: Many, B: Many>(a: A, b: B) {{ f{before}(b, a) }}\n")
        });
        let row: String = row.collect();
        format!(
            "trait Many {{ {asked} }}\nstruct S: Many {{ n: Int\n{own} }}\n\
             fn f0<A: Many, B: Many>(a: A, b: B) {{ {calls} }}\n{row}\
             fn main() {{ f1999(S {{ n: 1 }}, S {{ n: 2 }}) }}"
        )
    };
    // How long the way from `main` is in each.
    let all: [(&str, &Shape, usize); 5] = [
        ("row", &row, count + 1),
        ("circle", &circle, 1),
        ("generic", &generic, 5003),
        ("wide", &wide, lengths[1999] + 1),
        ("methods", &methods, 2002),
    ];
    for (name, source, length) in all {
        let (without, _) = time(source, "print(1)");
        let (with, checked) = time(source, "let _ = File.remove(\"x\")");
        println!("{name}: {without:?} without files, {with:?} with one");
        assert!(with < 10 * without + Duration::from_secs(2), "{name}");
        let effects = &checked.effects;
        let main = effects.funcs.iter().position(|func| func.name == "main");
        let way = effects.way(main.unwrap(), Effect::Files).unwrap();
        assert_eq!(way.steps.len(), length, "{name}");
    }
}

/// Of two ways that are equally long, the first one in the source is shown. The
/// checker looks at `one()` first here, because it tells what `T` is, and it is
/// also declared first.
#[test]
fn the_first_of_two_ways_is_shown() {
    let source = r#"
fn write() { let _ = File.write("a", "b") }

fn read() { let _ = File.read("a") }

fn one() -> Option<Int> {
    write()
    return Some(1)
}

fn nothing<T>() -> Option<T> {
    read()
    return None
}

fn pick<T>(a: Option<T>, b: Option<T>) -> Bool { return true }

fn main() { print("für ${pick(nothing(), one())}") }
"#;
    let compiled = compiled(source);
    let effects = &compiled.checked.effects;
    let main = effects.funcs.iter().position(|func| func.name == "main");
    let way = effects.way(main.unwrap(), Effect::Files).unwrap();
    assert_eq!(way.target, "File.read");
    let file = &compiled.tree.sources.files()[0];
    assert_eq!(file.position(way.steps[0].1), (18, 31));
    compare(&compiled, Effect::Files, &mut Seen::default()).unwrap();
}

/// What the search looks at must not end up in the finished code.
#[test]
fn the_search_leaves_no_types_behind() {
    // `never` leads to `Second<First>`, which nothing else mentions.
    let source = r#"
trait Step { fn step(self) -> Int }

trait Next<N: Step>: Step {
    fn next(self) -> N
    fn step(self) -> Int { return self.next().step() }
}

struct First: Step {
    n: Int
    fn step(self) -> Int { return self.n }
}

struct Second<A: Step>: Step {
    map: Map<Int, A>
    fn step(self) -> Int { return self.map.len() }
}

struct Third<A: Step, B>: Next<Second<A>> {
    first: List<A>
    list: List<B>
    fn next(self) -> Second<A> { return Second { map: [:] } }
}

struct Fourth<T>: Next<Third<First, T>> {
    list: List<T>
    fn next(self) -> Third<First, T> { return Third { first: [], list: [] } }
}

fn never<T>(value: Fourth<T>) -> Int { return value.step() }

fn main() { LAST }
"#;
    let without = compiled(&source.replace("LAST", "print(1)")).module;
    let with = compiled(&source.replace("LAST", "let _ = File.remove(\"x\")")).module;
    assert_eq!(with.collections, without.collections);
}

/// A type that needs a larger version of itself, and so on, has no end. No
/// program can use it, and the search for effects ends there as well.
#[test]
fn endless_types_are_reported() {
    let types = r#"
pub trait Step { fn step(self) -> Int }

pub trait Next<N: Step>: Step {
    fn next(self) -> N
    fn step(self) -> Int { return self.next().step() }
}

pub struct Nested<T>: Next<Nested<Nested<T>>> {
    list: List<T>
    fn next(self) -> Nested<Nested<T>> { return Nested { list: [] } }
}
"#;
    let main = r#"import types

fn never<T>(value: types.Nested<T>) -> Int {
    return value.step()
}

fn main() { let _ = File.remove("x") }
"#;
    let mut texts = single(main);
    texts.insert("types".to_string(), types.to_string());
    let diags = compile(&texts).err().unwrap();
    let codes: Vec<&str> = diags.iter().map(|diag| diag.code).collect();
    assert_eq!(codes, ["E0318"]);
    let at = diags[0].span.start as usize;
    assert!(main[at..].starts_with("value.step()"));
    // As the file with the call would write it.
    let message = "this makes a type `types.Next<...>` that is too large";
    assert_eq!(diags[0].message, message);
}

/// The functions of `File`, some of `http` and some of `sql` have an effect, and those for memory and ports as they are.
/// Nothing else has.
#[test]
fn only_some_functions_have_an_effect() {
    let source = r#"import std/bare
import std/http
import std/raw
import std/sql

fn read() { let _ = File.read("a") }
fn write() { let _ = File.write("a", "b") }
fn append() { let _ = File.append("a", "b") }
fn read_bytes() { let _ = File.read_bytes("a") }
fn write_bytes() { let _ = File.write_bytes("a", "b".to_bytes()) }
fn append_bytes() { let _ = File.append_bytes("a", "b".to_bytes()) }
fn list() { let _ = File.list("a") }
fn remove() { let _ = File.remove("a") }
fn make_folder() { let _ = File.make_folder("a") }
fn args() { let _ = Env.args() }

struct Variable {
    name: String
    fn get(self) { let _ = Env.get(self.name) }
}

fn serve(service: Shop) { let _ = http.serve(1, service) }
fn serve_with(service: Shop) { let _ = http.serve_with(http.Settings.new(1), service) }
fn get() { let _ = http.get("a") }
fn post() { let _ = http.post("a", Json.Null) }
fn send(request: http.Request) { let _ = http.send(request, Duration.seconds(1)) }

fn open() { let _ = sql.open("a", []) }
fn memory() { let _ = sql.memory([]) }
fn connect() { let _ = sql.connect("a", []) }
fn all(db: sql.Database) { let rows: Result<List<Row>, sql.Error> = db.all(sql"a") }
fn first(db: sql.Database) { let row: Result<Option<Int>, sql.Error> = db.first(sql"a") }
fn run(db: sql.Database) { let _ = db.run(sql"a") }
fn begin(db: sql.Database) -> Result<sql.Transaction, sql.Error> { return db.begin() }

struct Change {
    change: sql.Transaction
    fn all(self) { let rows: Result<List<Row>, sql.Error> = self.change.all(sql"a") }
    fn first(self) { let row: Result<Option<Int>, sql.Error> = self.change.first(sql"a") }
    fn run(self) { let _ = self.change.run(sql"a") }
    fn commit(take self) { let _ = self.change.commit() }
}

struct Place {
    start: Pointer<Int16>
    fn read(self) { let _ = unsafe { self.start.read(1) } }
    fn write(self) { unsafe { self.start.write(1, 2) } }
    fn read_bytes(self) { let _ = unsafe { self.start.read_bytes(1) } }
    fn write_bytes(self) { unsafe { self.start.write_bytes("a".to_bytes()) } }
    fn copy(self) { unsafe { raw.copy(self.start, self.start.plus(1), 1) } }
    fn fill(self) { unsafe { raw.fill(self.start, 1, 2) } }
    fn free(self) { unsafe { raw.free(self.start) } }
}

fn allocate() { let _: Pointer<Int> = unsafe { raw.allocate(1) } }

fn read_port() { let _ = unsafe { bare.read_port(1) } }
fn read_port16() { let _ = unsafe { bare.read_port16(1) } }
fn read_port32() { let _ = unsafe { bare.read_port32(1) } }
fn write_port() { unsafe { bare.write_port(1, 2) } }
fn write_port16() { unsafe { bare.write_port16(1, 2) } }
fn write_port32() { unsafe { bare.write_port32(1, 2) } }

enum Color: sql.Row { Red }
struct Row: sql.Row { color: Color }

struct Shop: http.Service {
    name: String
    fn answer(self, request: http.Request) -> http.Response {
        if request.is("GET", "/a/_") { return http.text(200, http.encode(request.part(1))) }
        let request = http.Request.new("GET", "/a").with_header("a", "b").with_json(Json.Null)
        let response = http.json(200, Json.Null).with_header("a", "b")
        match request.header("a") { Some(_) => return response, None => { } }
        match request.query("b") { Some(_) => return response, None => { } }
        match response.header("a") { Some(_) => return response, None => { } }
        if response.is_ok() { return response }
        return http.Response.new(to_string(http.Error.NotSent("a")).len())
    }
}

fn shown(text: String) { }

fn others(shop: Shop) {
    let _ = shop.answer(http.Request.new("GET", "/"))
    print(Time.now())
    sleep(Duration.milliseconds(1))
    let _ = "1".parse_int()
    let _ = "[1]".parse_json()
    let _ = Input.line()
    var list = ["b", "a"]
    list.sort()
    let _ = "a".to_bytes().to_text()
    bare.wait_for(bare.Line.Keyboard)
    bare.print_with(shown)
    let place: Pointer<Int> = raw.at(80)
    print(place.plus(1).address())
    let query = sql"a ${1}" + sql"b ${list}" + sql"c ${Color.Red}"
}

fn main() { }
"#;
    let effects = compiled(source).checked.effects;
    let mut found = BTreeMap::new();
    for (i, func) in effects.funcs.iter().enumerate() {
        let ways = Effect::ALL.map(|effect| effects.way(i, effect));
        let has: Vec<Effect> = effects.of(i).collect();
        for (effect, way) in Effect::ALL.into_iter().zip(ways) {
            assert_eq!(way.is_some(), has.contains(&effect));
            let Some(way) = way else { continue };
            if func.in_std.is_none() {
                let name = func.name.rsplit('.').next().unwrap();
                assert!(way.target.ends_with(&format!(".{name}")));
                assert_eq!(way.steps.len(), 1);
                found.insert(format!("{effect} {}", way.target), way.to);
            }
        }
    }
    let targets: Vec<&str> = found.keys().map(String::as_str).collect();
    let expected = [
        "env Env.args",
        "env Env.get",
        "fs File.append",
        "fs File.append_bytes",
        "fs File.list",
        "fs File.make_folder",
        "fs File.read",
        "fs File.read_bytes",
        "fs File.remove",
        "fs File.write",
        "fs File.write_bytes",
        "fs sql.open",
        "net http.get",
        "net http.post",
        "net http.send",
        "net http.serve",
        "net http.serve_with",
        "net sql.connect",
        "raw Pointer.read",
        "raw Pointer.read_bytes",
        "raw Pointer.write",
        "raw Pointer.write_bytes",
        "raw bare.read_port",
        "raw bare.read_port16",
        "raw bare.read_port32",
        "raw bare.write_port",
        "raw bare.write_port16",
        "raw bare.write_port32",
        "raw raw.allocate",
        "raw raw.copy",
        "raw raw.fill",
        "raw raw.free",
        "sql sql.Database.all",
        "sql sql.Database.begin",
        "sql sql.Database.first",
        "sql sql.Database.run",
        "sql sql.Transaction.all",
        "sql sql.Transaction.commit",
        "sql sql.Transaction.first",
        "sql sql.Transaction.run",
        "sql sql.connect",
        "sql sql.memory",
        "sql sql.open",
    ];
    assert_eq!(targets, expected);
    // Most of the others are only of use with the number that `Listen` gives. The last one never
    // comes first.
    let inside = [
        Native::NextRequest,
        Native::TakeRequest,
        Native::GiveResponse,
        Native::FailTransaction,
        Native::LoadFloat,
        Native::StoreFloat,
    ];
    for native in Native::ALL
        .iter()
        .filter(|native| !native.effects().is_empty())
    {
        let is_found = found.values().any(|to| *to == Reached::Native(*native));
        assert!(is_found != inside.contains(native), "{native:?}");
    }
}

/// What `cns effects` shows, which has to work.
fn shown(dir: &Path, args: &[&str]) -> String {
    let (code, out, err) = cns(dir, &[&["effects"], args].concat());
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    out
}

const EXPORT: &str = r#"import jobs
import tools/disk

struct Export: jobs.Job {
    path: String

    fn run(self) -> Bool {
        return disk.write(self.path)
    }
}

fn main() {
    print(jobs.retry(Export { path: "export.txt" }, 3))
}
"#;

const DISK: &str = r#"pub fn write(path: String) -> Bool {
    return match File.write(path, "done") {
        Ok(_) => true
        Err(_) => false
    }
}
"#;

#[test]
fn each_package_is_shown() {
    let shop = needs("shop", &["money", "report!", "spare: jobs"]);
    let other = "import money\npub fn f() -> Int { return money.f() }";
    let dir = folder(
        "packages",
        &[
            ("shop/common.toml", &shop),
            ("shop/src/main.cns", SHOP),
            // Nothing imports this, but it belongs to the project.
            ("shop/src/other.cns", other),
            ("report/common.toml", &needs("report", &[])),
            ("report/src/lib.cns", REPORT),
            ("money/common.toml", &needs("money", &[])),
            ("money/src/lib.cns", "pub fn f() -> Int { return 1 }"),
            ("jobs/common.toml", &needs("jobs", &[])),
            ("jobs/src/lib.cns", JOBS),
            ("tools/common.toml", &needs("tools", &[])),
            ("tools/src/disk.cns", DISK),
            ("export/common.toml", &needs("export", &["jobs", "tools!"])),
            ("export/src/main.cns", EXPORT),
        ],
    );
    assert_eq!(
        shown(&dir.join("shop"), &[]),
        "shop      fs    main (src/main.cns:4:11) > report.save (../report/src/lib.cns:6:12) \
         > File.write\n\
         money     none\n\
         report    fs    save (../report/src/lib.cns:6:12) > File.write\n\
         spare     not imported\n"
    );
    // The same for a file of it, but only what that file imports.
    let main = shown(&dir, &["shop/src/main.cns"]);
    let expected = "shop      fs    main (shop/src/main.cns:4:11) > report.save \
                    (shop/../report/src/lib.cns:6:12) > File.write\n\
                    money     not imported\n";
    assert!(main.starts_with(expected), "{main}");

    // The method of the project's own type counts for the project.
    assert_eq!(
        shown(&dir.join("export"), &[]),
        "export    fs    Export.run (src/main.cns:8:16) > disk.write \
         (../tools/src/disk.cns:2:18) > File.write\n\
         jobs      none\n\
         tools     fs    disk.write (../tools/src/disk.cns:2:18) > File.write\n"
    );
    // Libraries have no `main`.
    assert_eq!(shown(&dir.join("jobs"), &[]), "jobs    none\n");
    assert_eq!(
        shown(&dir.join("report"), &[]),
        "report    fs    save (src/lib.cns:6:12) > File.write\n"
    );
    assert_eq!(
        shown(&dir.join("tools"), &[]),
        "tools    fs    disk.write (src/disk.cns:2:18) > File.write\n"
    );
}

/// The type is from another package here, so there is no shorter way than through
/// the one that calls its method.
#[test]
fn a_chosen_type_is_shown_with_the_call_that_uses_it() {
    let main = r#"import jobs
import tools

fn main() {
    print(jobs.retry(tools.Clean { path: "old.txt" }, 3))
}
"#;
    let tools = r#"import jobs

pub struct Clean: jobs.Job {
    path: String

    fn run(self) -> Bool {
        return match File.remove(self.path) {
            Ok(was_there) => was_there
            Err(_) => false
        }
    }
}
"#;
    let dir = folder(
        "chosen",
        &[
            ("app/common.toml", &needs("app", &["jobs", "tools!"])),
            ("app/src/main.cns", main),
            ("jobs/common.toml", &needs("jobs", &[])),
            ("jobs/src/lib.cns", JOBS),
            ("tools/common.toml", &needs("tools", &["jobs"])),
            ("tools/src/lib.cns", tools),
        ],
    );
    assert_eq!(
        shown(&dir.join("app"), &[]),
        "app      fs    main (src/main.cns:5:11) > jobs.retry (../jobs/src/lib.cns:11:12) > \
         jobs.Job.twice (../jobs/src/lib.cns:5:16) > tools.Clean.run (../tools/src/lib.cns:7:22) \
         > File.remove\n\
         jobs     none\n\
         tools    fs    Clean.run (../tools/src/lib.cns:7:22) > File.remove\n"
    );
}

/// `to_json` and `from_json` call the functions of the types that they get, however deep these
/// are in others.
#[test]
fn json_calls_functions_of_types() {
    let logs = r#"pub struct Log: ToJson + FromJson {
    text: String

    fn to_json(self) -> Json {
        let _ = File.write("log.txt", self.text)
        return Json.Null
    }

    fn from_json(json: Json) -> Result<Log, String> {
        return match File.read("log.txt") {
            Ok(text) => Ok(Log { text: text })
            Err(_) => Err("no log")
        }
    }
}

pub struct Plain: ToJson + FromJson { a: Int }
"#;
    let start = r#"import logs
import std/http

struct Pages<T: ToJson + FromJson>: ToJson + FromJson {
    all: List<Option<T>>
}

fn save<T: ToJson>(value: T) -> Json { return to_json(value) }

fn read<T: FromJson>() -> Result<T, String> { return from_json(Json.Null) }

fn main() {
    "#;
    let check = |name: &str, last: &str, expected: &str| {
        let line = if expected == "none" { "logs" } else { "logs!" };
        let main = format!("{start}{last}\n}}\n");
        let files = [
            ("app/common.toml", needs("app", &[line])),
            ("app/src/main.cns", main),
            ("logs/common.toml", needs("logs", &[])),
            ("logs/src/lib.cns", logs.to_string()),
        ];
        let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (*a, b.as_str())).collect();
        let shown = shown(&folder(name, &files).join("app"), &[]);
        let own = "logs    fs    Log.to_json (../logs/src/lib.cns:5:17) > File.write\n";
        assert_eq!(shown, format!("app     {expected}\n{own}"));
    };
    check(
        "json_to",
        "let pages: Map<String, Pages<logs.Log>> = [:]\nprint(save(pages))",
        "fs    main (src/main.cns:14:7) > save (src/main.cns:8:47) > to_json > \
         Pages.to_json (src/main.cns:5:10) > to_json > \
         logs.Log.to_json (../logs/src/lib.cns:5:17) > File.write",
    );
    check(
        "json_from",
        "let pages: Result<List<Pages<logs.Log>>, String> = read()",
        "fs    main (src/main.cns:13:56) > read (src/main.cns:10:54) > from_json > \
         Pages.from_json (src/main.cns:5:10) > from_json > \
         logs.Log.from_json (../logs/src/lib.cns:10:22) > File.read",
    );
    check(
        "json_none",
        "let pages: Result<List<Pages<logs.Plain>>, String> = read()\n\
         print(save([logs.Plain { a: 1 }]))",
        "none",
    );
    let request = "http.Request.new(\"POST\", \"/\")";
    check(
        "json_response",
        "print(http.json(200, [logs.Log { text: \"a\" }]).body)",
        "fs    main (src/main.cns:13:11) > http.json > \
         logs.Log.to_json (../logs/src/lib.cns:5:17) > File.write",
    );
    check(
        "json_request",
        &format!("print({request}.with_json(logs.Log {{ text: \"a\" }}).body)"),
        "fs    main (src/main.cns:13:11) > http.Request.with_json > \
         logs.Log.to_json (../logs/src/lib.cns:5:17) > File.write",
    );
    check(
        "json_http_none",
        &format!("print({request}.with_json(http.json(200, logs.Plain {{ a: 1 }}).status).body)"),
        "none",
    );
}

/// Two packages can call different ones by the same name.
#[test]
fn packages_with_the_same_name_are_told_apart() {
    let uses = "import util\npub fn f() { util.f() }";
    let dir = folder(
        "same",
        &[
            ("app/common.toml", &needs("app", &["a", "b!"])),
            (
                "app/src/main.cns",
                "import a\nimport b\nfn main() { a.f()\nb.f() }",
            ),
            ("a/common.toml", &needs("a", &["util: one"])),
            ("a/src/lib.cns", uses),
            ("b/common.toml", &needs("b", &["util: two!"])),
            ("b/src/lib.cns", uses),
            ("one/common.toml", &needs("one", &[])),
            ("one/src/lib.cns", "pub fn f() { }"),
            ("two/common.toml", &needs("two", &[])),
            ("two/src/lib.cns", "pub fn f() { let _ = File.list(\".\") }"),
        ],
    );
    let text = shown(&dir.join("app"), &[]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5, "{text}");
    let expected = "app                   fs    main (src/main.cns:4:1) > b.f \
                    (../b/src/lib.cns:2:14) > util.f";
    assert!(lines[0].starts_with(expected), "{text}");
    assert_eq!(lines[1], "a                     none");
    let expected = "b                     fs    f (../b/src/lib.cns:2:14) > util.f";
    assert!(lines[2].starts_with(expected), "{text}");
    assert_eq!(lines[3], "util (../a/../one)    none");
    let expected = "util (../b/../two)    fs    f (../b/../two/src/lib.cns:1:22) > File.list";
    assert_eq!(lines[4], expected);
}

#[test]
fn programs_without_a_project_have_effects_too() {
    let calls = (1..100).map(|i| format!("fn f{i}() {{ f{}() }}\n", i - 1));
    let calls: String = calls.collect();
    let long = format!("fn f0() {{ let _ = File.read(\"a\") }}\n{calls}fn main() {{ f99() }}");
    let dir = folder(
        "single",
        &[
            ("long.cns", &long),
            ("none.cns", "fn main() { print(1) }"),
            ("wrong.cns", "fn main() { let x: Int = File.read(\"a\") }"),
        ],
    );
    assert_eq!(shown(&dir, &["none.cns"]), "none    none\n");
    // The shortest way is not the one from `main`.
    let text = shown(&dir, &["long.cns"]);
    assert_eq!(text, "long    fs    f0 (long.cns:1:19) > File.read\n");

    let (code, out, err) = cns(&dir, &["effects", "wrong.cns"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("E0310"), "{err}");
    let (code, ..) = cns(&dir, &["build", "none.cns"]);
    assert_eq!(code, 0);
    let (code, out, err) = cns(&dir, &["effects", "none.csbc"]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(
        err.starts_with("error: none.csbc is bytecode, which does not say"),
        "{err}"
    );
    let (code, _, err) = cns(&dir, &["effects"]);
    assert_eq!(code, 2);
    assert!(err.contains("there is no common.toml"), "{err}");
}

/// The middle of a long way is left out.
#[test]
fn long_ways_are_shortened() {
    let calls = (1..100).map(|i| format!("pub fn f{i}() {{ f{}() }}\n", i - 1));
    let calls: String = calls.collect();
    let long = format!("pub fn f0() {{ let _ = File.read(\"a\") }}\n{calls}");
    let dir = folder(
        "long",
        &[
            ("app/common.toml", &needs("app", &["long!"])),
            ("app/src/main.cns", "import long\nfn main() { long.f99() }"),
            ("long/common.toml", &needs("long", &[])),
            ("long/src/lib.cns", &long),
        ],
    );
    let at = |i: usize| match i {
        0 => "long.f0 (../long/src/lib.cns:1:23) > ".to_string(),
        10.. => format!("long.f{i} (../long/src/lib.cns:{}:16) > ", i + 1),
        _ => format!("long.f{i} (../long/src/lib.cns:{}:15) > ", i + 1),
    };
    let first: String = (96..100).rev().map(at).collect();
    let last: String = (0..5).rev().map(at).collect();
    let app = format!("fs    main (src/main.cns:2:13) > {first}... 91 more ... > {last}File.read");
    let text = shown(&dir.join("app"), &[]);
    assert_eq!(text.lines().next().unwrap(), format!("app     {app}"));
}
