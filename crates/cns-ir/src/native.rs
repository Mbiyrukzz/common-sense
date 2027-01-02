//! From MIR to C, for native programs. `cns.h` in `cns-runtime` has what the C here uses.
//!
//! A local becomes a variable of C, so the C compiler finds registers for them. An object is
//! a pointer, and is 0 once it was moved or cleared. The variable frees it when the function is
//! over, however that happens.
//!
//! A task can be stopped wherever others can have their turn. Then a function returns early, and so
//! does the one that called it. An error in a request instead unwinds the stack of its task. So
//! between two statements of C, each object always belongs to a variable or to another object.
//!
//! In a browser, tasks have no stacks. There, a function also returns if its task has to wait. It puts its variables
//! away before that, and later goes on where it was, see `cns_saved` in `cns.h`.
//!
//! Each file of the source becomes a file of C. Nothing in it says anything about the others,
//! apart from the functions that it calls, and whether the program starts tasks. So it only
//! changes, and has to be compiled again, if its own source does or one of these.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::path::Path;
use std::rc::Rc;

use cns_bytecode::whole::{Calc, CalcOp, Convert, ConvertOp};
use cns_bytecode::{CollectionIdx, Effect, Kind as Form, Native, Number, Pos, Ty, Whole};
use cns_sema::hir::{BinOp, FuncId, InC, LocalId, UnOp};
use cns_syntax::{Diagnostic, HIDDEN, Sources, Span, is_c_file, is_std};

use crate::codegen::{Lines, reachable, redirect, skip_empty};
use crate::godot::{Made, Script};
use crate::layout::{Contents, Kind, Stored};
use crate::mir::*;

use views::{Lent, views};

/// What C calls a type of whole numbers.
fn c_type(of: Whole) -> &'static str {
    match of {
        Whole::Int => "int64_t",
        Whole::Int8 => "int8_t",
        Whole::Int16 => "int16_t",
        Whole::Int32 => "int32_t",
        Whole::UInt8 => "uint8_t",
        Whole::UInt16 => "uint16_t",
        Whole::UInt32 => "uint32_t",
        Whole::UInt64 => "uint64_t",
    }
}

/// A Float in C.
fn c_float(value: f64) -> String {
    match value {
        value if value.is_finite() => format!("{value:?}"),
        // Only a constant can be one of these, as `1.0e308 * 10.0`.
        value if value.is_nan() => "(double)NAN".to_string(),
        value if value > 0.0 => "(double)INFINITY".to_string(),
        _ => "-(double)INFINITY".to_string(),
    }
}

fn c_int(value: i64) -> String {
    match value {
        i64::MIN => "INT64_MIN".to_string(),
        n => format!("INT64_C({n})"),
    }
}

/// The lowest number of a type.
fn lowest(of: Whole) -> String {
    match of {
        // C has no way to write this one.
        Whole::Int => "INT64_MIN".to_string(),
        of => of.limits().0.to_string(),
    }
}

/// Appends a line. Writing to a String cannot fail.
macro_rules! line {
    ($out:expr, $($text:tt)*) => {{
        let _ = writeln!($out, $($text)*);
    }};
}

// After the macro, as it needs that.
mod externals;
mod godot;
mod views;

pub use externals::is_in_javascript;

/// A file of C.
#[derive(Clone)]
pub struct CFile {
    /// Without the `.c`. No two are the same, even if capital letters do not count.
    pub name: String,
    pub code: String,
    /// Whether it is from a file of the program, and not a part of every program or of the standard
    /// library.
    pub is_own: bool,
}

/// A library that a program needs, or a file in C that belongs to it.
pub struct Library {
    /// Such as `SDL3` or `sound.c`.
    pub name: String,
    /// Where the program names it first.
    pub span: Span,
    /// What it calls there.
    pub functions: Vec<Function>,
}

/// A function in a library.
pub struct Function {
    pub name: String,
    /// Where the program declares it.
    pub span: Span,
    /// Whether it gets a function of the program, to call that.
    pub calls_back: bool,
}

/// A program in C.
pub struct CProgram {
    pub files: Vec<CFile>,
    pub libraries: Vec<Library>,
    pub limits: NativeLimits,
    /// Whether it uses the computer itself, so that somebody may want to see it, or its keyboard.
    pub uses_computer: bool,
    /// Whether it uses the network, also for a database on a server.
    pub uses_network: bool,
    /// Whether it is a library, which Godot loads.
    pub is_for_godot: bool,
}

/// Where a program begins.
pub enum Start {
    Main(FuncId),
    /// Godot makes and calls these.
    Scripts(Vec<Script>),
}

impl Start {
    /// The functions that nobody in the program has to call.
    fn functions(&self) -> Vec<FuncId> {
        match self {
            Start::Main(main) => vec![*main],
            Start::Scripts(scripts) => {
                let all = scripts.iter().flat_map(|script| {
                    let calls = script.calls.iter().chain(&script.shared);
                    let calls = calls.map(|called| called.func);
                    calls.chain([script.new])
                });
                all.collect()
            }
        }
    }
}

/// What a native program may use.
#[derive(Clone, Copy)]
pub struct NativeLimits {
    /// How many bytes.
    pub memory: usize,
    /// How many tasks at once, besides the first one.
    pub tasks: usize,
    /// Without one, there is no other memory than that, and the program starts the processor itself, see
    /// `cns_bare.c`.
    pub has_system: bool,
    /// Whether each task has a stack of its own. In a browser, nobody can change to another one. So where a task has to wait, its
    /// functions return, and later they are called again, see `cns_saved` in `cns.h`. Libraries are in JavaScript there.
    pub has_stacks: bool,
}

pub fn generate(
    bodies: &[Body],
    collections: &[Contents],
    made: &[Made],
    start: &Start,
    sources: &Sources,
    limits: NativeLimits,
) -> Result<CProgram, Vec<Diagnostic>> {
    let first = start.functions();
    let used = used(bodies, &first, sources, limits.has_stacks)?;
    let uses = Uses::of(bodies, &used);
    let is_for_godot = matches!(start, Start::Scripts(_));
    let mut all = All::new(
        bodies,
        collections,
        &first,
        is_for_godot,
        sources,
        &used,
        limits,
    );
    all.made = made;
    let mut files = vec![CFile {
        name: START.to_string(),
        code: match start {
            Start::Main(main) => start_main(&all, *main, limits, &uses),
            Start::Scripts(scripts) => godot::start(&all, scripts, limits),
        },
        is_own: false,
    }];
    for (&source, functions) in &all.functions {
        let code = File::new(&all).code(functions);
        files.push(CFile {
            name: all.files[&source].clone(),
            code,
            is_own: !is_std(&sources.files()[source].name),
        });
    }
    let libraries = libraries(bodies, &used, sources);
    Ok(CProgram {
        files,
        libraries,
        limits,
        uses_computer: uses.computer,
        uses_network: uses
            .outside
            .iter()
            .any(|name| ["network", "servers"].contains(name)),
        is_for_godot,
    })
}

/// The libraries of the functions in C, in the order of the source.
fn libraries(bodies: &[Body], used: &[FuncId], sources: &Sources) -> Vec<Library> {
    let calls = used.iter().flat_map(|&func| statements(&bodies[func]));
    let calls = calls.filter_map(|stmt| match &stmt.kind {
        StmtKind::CallC(call) => Some((&call.place, stmt.span, call.calls_back())),
        _ => None,
    });
    let mut calls: Vec<(&InC, Span, bool)> = calls.collect();
    calls.sort_by_key(|(place, span, _)| (place.span.start, span.start));
    let mut all: Vec<Library> = Vec::new();
    for (place, span, calls_back) in calls {
        // The path of a file starts where that of the source is.
        let is_same = |known: &Library| {
            let is_near = || sources.index(known.span) == sources.index(place.span);
            known.name == place.library && (!is_c_file(&known.name) || is_near())
        };
        let known = all.iter().position(is_same).unwrap_or_else(|| {
            all.push(Library {
                name: place.library.clone(),
                span: place.span,
                functions: Vec::new(),
            });
            all.len() - 1
        });
        let functions = &mut all[known].functions;
        if !functions.iter().any(|known| known.name == place.name) {
            functions.push(Function {
                name: place.name.clone(),
                span,
                calls_back,
            });
        }
    }
    all
}

/// The files that are in every program, or only in those without a system or those for Godot. All but the first are in `cns-runtime`.
const START: &str = "cns_start";
const COMMON: [&str; 4] = ["cns", "cns_tasks", "cns_bare", "cns_godot"];

/// Whether `cns_tasks.c` knows how to change from one task to another on this processor.
const HAS_TASKS: bool = cfg!(any(target_arch = "x86_64", target_arch = "aarch64"));

const HEAD: &str = "/* Made by cns. */\n\n";
const INCLUDE: &str = "#include \"cns.h\"\n";
/// The same for a program for Godot.
const INCLUDE_GODOT: &str = "#include \"cns_godot.h\"\n";
/// Before that, for a program in which nothing is ever marked, see `All::marks`.
const ONE_TASK: &str = "#define CNS_ONE_TASK\n";
/// And for one that starts no tasks, see `cns_here` in `cns.h`.
const NO_TASKS: &str = "#define CNS_NO_TASKS\n";

/// What a program needs besides what all of them have.
struct Uses {
    /// Whether this needs `cns_tasks.c`.
    tasks: bool,
    /// Whether it calls functions of others in C.
    calls_c: bool,
    files: bool,
    /// Interrupts, ports and raw memory.
    computer: bool,
    /// What it has to be given, in this order: the network first, as databases and the input tell it
    /// that there is something new.
    outside: Vec<&'static str>,
}

impl Uses {
    fn of(bodies: &[Body], used: &[FuncId]) -> Self {
        let statements = || used.iter().flat_map(|&func| statements(&bodies[func]));
        let natives = statements().filter_map(|stmt| match stmt.kind {
            StmtKind::Native { func, .. } => Some(func),
            _ => None,
        });
        let natives: Vec<Native> = natives.collect();
        let has = |effect| {
            natives
                .iter()
                .any(|native| native.effects().contains(&effect))
        };
        // To connect with a database, a program does not need HTTP.
        let has_network = natives
            .iter()
            .any(|native| native.effects() == [Effect::Network]);
        let databases = match natives.contains(&Native::ConnectDatabase) {
            true => "servers",
            false => "databases",
        };
        let has_lines = natives.contains(&Native::WaitForLine);
        let outside = [
            has_network.then_some("network"),
            has(Effect::Databases).then_some(databases),
            natives.contains(&Native::ReadLine).then_some("input"),
            has_lines.then_some("lines"),
        ];
        Uses {
            tasks: statements().any(|stmt| is_for_tasks(&stmt.kind)),
            calls_c: statements().any(|stmt| matches!(stmt.kind, StmtKind::CallC(_))),
            files: has(Effect::Files),
            computer: has(Effect::Raw) || has_lines,
            outside: outside.into_iter().flatten().collect(),
        }
    }
}

/// The C that starts a program, and has what is different for each of them.
fn start_main(all: &All, func: FuncId, limits: NativeLimits, uses: &Uses) -> String {
    let main = &all.names[&func];
    let (param, me) = match all.has_tasks {
        true => ("cns_here *", "cns_mine()"),
        false => ("void", ""),
    };
    let NativeLimits {
        memory,
        tasks,
        has_system,
        has_stacks,
    } = limits;
    let mut out = format!("{HEAD}{INCLUDE}");
    line!(out, "\nsize_t cns_left = (size_t){memory};");
    line!(out, "\nvoid {main}({param});");
    line!(out, "\nstatic void cns_begin(void) {{");
    if uses.tasks {
        let tasks = i64::try_from(tasks).unwrap_or(i64::MAX);
        let stack = match uses.calls_c {
            true => "CNS_STACK_FOR_C",
            false => "CNS_STACK",
        };
        let is_free = all.marks();
        line!(out, "    cns_start_tasks({tasks}, {stack}, {is_free});");
        if is_free && !all.stays.contains(&func) {
            line!(out, "    cns_free_main();");
        }
    }
    line!(out, "#ifdef CNS_WATCH");
    if uses.files {
        line!(out, "    cns_simulate_files();");
    }
    for name in &uses.outside {
        line!(out, "    cns_simulate_{name}();");
    }
    line!(out, "#else");
    for name in &uses.outside {
        line!(out, "    cns_use_{name}();");
    }
    line!(out, "#endif");
    line!(out, "}}");
    line!(out, "\nstatic void cns_finish(void) {{");
    if uses.tasks {
        line!(out, "    cns_end_tasks();");
    }
    // Only what the program still holds can be left now, and it holds nothing any more.
    line!(out, "#ifdef CNS_WATCH");
    line!(out, "    size_t used = (size_t){memory} - cns_unused();");
    line!(out, "    if (cns_objects || used) {{");
    line!(
        out,
        "        fprintf(stderr, \"%lld objects and %zu bytes are left\\n\", \
         (long long)cns_objects, used);"
    );
    line!(out, "        exit(99);");
    line!(out, "    }}");
    line!(out, "#endif");
    line!(out, "}}");
    // If the first task can have to wait, it is called again.
    let comes_back = uses.tasks && !has_stacks;
    if comes_back {
        let me = if all.has_tasks { "&main->here" } else { "" };
        line!(out, "\nstatic void cns_call_main(cns_task *main) {{");
        line!(out, "    {main}({me});");
        line!(out, "}}");
    }
    if !has_stacks {
        line!(out, "\n#ifdef __wasm__");
        out += PAGE;
        match comes_back {
            true => {
                line!(out, "    int64_t left = cns_run_tasks(cns_call_main);");
                line!(out, "    if (left >= 0) return (double)left / 1000;");
            }
            false => line!(out, "    {main}({me});"),
        }
        line!(out, "    cns_finish();");
        line!(out, "    cns_close_page();");
        line!(out, "}}");
        line!(out, "#else");
    }
    line!(out, "\nstatic void cns_program(void) {{");
    line!(out, "    cns_begin();");
    match comes_back {
        true => line!(out, "    while (cns_run_tasks(cns_call_main) >= 0) {{}}"),
        false => line!(out, "    {main}({me});"),
    }
    line!(out, "    cns_finish();");
    line!(out, "}}\n");
    let params = match has_system {
        true => "int count, char **args",
        false => "void",
    };
    line!(out, "int main({params}) {{");
    if has_system {
        // Otherwise, it would end the program to write to somebody who is gone. Windows has nothing like that.
        line!(out, "#ifdef SIGPIPE");
        line!(out, "    signal(SIGPIPE, SIG_IGN);");
        line!(out, "#endif");
        line!(out, "    cns_know_arguments(count, args);");
    }
    line!(out, "#ifdef CNS_WATCH");
    line!(out, "    cns_simulate();");
    line!(out, "#endif");
    line!(out, "    return cns_start(cns_program);");
    line!(out, "}}");
    if !has_stacks {
        line!(out, "#endif");
    }
    out
}

