//! What the tests for effects share: compiling programs that are not on the disk,
//! what the finished code does, and running `cns` in a folder.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;

use cns_bytecode::{Effect, Instr, Module};
use cns_sema::effects::{Reached, Way};
use cns_sema::hir;
use cns_syntax::{Diagnostic, HIDDEN, Missing, Package, Sources, Span};

/// A small deterministic random generator (xorshift), so failures reproduce.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn percent(&mut self, n: usize) -> bool {
        self.below(100) < n
    }

    pub fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())].clone()
    }
}

pub struct Compiled {
    pub tree: cns_syntax::Program,
    pub checked: hir::Program,
    pub module: Module,
}

/// Compiles the program that starts at `main`. `text` gives the module of a
/// package, by its path as in an import.
pub fn compile(
    packages: &[Package],
    text: &dyn Fn(usize, &str) -> Option<String>,
) -> Result<Compiled, Vec<Diagnostic>> {
    let named = |package: usize, path: &str| {
        let name = format!("{package}/{path}.cns");
        Some((name, text(package, path)?))
    };
    let main = named(0, "main").unwrap();
    let (tree, diags) = cns_syntax::load("main", main, Vec::new(), packages, &mut |wanted| {
        named(wanted.package, wanted.path).ok_or(Missing {
            label: "no such file".to_string(),
            help: None,
        })
    });
    if !diags.is_empty() {
        return Err(diags);
    }
    let checked = cns_sema::check(&tree)?;
    let module = cns_ir::compile(&checked, &tree.sources)?;
    Ok(Compiled {
        tree,
        checked,
        module,
    })
}

pub type Position = (usize, usize);

/// A function in the finished code.
#[derive(Default)]
pub struct Finished {
    /// The function as it is written, by its position in `Effects::funcs`.
    pub origin: usize,
    pub calls: Vec<(usize, Position)>,
    /// Where it uses native functions with the effect that this is about, or functions in C.
    pub uses: Vec<(Reached, Position)>,
    /// How many functions there are on the shortest way to one that does.
    pub length: Option<usize>,
    /// Whether the compiler wrote it, to choose between functions that are values. What those do counts for
    /// whoever names them, so nothing goes through this one.
    pub chooses: bool,
}

/// The functions that this one names as values, and where.
fn named(compiled: &Compiled, func: &hir::Func) -> Vec<(usize, Position)> {
    let mut all = Vec::new();
    hir::walk(&func.body, &mut |piece| {
        if let hir::Piece::Expr(expr) = piece
            && let (hir::ExprKind::Int(at), hir::Type::Func(id)) = (&expr.kind, expr.ty)
        {
            let func = compiled.checked.functions[id].named[*at as usize];
            all.push((func, position(&compiled.tree.sources, expr.span)));
        }
    });
    all
}

pub fn finished(compiled: &Compiled, effect: Effect) -> Vec<Finished> {
    let written = compiled.checked.effects.funcs.iter().enumerate();
    let written: HashMap<u32, usize> = written.map(|(i, f)| (f.span.start, i)).collect();
    // Those only stop the VM, so they do nothing themselves.
    let in_c = |func: u16| {
        let func = &compiled.checked.funcs[usize::from(func)];
        func.in_c.as_ref().map(|_| written[&func.name_span.start])
    };
    let mut all: Vec<Finished> = Vec::new();
    for (func, checked) in compiled.module.funcs.iter().zip(&compiled.checked.funcs) {
        if checked.name.starts_with(HIDDEN) {
            all.push(Finished {
                chooses: true,
                ..Finished::default()
            });
            continue;
        }
        let mut found = Finished {
            origin: written[&checked.name_span.start],
            calls: named(compiled, checked),
            ..Finished::default()
        };
        for (instr, pos) in func.code.iter().zip(&func.debug) {
            let at = (pos.line as usize, pos.col as usize);
            match instr {
                Instr::Call { func, .. } if in_c(func.0).is_some() => {
                    if effect == Effect::Raw {
                        found.uses.push((Reached::C(in_c(func.0).unwrap()), at));
                        found.length = Some(1);
                    }
                }
                Instr::Call { func, .. } | Instr::Spawn { func, .. } => {
                    found.calls.push((usize::from(func.0), at));
                }
                Instr::Native { func, .. } if func.effects().contains(&effect) => {
                    found.uses.push((Reached::Native(*func), at));
                    found.length = Some(1);
                }
                _ => {}
            }
        }
        all.push(found);
    }
    let mut callers = vec![Vec::new(); all.len()];
    for (caller, func) in all.iter().enumerate() {
        for &(callee, _) in &func.calls {
            callers[callee].push(caller);
        }
    }
    let mut next: VecDeque<usize> = (0..all.len())
        .filter(|&i| all[i].length.is_some())
        .collect();
    while let Some(callee) = next.pop_front() {
        let length = all[callee].length.unwrap();
        for &caller in &callers[callee] {
            if all[caller].length.is_none() {
                all[caller].length = Some(length + 1);
                next.push_back(caller);
            }
        }
    }
    all
}