/// How a page starts a program and lets it go on. The rest of the last function follows.
const PAGE: &str = "\
/* What the page calls if there were more calls than the browser can have. */
__attribute__((export_name(\"too_deep\"))) void cns_too_deep_for_page(void) {
    cns_had_too_many_calls();
}

/* And this if an error has ended JavaScript that the program has called. `why` is a text in memory of its own. */
__attribute__((export_name(\"failed\"))) void cns_failed_for_page(const char *why) {
    cns_had_an_error(why);
}

/* The page calls this again after as many milliseconds as it gives, until the program is over. */
__attribute__((export_name(\"run\"))) double cns_run(void) {
    static bool has_begun;
    if (!has_begun) {
        has_begun = true;
        cns_open_page();
#ifdef CNS_WATCH
        cns_simulate();
#endif
        cns_begin();
    }
";

/// What the files of C have in common.
struct All<'a> {
    bodies: &'a [Body],
    collections: &'a [Contents<'a>],
    made: &'a [Made],
    sources: &'a Sources,
    lines: Vec<Lines<'a>>,
    /// The name of each function in C.
    names: HashMap<FuncId, String>,
    /// The functions that go into the C for each file of the source, in their order there.
    functions: BTreeMap<usize, Vec<FuncId>>,
    /// The name of the C for a file.
    files: HashMap<usize, String>,
    /// Those that are called from another file.
    shared: BTreeSet<FuncId>,
    /// What `print` calls in a program that uses `std/bare`.
    show: Option<FuncId>,
    /// Whether the program starts tasks. Only then does a turn have to end.
    has_tasks: bool,
    /// Without one, the program shows where it is if the processor finds an error, as with a wrong address.
    has_system: bool,
    has_stacks: bool,
    is_for_godot: bool,
    /// The functions that can return early, as their task was stopped or has to wait. All that call one of them are here too.
    returns: HashSet<FuncId>,
    /// Those that can get to C or raw memory. As tasks, they stay in the first thread.
    stays: HashSet<FuncId>,
    /// The parameters that a function only looks at.
    lent: Lent,
}

impl<'a> All<'a> {
    /// `first` are those with which it begins.
    fn new(
        bodies: &'a [Body],
        collections: &'a [Contents<'a>],
        first: &[FuncId],
        is_for_godot: bool,
        sources: &'a Sources,
        used: &[FuncId],
        limits: NativeLimits,
    ) -> Self {
        let source = |func: FuncId| sources.index(bodies[func].name_span);
        // The numbers of functions change with every new one, but this order does not. Versions of
        // a generic function have the same place, and other names.
        let mut used = used.to_vec();
        used.sort_by_key(|&func| (bodies[func].name_span.start, &bodies[func].name));
        let show = show(bodies, sources);

        let mut taken = HashSet::from([START.to_string()]);
        taken.extend(COMMON.map(str::to_string));
        let mut files = HashMap::new();
        let mut names = HashMap::new();
        for &func in &used {
            let file = files.entry(source(func)).or_insert_with(|| {
                let name = Path::new(&sources.files()[source(func)].name);
                let name = plain(&name.file_stem().unwrap_or_default().to_string_lossy());
                new_name(&name, &mut taken)
            });
            // The start is one that nothing in C has.
            let name = format!("cns_f_{file}_{}", plain(&bodies[func].name));
            names.insert(func, name);
        }
        let mut taken = HashSet::new();
        for func in &used {
            let name = new_name(&names[func], &mut taken);
            names.insert(*func, name);
        }

        // Each file that calls them gets a copy. Otherwise, the C compiler could not put them into
        // the place of the call.
        let small = used.iter().filter(|func| !first.contains(func));
        let small: BTreeSet<FuncId> = small
            .copied()
            .filter(|&func| is_small(&bodies[func]))
            .collect();
        let mut functions: BTreeMap<usize, Vec<FuncId>> = BTreeMap::new();
        let mut shared: BTreeSet<FuncId> = first.iter().copied().collect();
        for &func in used.iter().filter(|func| !small.contains(func)) {
            functions.entry(source(func)).or_default().push(func);
            let mut called = calls(&bodies[func], show);
            called.retain(|&called| source(called) != source(func) && !small.contains(&called));
            shared.extend(called);
        }
        for functions in functions.values_mut() {
            let called: BTreeSet<FuncId> = functions
                .iter()
                .flat_map(|&func| calls(&bodies[func], show))
                .filter(|func| small.contains(func))
                .collect();
            functions.extend(used.iter().filter(|func| called.contains(func)));
        }
        let has_tasks = used.iter().any(|&func| spawns(&bodies[func]));
        let takes_steps = used.iter().copied();
        let takes_steps = takes_steps.filter(|&func| has_tasks && takes_steps_in(&bodies[func]));
        let returns = match has_tasks || limits.has_stacks {
            true => takes_steps.collect(),
            // The first task can have to wait, even if there are no others.
            false => leading_to(bodies, &used, show, |stmt| can_wait(&stmt.kind)),
        };
        All {
            lent: Lent::of(bodies, collections, &used, first, show),
            bodies,
            collections,
            made: &[],
            sources,
            has_tasks,
            has_system: limits.has_system,
            has_stacks: limits.has_stacks,
            is_for_godot,
            returns,
            stays: leading_to(bodies, &used, show, is_near_c),
            lines: sources.files().iter().map(Lines::new).collect(),
            names,
            functions,
            files,
            shared,
            show,
        }
    }

    /// Whether what another task gets is marked, so that both can count at the same moment, see `cns.h`. Without a
    /// system, there is only one core, and without stacks, only one thread.
    fn marks(&self) -> bool {
        self.has_tasks && self.has_system && self.has_stacks
    }

    /// Whether this function is called again after its task had to wait.
    fn comes_back(&self, func: FuncId) -> bool {
        !self.has_stacks && self.returns.contains(&func)
    }

    /// The C that calls a function again. It has taken over its arguments the first time.
    fn call_again(&self, func: FuncId) -> String {
        self.call(func, &vec!["0"; self.bodies[func].params].join(", "))
    }

    /// The C that calls a function. If the program has tasks, each function gets what belongs to the one it runs
    /// in, see `cns_here` in `cns.h`.
    fn call(&self, func: FuncId, args: &str) -> String {
        let name = &self.names[&func];
        match self.has_tasks {
            true => format!("{name}({})", with_me("cns_me", args)),
            false => format!("{name}({args})"),
        }
    }
}

/// What a function gets if the first one is this.
fn with_me(me: &str, others: &str) -> String {
    match others.is_empty() {
        true => me.to_string(),
        false => format!("{me}, {others}"),
    }
}

/// How many statements a function can have to be copied into other files. The C compiler would not
/// put a longer one into the place of a call anyway.
const SMALL: usize = 20;

/// How many bytes a function that calls no others can need without looking whether they are there.
const LARGE: usize = 16 << 10;

/// Whether to copy a function to where it is called. It must not call others, which would then
/// be needed there as well. With a loop in it, the call itself takes no time that matters.
fn is_small(body: &Body) -> bool {
    let calls_others = || statements(body).any(|stmt| calls_others(&stmt.kind));
    statements(body).count() <= SMALL && !calls_others() && !has_loop(body)
}

/// All that can be reached.
fn statements(body: &Body) -> impl Iterator<Item = &Stmt> {
    let blocks = reachable(&body.blocks, &skip_empty(&body.blocks));
    blocks.into_iter().flat_map(|id| &body.blocks[id].stmts)
}

fn has_loop(body: &Body) -> bool {
    let next = skip_empty(&body.blocks);
    let blocks = reachable(&body.blocks, &next);
    // Every loop has a way back to a block that comes before it, or to itself.
    let place = |id: BlockId| blocks.iter().position(|&block| block == id);
    let goes_back = |&id: &BlockId| match redirect(&body.blocks[id].end, &next) {
        Terminator::Goto(to) => place(to) <= place(id),
        Terminator::Branch { yes, no, .. } => place(yes).min(place(no)) <= place(id),
        _ => false,
    };
    blocks.iter().any(goes_back)
}

fn spawns(body: &Body) -> bool {
    statements(body).any(|stmt| matches!(stmt.kind, StmtKind::Spawn { .. }))
}

fn is_for_tasks(stmt: &StmtKind) -> bool {
    can_wait(stmt)
        || matches!(
            stmt,
            StmtKind::OpenScope { .. }
                | StmtKind::CancelScope
                | StmtKind::Cancel(_)
                | StmtKind::Assign(_, Rvalue::Channel(_))
        )
}

/// Whether the task can have to wait here. Using a Channel or starting a task is also a step, so a turn can end with any of them.
fn can_wait(stmt: &StmtKind) -> bool {
    match stmt {
        StmtKind::Native { func, .. } => func.can_wait(),
        StmtKind::JoinScope
        | StmtKind::Spawn { .. }
        | StmtKind::Wait { .. }
        | StmtKind::WaitAtMost { .. }
        | StmtKind::Sleep(_)
        | StmtKind::Send { .. }
        | StmtKind::Receive { .. }
        | StmtKind::Close(_) => true,
        _ => false,
    }
}

/// Whether a turn can end in this function, if the program has tasks. These are the places where
/// it does in the VM, so both take turns in the same order.
fn takes_steps_in(body: &Body) -> bool {
    let takes_steps = |stmt: &Stmt| match &stmt.kind {
        StmtKind::Call { .. } | StmtKind::Sort { .. } => true,
        StmtKind::Native { func, .. } => func.can_wait() || !func.effects().is_empty(),
        kind => is_for_tasks(kind),
    };
    statements(body).any(takes_steps) || has_loop(body)
}

/// Whether this gets to C, Godot or raw memory.
fn is_near_c(stmt: &Stmt) -> bool {
    match &stmt.kind {
        StmtKind::CallC(_) | StmtKind::Godot(_) => true,
        StmtKind::Native { func, .. } => func.effects().contains(&Effect::Raw),
        _ => false,
    }
}

/// The functions with a statement like this, and those that get there by calling others. What they start as a task is one of
/// its own.
fn leading_to(
    bodies: &[Body],
    used: &[FuncId],
    show: Option<FuncId>,
    is_it: impl Fn(&Stmt) -> bool,
) -> HashSet<FuncId> {
    let calls_one = |body: &Body, found: &HashSet<FuncId>| {
        let calls = statements(body).filter(|stmt| !matches!(stmt.kind, StmtKind::Spawn { .. }));
        let mut called = calls.flat_map(|stmt| called_by(&stmt.kind, show));
        called.any(|func| found.contains(&func))
    };
    let first = used.iter().copied();
    let first = first.filter(|&func| statements(&bodies[func]).any(&is_it));
    let mut found: HashSet<FuncId> = first.collect();
    loop {
        let more = used.iter().copied().filter(|func| !found.contains(func));
        let more: Vec<FuncId> = more
            .filter(|&func| calls_one(&bodies[func], &found))
            .collect();
        if more.is_empty() {
            return found;
        }
        found.extend(more);
    }
}

/// The functions that this one calls, or starts as a task. Each can be there several times.
fn calls(body: &Body, show: Option<FuncId>) -> Vec<FuncId> {
    let called = statements(body).flat_map(|stmt| called_by(&stmt.kind, show));
    called.collect()
}

fn called_by(stmt: &StmtKind, show: Option<FuncId>) -> Vec<FuncId> {
    match stmt {
        StmtKind::Call { func, .. } | StmtKind::Spawn { func, .. } => vec![*func],
        // It gets these, and can call them.
        StmtKind::CallC(call) => call.functions().collect(),
        // So does the library here, to show an error.
        StmtKind::Native { func, .. } if *func == Native::SetPrinter => show.into_iter().collect(),
        _ => Vec::new(),
    }
}

fn calls_others(stmt: &StmtKind) -> bool {
    let sets_printer = matches!(
        stmt,
        StmtKind::Native {
            func: Native::SetPrinter,
            ..
        }
    );
    sets_printer || !called_by(stmt, None).is_empty()
}

/// The function in `std/bare` for `print`, if the program has that module.
fn show(bodies: &[Body], sources: &Sources) -> Option<FuncId> {
    let is_bare = |body: &Body| sources.files()[sources.index(body.name_span)].name == "<std/bare>";
    let is_it = |body: &Body| body.name == "show" && is_bare(body);
    bodies.iter().position(is_it)
}

/// A text as a part of a name in C.
fn plain(text: &str) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
    text.chars().take(60).map(plain).collect()
}

/// This name, or one with a number at the end if it is taken. Some systems do not know files
/// apart that only differ in capital letters.
fn new_name(name: &str, taken: &mut HashSet<String>) -> String {
    let mut new = name.to_string();
    let mut count = 1;
    while !taken.insert(new.to_lowercase()) {
        count += 1;
        new = format!("{name}_{count}");
    }
    new
}

/// The functions that the first ones lead to, or an error if one of them needs tasks and there are none on
/// this processor.
fn used(
    bodies: &[Body],
    first: &[FuncId],
    sources: &Sources,
    has_stacks: bool,
) -> Result<Vec<FuncId>, Vec<Diagnostic>> {
    let has_tasks = HAS_TASKS || !has_stacks;
    let show = show(bodies, sources);
    let in_std = |span: Span| is_std(&sources.files()[sources.index(span)].name);
    let mut seen = vec![false; bodies.len()];
    first.iter().for_each(|&func| seen[func] = true);
    // Each with the place where the program called the standard library, if it did.
    let mut work: Vec<(FuncId, Option<Span>)> = first.iter().map(|&func| (func, None)).collect();
    let mut order = Vec::new();
    let mut missing: Option<Span> = None;
    while let Some((func, called)) = work.pop() {
        order.push(func);
        let body = &bodies[func];
        for stmt in statements(body) {
            let at = called.unwrap_or(stmt.span);
            if is_for_tasks(&stmt.kind) && !has_tasks {
                let first = missing.filter(|known| known.start < at.start);
                missing = Some(first.unwrap_or(at));
            }
            for func in called_by(&stmt.kind, show) {
                if !std::mem::replace(&mut seen[func], true) {
                    let is_in_std = in_std(bodies[func].name_span);
                    work.push((func, is_in_std.then_some(at)));
                }
            }
        }
    }
    let Some(span) = missing else {
        order.sort_unstable();
        return Ok(order);
    };
    let message =
        "native programs cannot use tasks, HTTP, databases or the input on this processor yet";
    let error = Diagnostic::new("E0701", span, message, "needed here").help("`cns run` can");
    Err(vec![error])
}

/// The name of a function of the library in C: `cns_to_upper` for `ToUpper`.
fn native_name(func: Native) -> String {
    let mut name = "cns".to_string();
    for c in format!("{func:?}").chars() {
        if c.is_ascii_uppercase() {
            name.push('_');
        }
        name.push(c.to_ascii_lowercase());
    }
    name
}

/// Declares a function of the library. It gets the types of the Lists that it makes, then its
/// arguments, and then where the results go. If there is only one, that is returned. Those for which a
/// task can have to wait return whether that is so, and then try again.
fn declare(func: Native) -> String {
    let ty = |form: Form| match form {
        Form::Int => "int64_t ",
        Form::Float => "double ",
        Form::Bool => "bool ",
        Form::Str | Form::Bytes => "cns_text *",
        _ => "void *",
    };
    let results = func.results();
    let made = results.iter().filter(|form| is_collection(**form));
    let mut params: Vec<String> = made.map(|_| "const cns_kind *".to_string()).collect();
    params.extend(func.params().iter().map(|&form| match form.is_object() {
        true => format!("const {}", ty(form)),
        false => ty(form).to_string(),
    }));
    let result = match results {
        [form] if !func.can_wait() => ty(*form),
        _ => {
            params.extend(results.iter().map(|&form| format!("{}*", ty(form))));
            if func.can_wait() { "bool " } else { "void " }
        }
    };
    if params.is_empty() {
        params.push("void".to_string());
    }
    format!("{result}{}({});", native_name(func), params.join(", "))
}

fn is_collection(form: Form) -> bool {
    form.is_object() && ![Form::Str, Form::Bytes].contains(&form)
}

/// A text of C, with the quotes. Everything that could mean something there is written as a
/// number.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for byte in text.bytes() {
        match byte {
            // `??` starts another character in old versions of C.
            b' '..=b'~' if !matches!(byte, b'"' | b'\\' | b'?') => out.push(byte.into()),
            // Always three digits, so that one after it does not count as well.
            _ => {
                let _ = write!(out, "\\{byte:03o}");
            }
        }
    }
    out.push('"');
    out
}

/// The C for a file of the source.
struct File<'a> {
    all: &'a All<'a>,
    /// The Lists and Maps that it uses. Their names in C have the position here, and are only
    /// known in this file.
    collections: Vec<usize>,
    /// The number of each String in the source.
    texts: HashMap<String, usize>,
    /// That of each Array that is there from the start, by where it is.
    tables: HashMap<*const Table, usize>,
    /// The C for these, and for the places in functions.
    constants: String,
    /// The functions of the library that it calls, with their declarations.
    natives: BTreeMap<String, String>,
    /// The functions that call what it starts as tasks, by their names.
    starts: BTreeMap<String, String>,
    /// What it asks Godot for, by the C that says what that is. Each has a number.
    asked: HashMap<String, usize>,
    /// What it gives Godot or gets, and its own C says what that is. These are positions in `All::made`.
    made: BTreeSet<usize>,
}

impl<'a> File<'a> {
    fn new(all: &'a All<'a>) -> Self {
        File {
            all,
            collections: Vec::new(),
            texts: HashMap::new(),
            tables: HashMap::new(),
            constants: String::new(),
            natives: BTreeMap::new(),
            starts: BTreeMap::new(),
            asked: HashMap::new(),
            made: BTreeSet::new(),
        }
    }

    fn code(mut self, functions: &[FuncId]) -> String {
        let bodies = self.all.bodies;
        let mut known: Vec<FuncId> = functions.to_vec();
        let show = self.all.show;
        for func in functions
            .iter()
            .flat_map(|&func| calls(&bodies[func], show))
        {
            if !known.contains(&func) {
                known.push(func);
            }
        }
        for &func in functions {
            for &ty in &bodies[func].locals {
                self.collect(ty);
            }
        }
        self.collect_from(&known);
        let code: Vec<String> = functions.iter().map(|&func| self.function(func)).collect();

        let mut out = self.head(&known);
        for start in self.starts.values() {
            out.push('\n');
            out += start;
        }
        // Last, as the lines after them would count as those of the source.
        for function in code {
            out.push('\n');
            out += &function;
        }
        out
    }

    /// The same as `collect` for what these functions get and give.
    fn collect_from(&mut self, functions: &[FuncId]) {
        for &func in functions {
            let body = &self.all.bodies[func];
            for &ty in body.locals[..body.params].iter().chain(&body.results) {
                self.collect(ty);
            }
        }
    }

    /// What comes before the functions of a file. `known` are all that it has or calls.
    fn head(&self, known: &[FuncId]) -> String {
        let bodies = self.all.bodies;
        let mut out = String::from(HEAD);
        if !self.all.marks() {
            out += ONE_TASK;
        }
        if !self.all.has_tasks {
            out += NO_TASKS;
        }
        out += match self.all.is_for_godot {
            true => INCLUDE_GODOT,
            false => INCLUDE,
        };
        self.lists(&mut out);
        for &func in known {
            let types = &bodies[func].results;
            if types.len() > 1 {
                line!(out, "typedef struct {{");
                for (i, ty) in types.iter().enumerate() {
                    line!(out, "    {}p{i};", self.ty(*ty));
                }
                line!(out, "}} R_{};", self.all.names[&func]);
            }
        }
        out.push('\n');
        for declaration in self.natives.values() {
            line!(out, "{declaration}");
        }
        out += &self.constants;
        out.push('\n');
        for &func in known {
            line!(out, "{};", self.signature(func));
        }
        out
    }

    /// Gives a type its place in `collections`, with all that can be in it.
    fn collect(&mut self, ty: Ty) {
        if let Ty::Collection(idx) = ty
            && !self.collections.contains(&idx.idx())
        {
            self.collections.push(idx.idx());
            for &part in self.all.collections[idx.idx()].parts {
                self.collect(part);
            }
        }
    }

    /// The name of the function that the library calls to print, which only knows the text.
    fn printer(&mut self, show: FuncId) -> String {
        let name = &self.all.names[&show];
        if !self.all.has_tasks {
            return name.clone();
        }
        let printer = format!("cns_print_{name}");
        let code = format!(
            "static void {printer}(cns_text *text) {{\n    {name}(cns_mine(), text);\n}}\n"
        );
        self.starts.insert(printer.clone(), code);
        printer
    }

    /// The number of a List or Map in this file.
    fn number(&self, idx: CollectionIdx) -> usize {
        let mut known = self.collections.iter();
        let found = known.position(|&known| known == idx.idx());
        found.expect("`code` collected all of them")
    }

    /// The type of a value in C, such that a name can follow.
    fn ty(&self, ty: Ty) -> String {
        match ty {
            Ty::Int => "int64_t ".to_string(),
            Ty::Float => "double ".to_string(),
            Ty::Bool => "bool ".to_string(),
            // Both are the same in C.
            Ty::Str | Ty::Bytes => "cns_text *".to_string(),
            Ty::Collection(idx) => format!("L{} *", self.number(idx)),
        }
    }

    fn result(&self, func: FuncId) -> String {
        match self.all.bodies[func].results[..] {
            [] => "void ".to_string(),
            [ty] => self.ty(ty),
            _ => format!("R_{} ", self.all.names[&func]),
        }
    }

    fn signature(&self, func: FuncId) -> String {
        let body = &self.all.bodies[func];
        let params = body.locals[..body.params].iter().enumerate();
        let params: Vec<String> = params
            .map(|(i, ty)| {
                let name = if ty.is_object() { 'a' } else { 'v' };
                format!("{}{name}{i}", self.ty(*ty))
            })
            .collect();
        let params = match (self.all.has_tasks, params.is_empty()) {
            (true, _) => with_me("cns_here *cns_me", &params.join(", ")),
            (false, true) => "void".to_string(),
            (false, false) => params.join(", "),
        };
        let word = match self.all.shared.contains(&func) {
            true => "",
            false => "static ",
        };
        let name = &self.all.names[&func];
        format!("{word}{}{name}({params})", self.result(func))
    }