/// Where the finished code makes a call that is written here. It starts a task
/// where the `spawn` in front of the call is.
fn position(sources: &Sources, span: Span) -> Position {
    let source = &sources.files()[sources.index(span)];
    let before = &source.text[..(span.start - source.start) as usize];
    let start = match before.trim_end().strip_suffix("spawn") {
        Some(before) => source.start as usize + before.len(),
        None => span.start as usize,
    };
    source.position(Span::new(start, span.end as usize))
}

/// Whether a function is in the standard library. Ways only name the first of those
/// that call each other.
fn is_in_std(compiled: &Compiled, finished: &Finished) -> bool {
    let func = &compiled.checked.effects.funcs[finished.origin];
    func.in_std.is_some()
}

/// Follows a way in the finished code, starting in one of these functions. A
/// generic function on it can be any version that is called there.
pub fn follow(
    compiled: &Compiled,
    finished: &[Finished],
    mut now: Vec<usize>,
    way: &Way,
) -> Result<(), String> {
    for (at, &(func, span)) in way.steps.iter().enumerate() {
        now.retain(|&i| finished[i].origin == func && !finished[i].chooses);
        if now.is_empty() {
            return Err(format!("the way is broken at {at}: {way:?}"));
        }
        let position = position(&compiled.tree.sources, span);
        let uses = |&i: &usize| finished[i].uses.contains(&(way.to, position));
        let is_last = at + 1 == way.steps.len();
        if is_last && now.iter().any(uses) {
            return Ok(());
        }
        // The position in a function of the standard library is not in the way if
        // others from there come after it.
        let is_here = |i: usize, at: Position| at == position || is_in_std(compiled, &finished[i]);
        let calls = now.iter().flat_map(|&i| {
            let calls = finished[i].calls.iter();
            calls.filter(move |&&(_, at)| is_here(i, at))
        });
        let mut next: Vec<usize> = calls.map(|&(callee, _)| callee).collect();
        let mut reached = BTreeSet::new();
        while let Some(i) = next.pop() {
            if reached.insert(i) && is_in_std(compiled, &finished[i]) {
                next.extend(finished[i].calls.iter().map(|&(callee, _)| callee));
            }
        }
        if is_last {
            let mut inside = reached.iter().map(|&i| &finished[i]);
            let uses = |func: &Finished| func.uses.iter().any(|&(to, _)| to == way.to);
            return match inside.any(|func| is_in_std(compiled, func) && uses(func)) {
                true => Ok(()),
                false => Err(format!("the way leads nowhere: {way:?}")),
            };
        }
        now = reached.into_iter().collect();
    }
    Err("a way without steps".to_string())
}

/// A folder of its own for a test, with these files in it.
pub fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(env!("CARGO_CRATE_NAME"))
        .join(name);
    // Left over from the last time.
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// The exit code, stdout and stderr of `cns` in `dir`.
pub fn cns(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    let output = command.args(args).current_dir(dir).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    let (out, err) = (text(output.stdout), text(output.stderr));
    (output.status.code().unwrap(), out, err)
}

/// A `common.toml` that lists these packages. Each is in the folder with its name,
/// next to this one, unless `name: folder` says otherwise. A `!` at the end allows
/// it to use files.
pub fn needs(name: &str, dependencies: &[&str]) -> String {
    let lines = dependencies.iter().map(|dependency| {
        let (dependency, allow) = match dependency.strip_suffix('!') {
            Some(dependency) => (dependency, ", allow = [\"fs\"]"),
            None => (*dependency, ""),
        };
        let (name, folder) = dependency
            .split_once(": ")
            .unwrap_or((dependency, dependency));
        format!("{name} = {{ path = \"../{folder}\"{allow} }}\n")
    });
    let lines: String = lines.collect();
    format!("[package]\nname = \"{name}\"\n\n[dependencies]\n{lines}")
}

/// Generic code that calls the methods of others.
pub const JOBS: &str = r#"pub trait Job {
    fn run(self) -> Bool

    fn twice(self) -> Bool {
        return self.run() && self.run()
    }
}

pub fn retry<T: Job>(job: T, times: Int) -> Bool {
    for _ in 0..times {
        if job.twice() { return true }
    }
    return false
}
"#;

pub const REPORT: &str = r#"pub fn table(rows: List<String>) -> String {
    return rows.join("\n")
}

pub fn save(path: String, rows: List<String>) -> Result<Int, FileError> {
    return File.write(path, table(rows))
}
"#;

pub const SHOP: &str = r#"import report

fn main() {
    match report.save("orders.txt", ["tea: 2", "cake: 1"]) {
        Ok(size) => print("wrote ${size} bytes")
        Err(error) => print("cannot write orders.txt: ${error}")
    }
}
"#;