    /// Defines the Lists and Maps of this file.
    fn lists(&self, out: &mut String) {
        // They can be in each other.
        for id in 0..self.collections.len() {
            line!(out, "typedef struct L{id} L{id};");
        }
        for (id, &collection) in self.collections.iter().enumerate() {
            let Contents { parts, kind } = &self.all.collections[collection];
            let key = match *kind {
                Kind::Map(key) => Some(key),
                _ => None,
            };
            line!(out, "\ntypedef struct {{");
            if key.is_some() {
                line!(out, "    cns_entry entry;");
            }
            // The first value of a key is in `entry`.
            for (i, ty) in key.iter().flat_map(|key| key.iter().enumerate().skip(1)) {
                line!(out, "    {}k{i};", self.ty(*ty));
            }
            for (i, ty) in parts.iter().enumerate() {
                let stored = match kind {
                    Kind::List(stored) | Kind::Array(_, stored) => stored[i],
                    _ => Stored::Slot,
                };
                match stored {
                    Stored::Slot => line!(out, "    {}p{i};", self.ty(*ty)),
                    Stored::Whole(of) => line!(out, "    {} p{i};", c_type(of)),
                    Stored::Float32 => line!(out, "    float p{i};"),
                }
            }
            line!(out, "}} E{id};");
            line!(out, "struct L{id} {{");
            match kind {
                Kind::Map(_) => line!(out, "    union {{ cns_list head; cns_map map; }};"),
                Kind::Task => line!(out, "    union {{ cns_list head; cns_handle handle; }};"),
                Kind::Channel => line!(out, "    union {{ cns_list head; cns_channel channel; }};"),
                Kind::Link | Kind::Object => {
                    line!(out, "    union {{ cns_list head; cns_link link; }};");
                }
                Kind::List(_) | Kind::Array(..) => line!(out, "    cns_list head;"),
            }
            if !matches!(kind, Kind::Channel) {
                line!(out, "    E{id} items[];");
            }
            line!(out, "}};");
            let objects = parts.iter().enumerate().filter(|(_, ty)| ty.is_object());
            let objects: Vec<(usize, Ty)> = objects.map(|(i, ty)| (i, *ty)).collect();
            let texts = key.iter().flat_map(|key| key.iter().enumerate());
            let texts = texts.filter(|(_, ty)| is_text(**ty));
            let texts: Vec<String> = texts.map(|(i, ty)| key_part(i, *ty)).collect();
            let has_objects = !objects.is_empty() || !texts.is_empty();
            // Nobody makes a copy of the others.
            let is_copied = matches!(kind, Kind::List(_) | Kind::Array(..) | Kind::Map(_));
            // What a task sends or gives is marked before it gets into one of the others.
            let is_marked = is_copied && self.all.marks();
            for verb in ["share", "drop", "mark"] {
                let is_needed = match verb {
                    "share" => is_copied,
                    "mark" => is_marked,
                    _ => true,
                };
                if !has_objects || !is_needed {
                    continue;
                }
                line!(out, "static void cns_{verb}{id}(cns_list *head) {{");
                line!(out, "    L{id} *list = (L{id} *)head;");
                let count = if key.is_some() {
                    "list->map.used"
                } else {
                    "head->size"
                };
                line!(out, "    for (int64_t i = 0; i < {count}; i++) {{");
                match kind {
                    Kind::Channel => {
                        line!(
                            out,
                            "        E{id} *item = cns_channel_item(&list->channel, i);"
                        );
                    }
                    _ => line!(out, "        E{id} *item = &list->items[i];"),
                }
                if key.is_some() {
                    line!(out, "        if (!item->entry.there) continue;");
                }
                for text in &texts {
                    line!(out, "        cns_{verb}_text(item->{text});");
                }
                for &(i, ty) in &objects {
                    let kind = if is_text(ty) { "_text" } else { "" };
                    line!(out, "        cns_{verb}{kind}(item->p{i});");
                }
                line!(out, "    }}");
                line!(out, "}}");
            }
            let function = |verb: &str, is_there: bool| match has_objects && is_there {
                true => format!("cns_{verb}{id}"),
                false => "0".to_string(),
            };
            let functions = [
                function("share", is_copied),
                function("drop", true),
                function("mark", is_marked),
            ];
            let functions = functions.join(", ");
            let nests = objects.iter().any(|(_, ty)| !is_text(*ty));
            let form = match kind {
                Kind::List(_) | Kind::Array(..) => "LIST",
                Kind::Link => "LINK",
                Kind::Object => "IN_GODOT",
                Kind::Map(_) => "MAP",
                Kind::Task => "TASK",
                Kind::Channel => "CHANNEL",
            };
            line!(
                out,
                "static const cns_kind cns_kind{id} = \
                 {{sizeof(E{id}), {functions}, {nests}, CNS_{form}}};"
            );
            // All empty ones are this one, until something is added. Nothing ever comes out of
            // such a Channel, and nobody ends such a task.
            let head = format!(".head = {{.refs = CNS_FIXED, .kind = &cns_kind{id}}}");
            let empty = match kind {
                Kind::Channel => format!(".channel = {{{head}, .most = 1, .closed = true}}"),
                _ => head,
            };
            line!(out, "CNS_CONSTANT L{id} cns_empty{id} = {{{empty}}};");
            if let Some(key @ [_, _, ..]) = key {
                self.find(id, key, out);
            }
        }
    }

    /// Defines the function that finds a key of several values in a Map. For the others, there is
    /// one in `cns.c`.
    fn find(&self, id: usize, key: &[Ty], out: &mut String) {
        let params = key.iter().enumerate();
        let params = params.map(|(i, ty)| format!("{}k{i}, ", self.ty(*ty)));
        let params: String = params.collect();
        let same = key.iter().enumerate().map(|(i, &ty)| {
            let part = format!("all->items[at].{}", key_part(i, ty));
            match ty {
                Ty::Str | Ty::Bytes => format!("cns_same_text({part}, k{i})"),
                _ => format!("{part} == k{i}"),
            }
        });
        let same: Vec<String> = same.collect();
        line!(
            out,
            "static __attribute__((unused)) int64_t cns_find{id}(const cns_map *map, {params}uint32_t \
             hash) {{"
        );
        line!(out, "    const L{id} *all = (const L{id} *)map;");
        line!(out, "    CNS_SEARCH(map, hash, {});", same.join(" && "));
        line!(out, "}}");
    }

    /// The C for a String that is in the source.
    fn text(&mut self, text: &str) -> String {
        let next = self.texts.len();
        let id = *self.texts.entry(text.to_string()).or_insert(next);
        if id == next {
            // The zero that C adds at the end does not count.
            line!(
                self.constants,
                "CNS_CONSTANT struct {{ int64_t refs, size, length; char bytes[{}]; }} cns_t{id} = \
                 {{CNS_FIXED, {}, {}, {}}};",
                text.len() + 1,
                text.len(),
                text.chars().count(),
                quoted(text)
            );
        }
        format!("(cns_text *)&cns_t{id}")
    }

    /// The C for an Array that is there from the start.
    fn table(&mut self, table: &Rc<Table>) -> String {
        let of = self.number(table.of);
        if table.size == 0 {
            return format!("(L{of} *)&cns_empty{of}");
        }
        if let Some(id) = self.tables.get(&Rc::as_ptr(table)) {
            return format!("(L{of} *)&cns_c{id}");
        }
        let values = table.values.iter().map(|value| match value {
            Value::Int(n) => c_int(*n),
            Value::Float(n) => c_float(*n),
            Value::Bool(is) => is.to_string(),
            Value::Str(text) => self.text(text),
            Value::Table(table) => self.table(table),
        });
        let values: Vec<String> = values.collect();
        let width = self.all.collections[table.of.idx()].parts.len();
        let elements: Vec<String> = values
            .chunks(width)
            .map(|parts| format!("{{{}}}", parts.join(", ")))
            .collect();
        let id = self.tables.len();
        let size = table.size;
        let out = &mut self.constants;
        line!(
            out,
            "CNS_CONSTANT struct {{ cns_list head; E{of} items[{size}]; }} cns_c{id} = \
             {{{{.refs = CNS_FIXED, .size = {size}, .room = {size}, .kind = &cns_kind{of}}}, {{"
        );
        match &elements[..] {
            [one] => line!(out, "    [0 ... {}] = {one}", size - 1),
            all => {
                for some in all.chunks(16) {
                    line!(out, "    {},", some.join(", "));
                }
            }
        }
        line!(out, "}}}};");
        self.tables.insert(Rc::as_ptr(table), id);
        format!("(L{of} *)&cns_c{id}")
    }

    fn function(&mut self, func: FuncId) -> String {
        let body = &self.all.bodies[func];
        let next = skip_empty(&body.blocks);
        let order = reachable(&body.blocks, &next);
        let source = self.all.sources.index(body.name_span);
        let all = self.all;
        let mut emitter = Emitter {
            is_view: views(all.bodies, all.collections, func, &order, &all.lent),
            name: self.all.names[&func].clone(),
            file: self,
            body,
            source,
            out: String::new(),
            places: Vec::new(),
            known: HashMap::new(),
            line: 0,
            calls: false,
            values: 0,
            others: 0,
            stops: false,
            points: 0,
            sent: Vec::new(),
            order: order.iter().enumerate().map(|(i, &id)| (id, i)).collect(),
        };
        for (i, &id) in order.iter().enumerate() {
            let end = redirect(&body.blocks[id].end, &next);
            emitter.block(id, &body.blocks[id], end, order.get(i + 1).copied());
        }
        emitter.finish(func)
    }
}

/// Whether these are bytes in a row, as in a String. In C, both are a `cns_text`.
fn is_text(ty: Ty) -> bool {
    matches!(ty, Ty::Str | Ty::Bytes)
}

/// Where an entry of a Map has a value of its key.
fn key_part(index: usize, ty: Ty) -> String {
    match (index, ty) {
        (0, Ty::Str | Ty::Bytes) => "entry.key.text".to_string(),
        (0, _) => "entry.key.number".to_string(),
        _ => format!("k{index}"),
    }
}

/// Writes the C for one function.
struct Emitter<'a, 'p> {
    file: &'a mut File<'p>,
    /// What the function is called in C.
    name: String,
    body: &'a Body,
    /// The file it is in.
    source: usize,
    /// Which locals only look at an object, see `views.rs`. Nothing is counted or freed for them.
    is_view: Vec<bool>,
    out: String,
    /// The places in the source where it can stop, or that are shown because of a call.
    places: Vec<Pos>,
    /// The number of each of them.
    known: HashMap<(u32, u32), usize>,
    /// The line in the source of the last statement.
    line: u32,
    /// Whether it calls other functions of the program.
    calls: bool,
    /// How many values it needs memory for, besides those in locals.
    values: usize,
    /// How many bytes have to be left for Godot.
    others: usize,
    /// Whether it can end early because the task was stopped.
    stops: bool,
    /// At how many points it can go on after its task had to wait.
    points: usize,
    /// The types of the variables that hold a copy of what it sends to a Channel.
    sent: Vec<Ty>,
    /// The position of each block.
    order: HashMap<BlockId, usize>,
}

impl Emitter<'_, '_> {
    /// The number of a place in the source.
    fn place(&mut self, span: Span) -> usize {
        let pos = self.file.all.lines[self.source].pos(span);
        *self.known.entry((pos.line, pos.col)).or_insert_with(|| {
            self.places.push(pos);
            self.places.len() - 1
        })
    }

    /// Notes where the function is, for something that may stop the program elsewhere.
    fn at(&mut self, span: Span) {
        let place = self.place(span);
        line!(self.out, "    frame.at = {place};");
    }

    /// Whether this is a List, and not a String.
    fn list(&self, local: LocalId) -> Option<CollectionIdx> {
        match self.body.locals[local] {
            Ty::Collection(idx) => Some(idx),
            _ => None,
        }
    }

    /// The number of the type of a List, and the types of the parts of its elements.
    fn parts(&self, list: LocalId) -> (usize, Vec<Ty>) {
        let id = self.list(list).expect("only lists have elements");
        let parts = self.file.all.collections[id.idx()].parts;
        (self.file.number(id), parts.to_vec())
    }

    /// The types of the values in a key, if this is a Map.
    fn key_types(&self, local: LocalId) -> Option<Vec<Ty>> {
        match self.file.all.collections[self.list(local)?.idx()].kind {
            Kind::Map(key) => Some(key.to_vec()),
            _ => None,
        }
    }

    /// The hash of a key, and the position of its entry in a Map, or -1.
    fn search(&self, map: LocalId, key: &[LocalId]) -> (String, String) {
        let form = |key: LocalId| match self.body.locals[key] {
            Ty::Str | Ty::Bytes => "text",
            _ => "number",
        };
        let hash = |key: LocalId| format!("cns_hash_{}(v{key})", form(key));
        if let &[key] = key {
            return (
                hash(key),
                format!("cns_find_{}(&v{map}->map, v{key}, ", form(key)),
            );
        }
        let hashes = key.iter().map(|&key| hash(key));
        let all = hashes.reduce(|all, next| format!("cns_hash_both({all}, {next})"));
        let id = self
            .file
            .number(self.list(map).expect("only Maps have keys"));
        let values: String = key.iter().map(|key| format!("v{key}, ")).collect();
        (
            all.unwrap_or_default(),
            format!("cns_find{id}(&v{map}->map, {values}"),
        )
    }

    /// What to store somewhere else. A List is moved there, and a String is shared, as is what this
    /// local only looks at. `moved` gets the C that has to come afterwards. Until then, nothing may
    /// stop the program.
    fn give(&self, local: LocalId, moved: &mut String) -> String {
        match self.body.locals[local] {
            Ty::Collection(_) if !self.is_view[local] => {
                let _ = write!(moved, " v{local} = 0;");
                format!("v{local}")
            }
            _ => self.shared(local),
        }
    }

    /// A value for somebody else, while this local keeps it.
    fn shared(&self, local: LocalId) -> String {
        share(self.body.locals[local], &format!("v{local}"))
    }

    /// Writes a value to a local, and frees what was there.
    fn set(&mut self, dst: LocalId, value: &str) {
        let ty = self.body.locals[dst];
        match ty.is_object() && !self.is_view[dst] {
            // The old one is freed last, as the new one may be a part of it.
            true => {
                let drop = drop(ty, "old");
                let ty = self.file.ty(ty);
                line!(
                    self.out,
                    "    {{ {ty}old = v{dst}; v{dst} = {value}; {drop} }}"
                );
            }
            false => line!(self.out, "    v{dst} = {value};"),
        }
    }

    /// Lets other tasks have their turn before a step, if there can be any.
    fn steps(&mut self, count: &str) {
        if self.file.all.has_tasks {
            self.or_leave(&format!("cns_steps(cns_me, {count})"));
        }
    }

    /// If the task has to wait in what comes next, it later goes on here. Nothing that has to be freed may be between the
    /// variables of the function and this.
    fn comes_back_here(&mut self) {
        if !self.file.all.has_stacks {
            line!(self.out, "back{}:;", self.points);
            self.points += 1;
        }
    }

    /// Leaves the function if this is true, because the task was stopped or has to wait. Then it later goes on at the last point.
    fn leave_if(&mut self, condition: &str) {
        self.stops = true;
        match self.points {
            0 => line!(self.out, "    if ({condition}) goto stopped;"),
            next => line!(
                self.out,
                "    if ({condition}) {{ point = {}; goto leaves; }}",
                next - 1
            ),
        }
    }

    /// The same for something that says whether that is so, and that can be asked again.
    fn or_leave(&mut self, condition: &str) {
        self.comes_back_here();
        self.leave_if(condition);
    }

    /// For what does not say it.
    fn unless_stopped(&mut self) {
        self.leave_if("cns_rare(cns_me->stopping)");
    }

    /// Goes on with another block. In a loop, that is a step.
    fn go_to(&mut self, from: BlockId, to: BlockId) {
        if self.order[&to] <= self.order[&from] {
            self.steps("1");
        }
        line!(self.out, "    goto b{to};");
    }

    fn block(&mut self, id: BlockId, block: &Block, end: Terminator, next: Option<BlockId>) {
        line!(self.out, "b{id}:;");
        for stmt in &block.stmts {
            self.source_line(stmt.span);
            self.stmt(stmt);
        }
        self.source_line(block.end_span);
        match end {
            Terminator::Goto(to) if next == Some(to) => {}
            Terminator::Goto(to) => self.go_to(id, to),
            Terminator::Branch { cond, yes, no } => {
                line!(self.out, "    if (v{cond}) {{");
                self.go_to(id, yes);
                line!(self.out, "    }}");
                if next != Some(no) {
                    self.go_to(id, no);
                }
            }
            Terminator::Return(values) => self.give_back(&values),
            Terminator::Fail(condition) => {
                let text = self.file.all.lines[self.source].text(condition);
                let text = self.file.text(&text);
                let place = self.place(block.end_span);
                line!(self.out, "    cns_stop({place}, cns_not_true({text}));");
            }
            Terminator::Stop { .. } => unreachable!("native programs have no tests"),
            Terminator::Open => unreachable!("reachable blocks are finished"),
        }
    }

    /// Says which line of the source comes next.
    fn source_line(&mut self, span: Span) {
        let line = self.file.all.lines[self.source].pos(span).line;
        if line != self.line {
            self.line = line;
            let file = &self.file.all.sources.files()[self.source].name;
            line!(self.out, "#line {line} {}", quoted(file));
        }
    }

    fn give_back(&mut self, values: &[LocalId]) {
        for (i, &value) in values.iter().enumerate() {
            let to = match values.len() {
                1 => "result".to_string(),
                _ => format!("result.p{i}"),
            };
            // What is given back twice has to be counted twice.
            let again = values[i + 1..].contains(&value);
            if again || self.is_view[value] {
                line!(self.out, "    {to} = {};", self.shared(value));
                continue;
            }
            line!(self.out, "    {to} = v{value};");
            if self.body.locals[value].is_object() {
                line!(self.out, "    v{value} = 0;");
            }
        }
        line!(self.out, "    goto leave;");
    }

    /// Fails unless there is an element at this position. In a Map, that was looked up before.
    fn check(&mut self, list: LocalId, at: LocalId, span: Span) {
        if self.key_types(list).is_some() {
            return;
        }
        let (place, size) = (self.place(span), self.size(list));
        line!(
            self.out,
            "    if (cns_rare((uint64_t)v{at} >= (uint64_t){size})) \
             cns_stop({place}, cns_no_position(v{at}, {size}));"
        );
    }

    /// How many elements a List or Array has.
    fn size(&self, list: LocalId) -> String {
        match self.array_size(list) {
            Some(size) => format!("INT64_C({size})"),
            None => format!("v{list}->head.size"),
        }
    }

    /// The same, if it is an Array.
    fn array_size(&self, list: LocalId) -> Option<usize> {
        match self.file.all.collections[self.list(list)?.idx()].kind {
            Kind::Array(size, _) => Some(size),
            _ => None,
        }
    }

    /// Makes sure that a change of this List or Map does not show elsewhere.
    fn own(&mut self, list: LocalId, span: Span) {
        let place = self.place(span);
        let form = if self.key_types(list).is_some() {
            "_map"
        } else {
            ""
        };
        line!(self.out, "    cns_own{form}(v{list}, {place});");
    }

    /// The same, before an element is added.
    fn make_room(&mut self, list: LocalId, span: Span) {
        let place = self.place(span);
        line!(self.out, "    cns_make_room(v{list}, {place});");
    }

    fn stmt(&mut self, stmt: &Stmt) {
        let span = stmt.span;
        match &stmt.kind {
            StmtKind::Assign(dst, value) => self.assign(*dst, value, span),
            StmtKind::Clear(local) if self.is_view[*local] => {}
            StmtKind::Clear(local) => {
                let drop = drop(self.body.locals[*local], &format!("v{local}"));
                line!(self.out, "    {drop} v{local} = 0;");
            }
            StmtKind::Print(src) => {
                self.at(span);
                let form = match self.body.locals[*src] {
                    Ty::Int => "int",
                    Ty::Float => "float",
                    Ty::Bool => "bool",
                    Ty::Str => "text",
                    Ty::Bytes | Ty::Collection(_) => unreachable!("these have no text form"),
                };
                line!(self.out, "    cns_print_{form}(v{src});");
            }
            StmtKind::Call {
                func,
                args,
                results,
            } => self.call(*func, args, results, span),
            StmtKind::SetPart { to, at, part, src } => {
                self.check(*to, *at, span);
                self.own(*to, span);
                self.mark_for(*to, &[*src]);
                self.replace(&format!("v{to}->items[v{at}].p{part}"), *src);
            }
            StmtKind::Put { map, key, values } => {
                self.at(span);
                let (hash, search) = self.search(*map, key);
                line!(self.out, "    {{ uint32_t hash = {hash};");
                line!(self.out, "    int64_t at = {search}hash);");
                line!(self.out, "    if (at < 0) {{");
                let form = match self.body.locals[key[0]] {
                    Ty::Str | Ty::Bytes => "text",
                    _ => "number",
                };
                line!(
                    self.out,
                    "    v{map} = (void *)cns_add_entry(&v{map}->map, (cns_key){{.{form} = v{}}}, \
                     hash);",
                    key[0]
                );
                line!(self.out, "    at = v{map}->map.used - 1;");
                self.mark_for(*map, key);
                for (i, part) in key.iter().enumerate() {
                    if i > 0 {
                        line!(self.out, "    v{map}->items[at].k{i} = v{part};");
                    }
                    // Only once it is there.
                    if is_text(self.body.locals[*part]) {
                        line!(self.out, "    cns_share_text(v{part});");
                    }
                }
                // Nothing is there yet that would have to be freed.
                for (i, &value) in values.iter().enumerate() {
                    if self.body.locals[value].is_object() {
                        line!(self.out, "    v{map}->items[at].p{i} = 0;");
                    }
                }
                line!(self.out, "    }}");
                self.own(*map, span);
                self.mark_for(*map, values);
                for (i, &value) in values.iter().enumerate() {
                    self.replace(&format!("v{map}->items[at].p{i}"), value);
                }
                line!(self.out, "    }}");
            }
            StmtKind::Push {
                list,
                values,
                has_room,
            } => {
                if !has_room {
                    self.make_room(*list, span);
                }
                let to = format!("v{list}->items[v{list}->head.size]");
                self.mark_for(*list, values);
                self.fill(&to, values);
                line!(self.out, "    v{list}->head.size++;");
            }
            StmtKind::Insert { list, at, values } => {
                // One past the last element is fine here: that adds it at the end.
                let place = self.place(span);
                line!(
                    self.out,
                    "    if (cns_rare((uint64_t)v{at} > (uint64_t)v{list}->head.size)) \
                     cns_stop({place}, cns_no_position(v{at}, v{list}->head.size));"
                );
                self.make_room(*list, span);
                self.mark_for(*list, values);
                line!(self.out, "    cns_shift(v{list}, v{at}, 1);");
                self.fill(&format!("v{list}->items[v{at}]"), values);
            }
            StmtKind::Remove { from, at } => {
                self.check(*from, *at, span);
                self.own(*from, span);
                let (_, parts) = self.parts(*from);
                for (i, ty) in parts.into_iter().enumerate() {
                    if ty.is_object() {
                        let drop = drop(ty, &format!("v{from}->items[v{at}].p{i}"));
                        line!(self.out, "    {drop}");
                    }
                }
                let Some(key) = self.key_types(*from) else {
                    line!(self.out, "    cns_shift(v{from}, v{at} + 1, -1);");
                    return;
                };
                for (i, ty) in key.into_iter().enumerate().filter(|(_, ty)| is_text(*ty)) {
                    let part = format!("v{from}->items[v{at}].{}", key_part(i, ty));
                    line!(self.out, "    {}", drop(ty, &part));
                }
                self.at(span);
                line!(
                    self.out,
                    "    v{from} = (void *)cns_remove_entry(&v{from}->map, v{at});"
                );
            }
            StmtKind::Sort { list, unsigned } => {
                let (_, parts) = self.parts(*list);
                let id = self.list(*list).expect("only lists are sorted");
                let stored = match &self.file.all.collections[id.idx()].kind {
                    Kind::List(stored) => stored[0],
                    _ => Stored::Slot,
                };
                let (form, items) = match (&parts[..], stored) {
                    ([Ty::Int], Stored::Whole(Whole::Int8)) => ("int8s", "&"),
                    ([Ty::Int], Stored::Whole(Whole::Int16)) => ("int16s", "&"),
                    ([Ty::Int], Stored::Whole(Whole::Int32)) => ("int32s", "&"),
                    ([Ty::Int], Stored::Whole(Whole::UInt8)) => ("uint8s", "&"),
                    ([Ty::Int], Stored::Whole(Whole::UInt16)) => ("uint16s", "&"),
                    ([Ty::Int], Stored::Whole(Whole::UInt32)) => ("uint32s", "&"),
                    ([Ty::Int], _) if *unsigned => ("uints", "&"),
                    ([Ty::Int], _) => ("ints", "&"),
                    ([Ty::Float], Stored::Float32) => ("float32s", "&"),
                    ([Ty::Float], _) => ("floats", "&"),
                    ([Ty::Str], _) => ("texts", "&"),
                    // An element is exactly these two.
                    ([Ty::Int, Ty::Int], _) => ("decimals", "(void *)&"),
                    _ => unreachable!("nothing else can be sorted"),
                };
                self.steps(&format!("cns_sorting(v{list}->head.size)"));
                self.own(*list, span);
                line!(
                    self.out,
                    "    cns_sort_{form}({items}v{list}->items->p0, v{list}->head.size);"
                );
            }
            StmtKind::Native {
                func: Native::InC, ..
            } => {}
            StmtKind::Native {
                func,
                args,
                results,
            } => self.native(*func, args, results, span),
            StmtKind::CallC(call) => self.call_c(call, span),
            StmtKind::Godot(asked) => self.godot(asked, span),
            StmtKind::OpenScope { limit: None } => line!(self.out, "    cns_open_scope(cns_me);"),
            StmtKind::OpenScope { limit: Some(limit) } => {
                self.at(span);
                line!(self.out, "    cns_open_limited(cns_me, v{limit});");
            }
            StmtKind::JoinScope => {
                self.at(span);
                self.or_leave("cns_join_scope(cns_me)");
            }
            StmtKind::CancelScope => line!(self.out, "    cns_cancel_scope(cns_me);"),
            StmtKind::Spawn { task, func, args } => self.spawn(*task, *func, args, span),
            StmtKind::Wait { task, results } => {
                self.at(span);
                self.or_leave(&format!("cns_wait(cns_me, &v{task}->handle)"));
                for (i, &to) in results.iter().enumerate() {
                    self.came(to, &format!("v{task}->items->p{i}"));
                    self.set(to, &format!("v{task}->items->p{i}"));
                }
                line!(self.out, "    v{task}->head.size = 0;");
                line!(self.out, "    cns_drop(v{task}); v{task} = 0;");
            }
            StmtKind::WaitAtMost {
                done,
                task,
                duration,
            } => {
                self.at(span);
                line!(self.out, "    {{ bool is_done;");
                self.or_leave(&format!(
                    "cns_wait_at_most(cns_me, &v{task}->handle, v{duration}, &is_done)"
                ));
                line!(self.out, "    v{done} = is_done; }}");
            }
            StmtKind::Cancel(task) => {
                line!(self.out, "    cns_cancel(cns_me, &v{task}->handle);");
                line!(self.out, "    cns_drop(v{task}); v{task} = 0;");
            }
            StmtKind::Sleep(duration) => {
                self.at(span);
                self.or_leave(&format!("cns_sleep(cns_me, v{duration})"));
            }
            StmtKind::Send { channel, values } => self.send(*channel, values, span),
            StmtKind::Receive { channel, results } => self.receive(*channel, results, span),
            StmtKind::Close(channel) => {
                self.at(span);
                self.or_leave(&format!("cns_close(cns_me, &v{channel}->channel)"));
            }
        }
    }

    /// Marks these values, as another task gets them.
    fn mark(&mut self, values: &[LocalId]) {
        if !self.file.all.marks() {
            return;
        }
        for &value in values {
            match self.body.locals[value] {
                ty if ty.is_object() => {
                    line!(self.out, "    {};", mark(ty, &format!("v{value}")));
                }
                _ => {}
            }
        }
    }

    /// In tests, looks whether what comes from another task for this local is marked.
    fn came(&mut self, to: LocalId, value: &str) {
        let ty = self.body.locals[to];
        if self.file.all.marks() && ty.is_object() {
            line!(self.out, "    CNS_CAME({});", mark(ty, value));
        }
    }

    /// Marks what is in these if this List or Map is marked, as they get into it. That has to be the only one by now.
    fn mark_for(&mut self, list: LocalId, values: &[LocalId]) {
        let mut types = values.iter().map(|&value| self.body.locals[value]);
        if self.file.all.marks() && types.any(Ty::is_object) {
            line!(self.out, "    if (cns_rare(v{list}->head.refs < 0)) {{");
            self.mark(values);
            line!(self.out, "    }}");
        }
    }

    /// Puts a value in the place of another one, and frees that.
    fn replace(&mut self, place: &str, src: LocalId) {
        let mut moved = String::new();
        let value = self.give(src, &mut moved);
        let ty = self.body.locals[src];
        match ty.is_object() {
            true => {
                let drop = drop(ty, "old");
                let ty = self.file.ty(ty);
                line!(
                    self.out,
                    "    {{ {ty}old = {place}; {place} = {value};{moved} {drop} }}"
                );
            }
            false => line!(self.out, "    {place} = {value};"),
        }
    }

    /// Makes a List of the keys of a Map, or of its values.
    fn entries(&mut self, dst: LocalId, map: LocalId, are_keys: bool, span: Span) {
        self.at(span);
        let (id, parts) = self.parts(dst);
        line!(
            self.out,
            "    {{ L{id} *list = (void *)cns_list_for(&cns_kind{id}, v{map}->head.size);"
        );
        line!(
            self.out,
            "    for (int64_t from = 0, to = 0; from < v{map}->map.used; from++) {{"
        );
        line!(
            self.out,
            "    if (!v{map}->items[from].entry.there) continue;"
        );
        for (i, ty) in parts.into_iter().enumerate() {
            let place = match are_keys {
                true => key_part(i, ty),
                false => format!("p{i}"),
            };
            let value = share(ty, &format!("v{map}->items[from].{place}"));
            line!(self.out, "    list->items[to].p{i} = {value};");
        }
        line!(self.out, "    to++; }}");
        self.set(dst, "list");
        line!(self.out, "    }}");
    }

    /// Makes an Array of elements that are all these values.
    fn filled(&mut self, dst: LocalId, count: LocalId, values: &[LocalId], span: Span) {
        self.at(span);
        let (id, _) = self.parts(dst);
        line!(
            self.out,
            "    {{ L{id} *list = (void *)cns_list_for(&cns_kind{id}, v{count});"
        );
        line!(self.out, "    for (int64_t i = 0; i < v{count}; i++) {{");
        for (i, value) in values.iter().enumerate() {
            let value = self.shared(*value);
            line!(self.out, "    list->items[i].p{i} = {value};");
        }
        line!(self.out, "    }}");
        for &value in values {
            if self.list(value).is_some() && !self.is_view[value] {
                line!(self.out, "    cns_drop(v{value}); v{value} = 0;");
            }
        }
        self.set(dst, "list");
        line!(self.out, "    }}");
    }

    /// Writes all parts of a new element.
    fn fill(&mut self, to: &str, values: &[LocalId]) {
        for (i, &value) in values.iter().enumerate() {
            let mut moved = String::new();
            let value = self.give(value, &mut moved);
            line!(self.out, "    {to}.p{i} = {value};{moved}");
        }
    }

    /// Starts a task that calls a function.
    fn spawn(&mut self, task: LocalId, func: FuncId, args: &[LocalId], span: Span) {
        self.at(span);
        self.calls = true;
        self.values += args.len();
        let (id, parts) = self.parts(task);
        let name = self.file.all.names[&func].clone();
        if !self.file.starts.contains_key(&name) {
            let start = self.start(func, id, &parts);
            self.file.starts.insert(name.clone(), start);
        }
        self.comes_back_here();
        line!(
            self.out,
            "    {{ cns_task *task = cns_spawn(cns_me, &cns_kind{id}, sizeof(A_{name}), cns_start_{name});"
        );
        self.leave_if("!task");
        self.mark(args);
        let mut moved = String::new();
        let args = args.iter().map(|&arg| self.give(arg, &mut moved));
        let args: Vec<String> = args.collect();
        line!(
            self.out,
            "    *(A_{name} *)task->args = (A_{name}){{{}}};{moved}",
            args.join(", ")
        );
        // It can be gone as soon as it was launched, but this has a reference to the handle.
        let stays = self.file.all.stays.contains(&func);
        line!(
            self.out,
            "    void *handle = task->handle; cns_launch(cns_me, task, {stays});"
        );
        self.set(task, "handle");
        line!(self.out, "    }}");
    }

    /// The C that a task runs to call its function: it brings the arguments there, and the results
    /// to where whoever waits for them looks.
    fn start(&self, func: FuncId, id: usize, parts: &[Ty]) -> String {
        let name = &self.file.all.names[&func];
        let body = &self.file.all.bodies[func];
        let params = || body.locals[..body.params].iter().enumerate();
        let mut out = String::new();
        line!(out, "typedef struct {{");
        for (i, ty) in params() {
            line!(out, "    {}p{i};", self.file.ty(*ty));
        }
        line!(out, "}} A_{name};");
        line!(out, "static void cns_start_{name}(cns_task *task) {{");
        line!(out, "    cns_here *cns_me = &task->here;");
        line!(out, "    A_{name} *args = task->args;");
        let comes_back = self.file.all.comes_back(func);
        let result = match parts {
            [] => "",
            _ => "r = ",
        };
        if !parts.is_empty() {
            line!(out, "    {}r;", self.file.result(func));
        }
        if comes_back {
            let call = self.file.all.call_again(func);
            line!(out, "    if (cns_me->comes_back) {{");
            line!(out, "        {result}{call};");
            line!(out, "        goto done;");
            line!(out, "    }}");
        }
        line!(out, "    if (cns_me->stopping) {{");
        for (i, ty) in params().filter(|(_, ty)| ty.is_object()) {
            line!(out, "        {}", drop(*ty, &format!("args->p{i}")));
        }
        line!(out, "        return;");
        line!(out, "    }}");
        for (i, ty) in params().filter(|(_, ty)| ty.is_object()) {
            if self.file.all.marks() {
                line!(out, "    CNS_CAME({});", mark(*ty, &format!("args->p{i}")));
            }
        }
        let args: Vec<String> = params().map(|(i, _)| format!("args->p{i}")).collect();
        let call = self.file.all.call(func, &args.join(", "));
        line!(out, "    {result}{call};");
        if comes_back {
            line!(out, "done:");
        }
        line!(out, "    if (cns_me->stopping) return;");
        line!(out, "    E{id} *to = cns_results(task);");
        let value = |i: usize| match parts.len() {
            1 => "r".to_string(),
            _ => format!("r.p{i}"),
        };
        for (i, ty) in parts.iter().enumerate().filter(|(_, ty)| ty.is_object()) {
            if self.file.all.marks() {
                line!(out, "    {};", mark(*ty, &value(i)));
            }
        }
        for i in 0..parts.len() {
            line!(out, "    to->p{i} = {};", value(i));
        }
        line!(out, "}}");
        out
    }

    fn send(&mut self, channel: LocalId, values: &[LocalId], span: Span) {
        self.at(span);
        self.values += values.len();
        let (id, _) = self.parts(channel);
        let mut given = Vec::new();
        let mut moved = String::new();
        self.mark(values);
        let mut sent = Vec::new();
        for &value in values {
            let ty = self.body.locals[value];
            let from = match is_text(ty) || self.is_view[value] {
                true => {
                    let held = self.for_sent(ty, &sent);
                    sent.push(held);
                    line!(self.out, "    s{held} = {};", self.shared(value));
                    format!("s{held}")
                }
                false => format!("v{value}"),
            };
            if ty.is_object() {
                let _ = write!(moved, " {from} = 0;");
            }
            given.push(from);
        }
        self.comes_back_here();
        line!(self.out, "    {{ E{id} value = {{{}}};", given.join(", "));
        // If it is not sent, all of it is still here.
        line!(
            self.out,
            "    if (cns_send(cns_me, &v{channel}->channel, &value)) {{{moved} }} }}"
        );
        self.unless_stopped();
    }

    /// A variable for a copy that is sent. After that, it is free again. These are in use.
    fn for_sent(&mut self, ty: Ty, used: &[usize]) -> usize {
        let mut known = self.sent.iter().enumerate();
        let free = known.position(|(i, known)| *known == ty && !used.contains(&i));
        free.unwrap_or_else(|| {
            self.sent.push(ty);
            self.sent.len() - 1
        })
    }

    /// Writes an Option: 0 and the value, or 1 if there is nothing any more.
    fn receive(&mut self, channel: LocalId, results: &[LocalId], span: Span) {
        self.at(span);
        self.values += results.len();
        let (id, _) = self.parts(channel);
        let (&tag, values) = results.split_first().expect("an Option has a tag");
        self.comes_back_here();
        line!(self.out, "    {{ E{id} value;");
        line!(
            self.out,
            "    if (cns_receive(cns_me, &v{channel}->channel, &value)) {{"
        );
        line!(self.out, "    v{tag} = 0;");
        for (i, &to) in values.iter().enumerate() {
            self.came(to, &format!("value.p{i}"));
            self.set(to, &format!("value.p{i}"));
        }
        line!(self.out, "    }} else {{");
        self.unless_stopped();
        line!(self.out, "    v{tag} = 1;");
        for &to in values {
            let nothing = match self.body.locals[to] {
                Ty::Str | Ty::Bytes => format!("cns_share_text({})", self.file.text("")),
                Ty::Collection(idx) => {
                    format!("cns_share((void *)&cns_empty{})", self.file.number(idx))
                }
                _ => "0".to_string(),
            };
            self.set(to, &nothing);
        }
        line!(self.out, "    }} }}");
        // It has received something, so it does not have to wait.
        line!(
            self.out,
            "    if (cns_rare(cns_me->stopping)) goto stopped;"
        );
    }

    fn call(&mut self, func: FuncId, args: &[LocalId], results: &[LocalId], span: Span) {
        self.steps("1");
        self.at(span);
        self.calls = true;
        self.values += results.len() + args.len();
        line!(self.out, "    {{");
        let result = match results {
            [] => "",
            _ => "r = ",
        };
        if !results.is_empty() {
            line!(self.out, "    {}r;", self.file.result(func));
        }
        let comes_back = self.file.all.comes_back(func);
        if comes_back {
            line!(self.out, "    if (0) {{");
            self.comes_back_here();
            line!(self.out, "    {result}{};", self.file.all.call_again(func));
            line!(self.out, "    }} else {{");
        }
        let (args, lent) = self.arguments(func, args);
        line!(self.out, "    {result}{};", self.file.all.call(func, &args));
        if comes_back {
            line!(self.out, "    }}");
        }
        if self.file.all.returns.contains(&func) {
            // Then there are no results, and what was lent is still needed if the task only waits.
            self.unless_stopped();
        }
        if !lent.is_empty() {
            line!(self.out, "   {lent}");
        }
        for (i, &to) in results.iter().enumerate() {
            // If one is named twice, the last value stays.
            match results.len() {
                1 => self.set(to, "r"),
                _ => self.set(to, &format!("r.p{i}")),
            }
        }
        line!(self.out, "    }}");
    }

    /// The arguments of a call, and the C that has to come after it. The function that gets them also frees
    /// them, even if it is stopped. So the Lists must be gone from here before that. What is only
    /// lent to it stays here, and Lists that are not needed any more are freed afterwards.
    fn arguments(&mut self, func: FuncId, args: &[LocalId]) -> (String, String) {
        let mut given = Vec::new();
        let mut lent = String::new();
        for (i, &arg) in args.iter().enumerate() {
            if self.file.all.lent.is(func, i) {
                given.push(format!("v{arg}"));
                if self.list(arg).is_some() && !self.is_view[arg] {
                    let _ = write!(lent, " cns_drop(v{arg}); v{arg} = 0;");
                }
                continue;
            }
            let mut moved = String::new();
            let value = self.give(arg, &mut moved);
            if moved.is_empty() {
                given.push(value);
                continue;
            }
            let ty = self.file.ty(self.body.locals[arg]);
            line!(self.out, "    {ty}a{i} = {value};{moved}");
            given.push(format!("a{i}"));
        }
        (given.join(", "), lent)
    }

    /// Calls a function of the library, which leaves its arguments as they are.
    fn native(&mut self, func: Native, args: &[LocalId], results: &[LocalId], span: Span) {
        if func.takes_turns() {
            // Tasks share the files, so it matters when they use them.
            self.steps("1");
        }
        // These are in short loops. They cannot stop the program, or say themselves where they are.
        use Native::{ByteAt, ByteCount, CheckAddress, FloatBits, FloatFromBits, MoveAddress};
        use Native::{LoadFloat, LoadWhole, StoreFloat, StoreWhole};
        match func {
            LoadWhole | LoadFloat | StoreWhole | StoreFloat => {
                if !self.file.all.has_system {
                    self.at(span);
                    // The C compiler does not know that somebody may look before the function goes on.
                    line!(self.out, "    __asm__ volatile(\"\" : : : \"memory\");");
                }
            }
            ByteCount | ByteAt | CheckAddress | MoveAddress | FloatBits | FloatFromBits => {}
            _ if func.calculates() => {}
            _ => self.at(span),
        }
        // The table has all numbers before all objects.
        let in_order = |locals: &[LocalId]| {
            let mut locals = locals.to_vec();
            locals.sort_by_key(|&local| self.body.locals[local].is_object());
            locals
        };
        let (args, results) = (in_order(args), in_order(results));
        match (func, &args[..], &results[..]) {
            // A loop calls these for every byte.
            (Native::ByteCount, [bytes], &[to]) => return self.set(to, &format!("v{bytes}->size")),
            (Native::ByteAt, [at, bytes], &[to]) => {
                let place = self.place(span);
                line!(
                    self.out,
                    "    if (cns_rare((uint64_t)v{at} >= (uint64_t)v{bytes}->size)) \
                     cns_stop({place}, cns_no_byte(v{at}, v{bytes}->size));"
                );
                return self.set(to, &format!("(uint8_t)v{bytes}->bytes[v{at}]"));
            }
            // Every processor has these two, and their results are exact.
            (Native::FloatAbs, [x], &[to]) => {
                return self.set(to, &format!("__builtin_fabs(v{x})"));
            }
            (Native::FloatSqrt, [x], &[to]) => {
                return self.set(to, &format!("__builtin_sqrt(v{x})"));
            }
            _ => {}
        }
        match (func, &args[..], &results[..]) {
            (Native::CheckAddress, [at], _) => {
                let place = self.place(span);
                line!(
                    self.out,
                    "    if (cns_rare(!v{at})) cns_stop({place}, cns_no_address(true));"
                );
                return;
            }
            (Native::MoveAddress, [from, count, size], &[to]) => {
                let place = self.place(span);
                line!(
                    self.out,
                    "    {{ int64_t to; bool is = cns_moved(v{from}, v{count}, v{size}, &to); \
                     if (cns_rare(!is || !to)) cns_stop({place}, cns_no_address(is)); v{to} = to; }}"
                );
                return;
            }
            _ => {}
        }
        if let (Native::FloatToBits, [float], &[to]) = (func, &args[..], &results[..]) {
            return line!(self.out, "    memcpy(&v{to}, &v{float}, sizeof v{to});");
        }
        // All NaN have the same bits, as processors differ in which one they make.
        if let (Native::FloatBits, [float], &[to]) = (func, &args[..], &results[..]) {
            line!(self.out, "    memcpy(&v{to}, &v{float}, sizeof v{to});");
            return line!(
                self.out,
                "    if (v{float} != v{float}) v{to} = INT64_C(0x7ff8000000000000);"
            );
        }
        if let (Native::FloatFromBits, [bits], &[to]) = (func, &args[..], &results[..]) {
            return line!(self.out, "    memcpy(&v{to}, &v{bits}, sizeof v{to});");
        }
        if let (Native::SetPrinter, [printer], Some(show)) = (func, &args[..], self.file.all.show) {
            let declaration = "void cns_set_printer(int64_t, void (*)(cns_text *));";
            let known = &mut self.file.natives;
            known.insert(native_name(func), declaration.to_string());
            let show = self.file.printer(show);
            return line!(self.out, "    cns_set_printer(v{printer}, {show});");
        }
        let name = native_name(func);
        if !matches!(func, LoadWhole | LoadFloat | StoreWhole | StoreFloat) {
            let known = self.file.natives.entry(name.clone());
            known.or_insert_with(|| declare(func));
        }
        let made = results.iter().filter_map(|&to| self.list(to));
        let mut given: Vec<String> = made
            .map(|idx| format!("&cns_kind{}", self.file.number(idx)))
            .collect();
        given.extend(args.iter().map(|arg| format!("v{arg}")));
        if let [to] = results[..]
            && !func.can_wait()
        {
            self.set(to, &format!("{name}({})", given.join(", ")));
            return;
        }
        if func.can_wait() {
            self.comes_back_here();
        }
        line!(self.out, "    {{");
        for (i, &to) in results.iter().enumerate() {
            let ty = self.body.locals[to];
            line!(self.out, "    {}{}r{i} = 0;", held(ty), self.file.ty(ty));
            // C would warn about a pointer to another type of List.
            let any = if self.list(to).is_some() {
                "(void *)"
            } else {
                ""
            };
            given.push(format!("{any}&r{i}"));
        }
        let call = format!("{name}({})", given.join(", "));
        if func.effects().contains(&Effect::Files) && self.file.all.marks() {
            // The disk can be slow.
            line!(self.out, "    cns_takes_long(cns_me);");
            self.unless_stopped();
        }
        // Each time that it asks is a step.
        let step = "cns_steps(cns_me, 1)";
        if !func.can_wait() {
            line!(self.out, "    {call};");
        } else if self.points > 0 {
            if self.file.all.has_tasks {
                self.leave_if(step);
            }
            line!(self.out, "    if ({call}) cns_wait_outside(cns_me);");
            self.unless_stopped();
        } else {
            line!(self.out, "    do {{");
            if self.file.all.has_tasks {
                self.leave_if(step);
            }
            line!(
                self.out,
                "    }} while ({call} && !cns_wait_outside(cns_me));"
            );
            self.unless_stopped();
        }
        for (i, &to) in results.iter().enumerate() {
            self.set(to, &format!("r{i}"));
            if self.body.locals[to].is_object() {
                line!(self.out, "    r{i} = 0;");
            }
        }
        line!(self.out, "    }}");
    }

    /// Int arithmetic that stops the program if the result does not fit.
    fn checked(&mut self, dst: LocalId, op: &str, a: &str, b: LocalId, span: Span) {
        let place = self.place(span);
        line!(
            self.out,
            "    if (cns_rare(__builtin_{op}_overflow({a}, v{b}, &v{dst}))) \
             cns_stop({place}, cns_overflow());"
        );
    }

    fn not_zero(&mut self, value: LocalId, span: Span) {
        let place = self.place(span);
        line!(
            self.out,
            "    if (cns_rare(v{value} == 0)) cns_stop({place}, cns_divided_by_zero());"
        );
    }

    fn assign(&mut self, dst: LocalId, value: &Rvalue, span: Span) {
        // What this local gets without having made it.
        let (ty, is_view) = (self.body.locals[dst], self.is_view[dst]);
        let found = |value: &str| match is_view {
            true => value.to_string(),
            false => share(ty, value),
        };
        let value = match value {
            Rvalue::Int(n) => c_int(*n),
            Rvalue::Float(f) => c_float(*f),
            Rvalue::Bool(value) => value.to_string(),
            Rvalue::Str(text) => {
                let text = self.file.text(text);
                found(&text)
            }
            Rvalue::Copy(src) => found(&format!("v{src}")),
            Rvalue::Move(src) if self.is_view[*src] => found(&format!("v{src}")),
            Rvalue::Move(src) => {
                self.set(dst, &format!("v{src}"));
                if self.body.locals[*src].is_object() {
                    line!(self.out, "    v{src} = 0;");
                }
                return;
            }
            Rvalue::New => {
                let id = self.list(dst).expect("checked to be a list");
                let id = self.file.number(id);
                found(&format!("(void *)&cns_empty{id}"))
            }
            Rvalue::Table(table) => {
                let table = self.file.table(table);
                found(&table)
            }
            Rvalue::WithRoom(count) => {
                self.at(span);
                let (id, _) = self.parts(dst);
                line!(
                    self.out,
                    "    {{ L{id} *list = (void *)cns_list_for(&cns_kind{id}, {count}); \
                     list->head.size = 0;"
                );
                self.set(dst, "list");
                line!(self.out, "    }}");
                return;
            }
            Rvalue::Filled(count, values) => return self.filled(dst, *count, values, span),
            Rvalue::Len(src) => self.size(*src),
            Rvalue::Number { from, at, form } => {
                let ty = match form {
                    Number::Whole(of) => c_type(*of),
                    Number::Float32 => "float",
                    Number::Float => "double",
                };
                line!(
                    self.out,
                    "    {{ {ty} n; memcpy(&n, v{from}->bytes + v{at}, sizeof n); v{dst} = n; }}"
                );
                return;
            }
            Rvalue::Find(from, key) if self.key_types(*from).is_some() => {
                let (hash, search) = self.search(*from, key);
                format!("{search}{hash})")
            }
            // The key of a List is the position itself.
            Rvalue::Find(from, key) => {
                let (key, size) = (key[0], self.size(*from));
                format!("(uint64_t)v{key} < (uint64_t){size} ? v{key} : -1")
            }
            Rvalue::Locate(map, key) => {
                let place = self.place(span);
                let (hash, search) = self.search(*map, key);
                line!(self.out, "    v{dst} = {search}{hash});");
                line!(
                    self.out,
                    "    if (cns_rare(v{dst} < 0)) cns_stop({place}, cns_no_key());"
                );
                return;
            }
            Rvalue::Keys(map) => return self.entries(dst, *map, true, span),
            Rvalue::Values(map) => return self.entries(dst, *map, false, span),
            Rvalue::Part {
                from,
                at,
                part,
                take,
            } => {
                self.check(*from, *at, span);
                let place = format!("v{from}->items[v{at}].p{part}");
                match (ty, take) {
                    (Ty::Collection(idx), true) => {
                        self.own(*from, span);
                        self.set(dst, &place);
                        let empty =
                            format!("cns_share((void *)&cns_empty{})", self.file.number(idx));
                        line!(self.out, "    {place} = {empty};");
                        return;
                    }
                    _ => found(&place),
                }
            }
            Rvalue::Unary(UnOp::Not, src) => format!("!v{src}"),
            Rvalue::Unary(UnOp::BitNot, _) => unreachable!("lowering makes a `Convert` of it"),
            Rvalue::Calc(op, a, b) => match self.calculate(dst, *op, *a, *b, span) {
                Some(value) => value,
                None => return,
            },
            Rvalue::Convert(op, src) => self.convert(*op, *src, span),
            Rvalue::Unary(UnOp::Neg, src) => match self.body.locals[*src] {
                Ty::Float => format!("-v{src}"),
                _ => return self.checked(dst, "sub", "INT64_C(0)", *src, span),
            },
            Rvalue::Binary(op, a, b) => match self.binary(dst, *op, *a, *b, span) {
                Some(value) => value,
                None => return,
            },
            Rvalue::IntToFloat(src) => format!("(double)v{src}"),
            Rvalue::FloatToInt(src) => {
                let place = self.place(span);
                line!(
                    self.out,
                    "    {{ bool fits; v{dst} = cns_float_to_int(v{src}, &fits); \
                     if (cns_rare(!fits)) cns_stop({place}, cns_not_an_int()); }}"
                );
                return;
            }
            Rvalue::Format(parts) => {
                self.at(span);
                let parts: Vec<String> = parts.iter().map(|&part| self.part(part)).collect();
                let count = parts.len();
                assert!(count > 0, "a String of nothing is a constant");
                // Each of them says what it is.
                self.values += 2 * count;
                format!(
                    "cns_format((const cns_part[]){{{}}}, {count})",
                    parts.join(", ")
                )
            }
            Rvalue::Channel(size) => {
                self.at(span);
                let (id, _) = self.parts(dst);
                format!("(void *)cns_new_channel(&cns_kind{id}, v{size})")
            }
        };
        self.set(dst, &value);
    }

    /// A value to put into a String.
    fn part(&self, local: LocalId) -> String {
        let (kind, field) = match self.body.locals[local] {
            Ty::Int => ("INT", 'i'),
            Ty::Float => ("FLOAT", 'f'),
            Ty::Bool => ("BOOL", 'b'),
            Ty::Str => ("TEXT", 't'),
            Ty::Bytes | Ty::Collection(_) => unreachable!("these have no text form"),
        };
        format!("{{CNS_{kind}, .{field} = v{local}}}")
    }

    /// Stops the program if this is so, because a number does not fit into this type.
    fn stop_if(&mut self, wrong: &str, why: &str, of: Whole, span: Span) {
        let place = self.place(span);
        let id = of as u8;
        line!(
            self.out,
            "    if (cns_rare({wrong})) cns_stop({place}, cns_{why}({id}));"
        );
    }

    /// See `cns_bytecode::whole` for what each of these does. Gives the result, unless this has already
    /// written it.
    fn calculate(
        &mut self,
        dst: LocalId,
        calc: Calc,
        a: LocalId,
        b: LocalId,
        span: Span,
    ) -> Option<String> {
        let of = calc.of();
        let c = c_type(of);
        let (bits, is_long) = (of.bits(), of.bits() == 64);
        Some(match calc.op() {
            op @ (CalcOp::Add | CalcOp::Sub | CalcOp::Mul) => {
                let op = match op {
                    CalcOp::Add => "add",
                    CalcOp::Sub => "sub",
                    _ => "mul",
                };
                // This looks whether the result fits into the type of the variable.
                let place = self.place(span);
                let id = of as u8;
                line!(
                    self.out,
                    "    {{ {c} n; \
                     if (cns_rare(__builtin_{op}_overflow(({c})v{a}, ({c})v{b}, &n))) \
                     cns_stop({place}, cns_does_not_fit({id})); v{dst} = n; }}"
                );
                return None;
            }
            CalcOp::Div => {
                self.not_zero(b, span);
                if of.has_sign() {
                    let lowest = lowest(of);
                    let wrong = format!("v{b} == -1 && v{a} == {lowest}");
                    self.stop_if(&wrong, "does_not_fit", of, span);
                }
                format!("(int64_t)(({c})v{a} / ({c})v{b})")
            }
            CalcOp::Rem => {
                self.not_zero(b, span);
                match of.has_sign() {
                    true => format!("v{b} == -1 ? 0 : v{a} % v{b}"),
                    false => format!("(int64_t)(({c})v{a} % ({c})v{b})"),
                }
            }
            CalcOp::AddAround => format!("(int64_t)({c})((uint64_t)v{a} + (uint64_t)v{b})"),
            CalcOp::SubAround => format!("(int64_t)({c})((uint64_t)v{a} - (uint64_t)v{b})"),
            CalcOp::MulAround => format!("(int64_t)({c})((uint64_t)v{a} * (uint64_t)v{b})"),
            CalcOp::And => format!("v{a} & v{b}"),
            CalcOp::Or => format!("v{a} | v{b}"),
            CalcOp::Xor => format!("v{a} ^ v{b}"),
            CalcOp::Left | CalcOp::Right => {
                let place = self.place(span);
                let id = of as u8;
                line!(
                    self.out,
                    "    if (cns_rare((uint64_t)v{b} > {bits})) cns_stop({place}, cns_not_moved(v{b}, {id}));"
                );
                // C leaves open what happens with all 64 bits.
                match (calc.op(), of) {
                    (CalcOp::Left, _) if is_long => {
                        format!("v{b} == 64 ? 0 : (int64_t)((uint64_t)v{a} << v{b})")
                    }
                    (CalcOp::Left, _) => format!("(int64_t)({c})((uint64_t)v{a} << v{b})"),
                    (_, Whole::UInt64) => {
                        format!("v{b} == 64 ? 0 : (int64_t)((uint64_t)v{a} >> v{b})")
                    }
                    (_, Whole::Int) => format!("v{a} >> (v{b} == 64 ? 63 : v{b})"),
                    _ => format!("v{a} >> v{b}"),
                }
            }
            CalcOp::Lt => format!("({c})v{a} < ({c})v{b}"),
            CalcOp::Le => format!("({c})v{a} <= ({c})v{b}"),
        })
    }

    fn convert(&mut self, convert: Convert, src: LocalId, span: Span) -> String {
        let of = convert.of();
        let c = c_type(of);
        match convert.op() {
            ConvertOp::Neg => {
                let wrong = match of.has_sign() {
                    true => format!("v{src} == {}", lowest(of)),
                    false => format!("v{src} != 0"),
                };
                self.stop_if(&wrong, "does_not_fit", of, span);
                format!("-v{src}")
            }
            ConvertOp::Not => format!("(int64_t)({c})~v{src}"),
            op @ (ConvertOp::FromInt | ConvertOp::FromUInt) => {
                let wrong = match (op, of) {
                    (ConvertOp::FromInt, Whole::Int) | (ConvertOp::FromUInt, Whole::UInt64) => {
                        return format!("v{src}");
                    }
                    (_, Whole::Int | Whole::UInt64) => format!("v{src} < 0"),
                    (ConvertOp::FromInt, _) => format!("({c})v{src} != v{src}"),
                    _ => format!("v{src} < 0 || ({c})v{src} != v{src}"),
                };
                self.stop_if(&wrong, "is_none", of, span);
                format!("v{src}")
            }
            ConvertOp::Low => format!("(int64_t)({c})v{src}"),
            ConvertOp::SwapBytes => match of.bits() {
                8 => format!("v{src}"),
                bits => format!("(int64_t)({c})__builtin_bswap{bits}((uint{bits}_t)v{src})"),
            },
            ConvertOp::FromFloat => {
                let (from, to) = match of {
                    Whole::Int => ("-0x1p63".to_string(), "< 0x1p63".to_string()),
                    Whole::UInt64 => ("0.0".to_string(), "< 0x1p64".to_string()),
                    _ => {
                        let (lowest, highest) = of.limits();
                        (format!("{lowest}.0"), format!("<= {highest}.0"))
                    }
                };
                // NaN is not between them.
                let wrong = format!("!(trunc(v{src}) >= {from} && trunc(v{src}) {to})");
                self.stop_if(&wrong, "is_none", of, span);
                format!("(int64_t)({c})v{src}")
            }
            ConvertOp::Round => format!("(double)(float)v{src}"),
            ConvertOp::IntToFloat32 => format!("(double)(float)v{src}"),
            ConvertOp::UIntToFloat => format!("(double)(uint64_t)v{src}"),
            ConvertOp::UIntToFloat32 => format!("(double)(float)(uint64_t)v{src}"),
        }
    }

    /// The result, unless this has already written it.
    fn binary(
        &mut self,
        dst: LocalId,
        op: BinOp,
        a: LocalId,
        b: LocalId,
        span: Span,
    ) -> Option<String> {
        let sign = match op {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            _ => unreachable!("lowering does not produce {op:?}"),
        };
        let value = match (self.body.locals[a], op) {
            (Ty::Int, BinOp::Add | BinOp::Sub | BinOp::Mul) => {
                let op = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    _ => "mul",
                };
                self.checked(dst, op, &format!("v{a}"), b, span);
                return None;
            }
            (Ty::Int, BinOp::Div) => {
                self.not_zero(b, span);
                let place = self.place(span);
                line!(
                    self.out,
                    "    if (cns_rare(v{b} == -1 && v{a} == INT64_MIN)) \
                     cns_stop({place}, cns_overflow());"
                );
                format!("v{a} / v{b}")
            }
            (Ty::Int, BinOp::Rem) => {
                self.not_zero(b, span);
                // C leaves open what the lowest Int % -1 is.
                format!("v{b} == -1 ? 0 : v{a} % v{b}")
            }
            (Ty::Float, BinOp::Rem) => format!("fmod(v{a}, v{b})"),
            (Ty::Str | Ty::Bytes, BinOp::Eq) => format!("cns_same_text(v{a}, v{b})"),
            (Ty::Str, _) => format!("cns_compare_texts(v{a}, v{b}) {sign} 0"),
            _ => format!("v{a} {sign} v{b}"),
        };
        Some(value)
    }

    /// Puts the function together.
    fn finish(self, func: FuncId) -> String {
        let (file, body) = (self.file, self.body);
        let name = &file.all.names[&func];
        let has_frame = !self.places.is_empty();
        if has_frame {
            let places = self.places.iter();
            let places: Vec<String> = places
                .map(|pos| format!("{{{}, {}}}", pos.line, pos.col))
                .collect();
            line!(
                file.constants,
                "static const cns_place cns_places_{name}[] = {{{}}};",
                places.join(", ")
            );
            let source = &file.all.sources.files()[self.source].name;
            // Nobody has written the one that calls `main`.
            let source = match is_std(source) || body.name.starts_with(HIDDEN) {
                true => "0".to_string(),
                false => quoted(source),
            };
            line!(
                file.constants,
                "static const cns_function cns_function_{name} = {{{}, {source}, cns_places_{name}}};",
                quoted(&body.name)
            );
        }
        let mut out = String::new();
        let pauses = self.points > 0;
        // What it puts away: each variable, and whether something in it has to be freed.
        let locals = body.locals.iter().enumerate();
        let locals = locals.map(|(i, &ty)| (format!("v{i}"), ty, !self.is_view[i]));
        let sent = self.sent.iter().enumerate();
        let sent = sent.map(|(i, &ty)| (format!("s{i}"), ty, true));
        let kept: Vec<(String, Ty, bool)> = locals.chain(sent).collect();
        if pauses {
            line!(out, "typedef struct {{");
            line!(out, "    cns_saved head;");
            for (variable, ty, _) in &kept {
                line!(out, "    {}{variable};", file.ty(*ty));
            }
            line!(out, "}} S_{name};");
        }
        line!(out, "{} {{", file.signature(func));
        for (i, &ty) in self.sent.iter().enumerate() {
            line!(out, "    {}{}s{i} = 0;", held(ty), file.ty(ty));
        }
        // They are freed in the opposite order. So that is the same one as in the VM.
        for (i, &ty) in body.locals.iter().enumerate().rev() {
            let start = match (i < body.params, ty.is_object()) {
                (true, true) => format!(" = a{i}"),
                (true, false) => continue,
                (false, true) => " = 0".to_string(),
                // It may be put away before it has a value.
                (false, false) if pauses => " = 0".to_string(),
                (false, false) => String::new(),
            };
            let held = if self.is_view[i] { "" } else { held(ty) };
            line!(out, "    {held}{}v{i}{start};", file.ty(ty));
        }
        if !body.results.is_empty() {
            line!(out, "    {}result;", file.result(func));
        }
        // The limit leaves enough for functions of a normal size.
        let size = 8 * (body.locals.len() + self.values) + self.others;
        if self.calls || size > LARGE {
            line!(out, "    cns_needs_stack({size});");
        }
        if has_frame {
            line!(
                out,
                "    cns_frame frame = {{cns_me->top, &cns_function_{name}, 0}};"
            );
            line!(out, "    cns_me->top = &frame;");
        }
        if pauses {
            line!(out, "    uint32_t point = 0;");
            line!(out, "    if (cns_rare(cns_me->comes_back)) {{");
            line!(
                out,
                "        const S_{name} *saved = cns_take_back(cns_me, sizeof(S_{name}));"
            );
            if has_frame {
                line!(out, "        frame.at = saved->head.frame.at;");
            }
            for (variable, ..) in &kept {
                line!(out, "        {variable} = saved->{variable};");
            }
            line!(out, "        switch (saved->head.at) {{");
            for point in 0..self.points {
                line!(out, "        case {point}: goto back{point};");
            }
            line!(out, "        }}");
            line!(out, "    }}");
        }
        out += &self.out;
        if pauses {
            line!(out, "leaves:;");
            line!(out, "    if (cns_me->pauses) {{");
            line!(
                out,
                "        S_{name} *saved = cns_put_away(cns_me, sizeof(S_{name}));"
            );
            let frame = if has_frame { "frame" } else { "(cns_frame){0}" };
            line!(out, "        saved->head.frame = {frame};");
            line!(out, "        saved->head.at = point;");
            for (variable, ty, owns) in &kept {
                let moved = match ty.is_object() && *owns {
                    true => format!(" {variable} = 0;"),
                    false => String::new(),
                };
                line!(out, "        saved->{variable} = {variable};{moved}");
            }
            line!(out, "    }}");
        }
        if self.stops {
            line!(out, "stopped:;");
            match body.results.len() {
                0 => {}
                1 => line!(out, "    result = 0;"),
                _ => line!(out, "    result = (R_{name}){{0}};"),
            }
        }
        line!(out, "leave:;");
        if has_frame {
            line!(out, "    cns_me->top = frame.up;");
        }
        if !body.results.is_empty() {
            line!(out, "    return result;");
        }
        line!(out, "}}");
        out
    }
}

/// What makes C free the object in a variable when it is no longer there.
fn held(ty: Ty) -> &'static str {
    match ty {
        Ty::Str | Ty::Bytes => "CNS_HELD_TEXT ",
        Ty::Collection(_) => "CNS_HELD ",
        _ => "",
    }
}

/// The C for a value that is in this place and stays there, for somebody else.
fn share(ty: Ty, place: &str) -> String {
    match ty {
        Ty::Str | Ty::Bytes => format!("cns_share_text({place})"),
        Ty::Collection(_) => format!("cns_share({place})"),
        _ => place.to_string(),
    }
}

/// The C that marks the object in a place, without the `;`.
fn mark(ty: Ty, place: &str) -> String {
    match is_text(ty) {
        true => format!("cns_mark_text({place})"),
        false => format!("cns_mark({place})"),
    }
}

/// The C that frees the object in a place.
fn drop(ty: Ty, place: &str) -> String {
    match ty {
        Ty::Str | Ty::Bytes => format!("cns_drop_text({place});"),
        _ => format!("cns_drop({place});"),
    }
}
