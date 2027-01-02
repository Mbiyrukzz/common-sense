//! Building native programs, and comparing them with the VM.

#[path = "systems.rs"]
pub mod systems;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};

use cns_bytecode::VerifiedModule;
use cns_ir::NativeLimits;
use cns_syntax::Missing;
use cns_system::databases::{SimulatedDatabases, TemporaryFolder};
use cns_system::disk::SimulatedDisk;
use cns_vm::{Host, Limits, NoInput, SimulatedClock, SimulatedNetwork, Trap};

/// Where these tests keep object files. Nothing is there when they start.
pub static CACHE: LazyLock<PathBuf> = LazyLock::new(|| scratch("cache"));

pub fn cns(args: &[&str]) -> Output {
    cns_in(Path::new("."), args)
}

pub fn cns_in(dir: &Path, args: &[&str]) -> Output {
    let makes = args.first() == Some(&"build") && args.contains(&"--native");
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    command.args(args);
    if makes {
        command.args(systems::options());
    }
    command.current_dir(dir).env("XDG_CACHE_HOME", &*CACHE);
    let output = command.output().expect("cns should start");
    let out = args.iter().position(|arg| *arg == "-o");
    if let Some(out) = out.filter(|_| makes && output.status.success()) {
        systems::made(&dir.join(args[out + 1]));
    }
    output
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Runs a program on one core. Then its tasks take turns in the same order as in the VM. Each program gets another
/// core, as tests run several at the same time. Without `taskset`, all of them get all cores. Windows needs no other program for this.
pub fn on_one_core(program: &Path) -> Output {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut command = on_core(next, program);
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    let started = cns_windows::on_one_core(next, || command.spawn());
    #[cfg(not(windows))]
    let started = command.spawn();
    started.unwrap().wait_with_output().unwrap()
}

fn on_core(next: usize, program: &Path) -> Command {
    static CORES: LazyLock<usize> = LazyLock::new(|| {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let works = |core: usize| {
            let mut command = Command::new("taskset");
            command.args(["-c", &core.to_string(), "true"]);
            command.output().is_ok_and(|output| output.status.success())
        };
        (0..cores).take_while(|&core| works(core)).count()
    });
    if *CORES == 0 {
        return Command::new(program);
    }
    let core = next % *CORES;
    let mut command = Command::new("taskset");
    command.args(["-c", &core.to_string()]).arg(program);
    command
}

/// A folder that is empty. Each file of tests has its own.
pub fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(env!("CARGO_CRATE_NAME"))
        .join(name);
    // Left over from the last time.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The exit code, the output and the report of a program.
pub type Outcome = (Option<i32>, String, String);

/// How many calls fit is different, so a report about too many is cut off after the first one. A
/// simulated run says that the files on the disk have not changed, which is no part of it.
pub fn outcome(output: &Output) -> Outcome {
    let mut report = text(&output.stderr);
    if report.starts_with("[R0003]") {
        report = report.lines().take(2).collect::<Vec<_>>().join("\n");
    }
    if report.starts_with("[R0010]") && systems::is_web() {
        // An address is shorter there. So all objects with some in them are smaller, and the memory lasts a bit longer.
        report = report.lines().take(1).collect();
    }
    if let Some(at) = report.find("This run was simulated") {
        report.truncate(at);
    }
    (output.status.code(), text(&output.stdout), report)
}

/// How a program that watches itself is made.
struct Watched {
    /// What the C compiler is called with.
    compiler: &'static [&'static str],
    /// What it only gets for the whole program.
    link: &'static [&'static str],
    /// The C that is the same for all programs, and the library, if that is not the one in `cns`.
    common: Vec<PathBuf>,
}

/// What each C compiler looks for: what C leaves open, such as a number that is too large.
const LOOKS: [&str; 2] = ["-fsanitize=undefined", "-fsanitize-trap=undefined"];

/// For this computer.
const HERE: &[&str] = &["cc", "-fexceptions", LOOKS[0], LOOKS[1]];

/// The same for tasks without stacks, see `cns_saved` in `cns.h`.
const WITHOUT_STACKS: &[&str] = &["cc", "-fexceptions", "-DCNS_RETURNS", LOOKS[0], LOOKS[1]];

/// A library for Godot.
const GODOT: &[&str] = &[
    "cc",
    "-fexceptions",
    "-fPIC",
    "-fvisibility=hidden",
    LOOKS[0],
    LOOKS[1],
];

/// For browsers.
const WEB: &[&str] = &[
    "zig",
    "cc",
    "-target",
    "wasm32-wasi",
    "-mcpu=mvp",
    LOOKS[0],
    LOOKS[1],
];

/// For Windows.
const WINDOWS: &[&str] = &[
    "zig",
    "cc",
    "-target",
    "x86_64-windows.win10-gnu",
    "-mcpu=baseline",
    "-fexceptions",
    LOOKS[0],
    LOOKS[1],
];

impl Watched {
    fn new(name: &str, compiler: &'static [&'static str], link: &'static [&'static str]) -> Self {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../cns-runtime/src");
        let folder = scratch(name);
        let common = ["cns", "cns_tasks"].map(|name| {
            let source = source.join(name).with_extension("c");
            let object = folder.join(name).with_extension("o");
            let args = ["-c".as_ref(), source.as_path(), "-o".as_ref(), &object];
            compile(compiler, &args).unwrap();
            object
        });
        Watched {
            compiler,
            link,
            common: common.to_vec(),
        }
    }

    /// With the library for another system. What the linker gets is as in `native.rs` in `cns-cli`.
    fn for_system(mut self) -> Self {
        let library = self.common[0].with_file_name("cns_runtime.a");
        std::fs::write(&library, systems::library()).unwrap();
        self.common.push(library);
        self
    }

    fn for_web() -> Self {
        let link = &["-mexec-model=reactor", "-Wl,-z,stack-size=4194304"];
        Watched::new("web", WEB, link).for_system()
    }

    fn for_windows() -> Self {
        let watched = Watched::new("windows", WINDOWS, &["-s", "-lunwind"]);
        // On Windows itself, the library is next to the C.
        match cfg!(windows) {
            true => watched,
            false => watched.for_system(),
        }
    }

    /// Makes one from the C in a folder.
    fn build(&self, folder: &Path, out: &Path) -> Result<(), String> {
        let files = std::fs::read_dir(folder).unwrap();
        let files = files.map(|file| file.unwrap().path());
        let is_c = |file: &PathBuf| file.extension().is_some_and(|extension| extension == "c");
        let mut files: Vec<PathBuf> = files.filter(is_c).collect();
        files.retain(|file| !file.ends_with("cns.c") && !file.ends_with("cns_tasks.c"));
        files.extend(self.common.iter().cloned());
        if self.common.len() == 2 {
            files.push(folder.join("cns_runtime.o"));
        }
        let mut args: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
        args.extend(self.link.iter().map(Path::new));
        args.extend(["-Wl,--gc-sections", "-lm", "-o"].map(Path::new));
        args.push(out);
        compile(self.compiler, &args)
    }
}

/// Calls a C compiler such that the program watches itself.
fn compile(compiler: &[&str], args: &[&Path]) -> Result<(), String> {
    let output = Command::new(compiler[0])
        .args(&compiler[1..])
        .args(["-std=gnu11", "-O1", "-w", "-DCNS_WATCH"])
        .args(["-fno-strict-aliasing", "-ffp-contract=off"])
        .args(args)
        .output()
        .unwrap();
    match output.status.success() {
        true => Ok(()),
        false => Err(format!("C does not compile:\n{}", text(&output.stderr))),
    }
}

/// The same for this computer with other options, which say what else it looks for.
pub fn compile_with(options: &[&str], args: &[&Path]) -> Result<(), String> {
    compile(&[&["cc", "-fexceptions"], options].concat(), args)
}

/// Makes a library for Godot that watches itself from the C in a folder.
pub fn build_watched_library(folder: &Path, out: &Path) -> Result<(), String> {
    static FOR_GODOT: LazyLock<Watched> =
        LazyLock::new(|| Watched::new("godot", GODOT, &["-shared", "-Wl,-z,defs"]));
    FOR_GODOT.build(folder, out)
}

/// Makes a program that watches itself from the C in a folder. With `CNS_FOR`, it can be one for Windows.
pub fn build_watched(folder: &Path, out: &Path) -> Result<(), String> {
    static USUAL: LazyLock<Watched> = LazyLock::new(|| Watched::new("common", HERE, &[]));
    static FOR_WINDOWS: LazyLock<Watched> = LazyLock::new(Watched::for_windows);
    if !systems::is_windows() {
        return USUAL.build(folder, out);
    }
    FOR_WINDOWS.build(folder, out)?;
    systems::made(out);
    Ok(())
}

/// The same, but its tasks have no stacks. The folder has the C of this program, which this changes. With `CNS_FOR=web`, it is one
/// for browsers. Gives nothing if the program has parts elsewhere.
pub fn build_without_stacks(
    program: &Path,
    folder: &Path,
    out: &Path,
) -> Option<Result<(), String>> {
    static USUAL: LazyLock<Watched> =
        LazyLock::new(|| Watched::new("without_stacks", WITHOUT_STACKS, &[]));
    static FOR_WEB: LazyLock<Watched> = LazyLock::new(Watched::for_web);
    let read = |path: &Path| {
        let text = std::fs::read_to_string(path).ok()?;
        Some((path.display().to_string(), text))
    };
    let name = program.file_stem().unwrap().to_str().unwrap();
    let text = read(program).unwrap();
    let (tree, diags) = cns_syntax::load(name, text, Vec::new(), &[], &mut |wanted| {
        let path = program.with_file_name(format!("{}.cns", wanted.path));
        read(&path).ok_or(Missing {
            label: String::new(),
            help: None,
        })
    });
    if !diags.is_empty() {
        return None;
    }
    let checked = cns_sema::check(&tree).expect("`cns` has compiled it");
    let usual = Limits::default();
    let limits = NativeLimits {
        memory: usual.max_memory,
        tasks: usual.max_tasks,
        has_system: true,
        has_stacks: false,
    };
    let code = cns_ir::to_c(&checked, &tree.sources, limits);
    for file in code.expect("`cns` has compiled it").files {
        let path = folder.join(file.name).with_extension("c");
        assert!(path.is_file(), "{} is new", path.display());
        std::fs::write(path, file.code).unwrap();
    }
    if !systems::is_web() {
        return Some(USUAL.build(folder, out));
    }
    let built = FOR_WEB.build(folder, out);
    Some(built.map(|()| systems::made(out)))
}

/// What a run depends on that is always the same.
#[derive(Clone, Copy, Debug, Default)]
pub struct Simulated {
    /// What the clock shows first, in microseconds.
    pub now: i64,
    /// How far it moves whenever a task looks how much time has passed.
    pub step: i64,
    pub seed: Option<u64>,
    /// Whether an error in a request ends only that one, as in a real run.
    pub goes_on: bool,
    /// Whether some requests go wrong. This needs a seed.
    pub faults: bool,
}

/// Runs a program that watches itself.
pub fn run_simulated(program: &Path, dir: &Path, simulated: Simulated) -> Outcome {
    let mut command = Command::new(program);
    command.current_dir(dir);
    command.env("CNS_NOW", simulated.now.to_string());
    command.env("CNS_STEP", simulated.step.to_string());
    if let Some(seed) = simulated.seed {
        command.env("CNS_SEED", seed.to_string());
    }
    if simulated.goes_on {
        command.env("CNS_GOES_ON", "1");
    }
    if simulated.faults {
        command.env("CNS_FAULTS", "1");
    }
    outcome(&command.output().unwrap())
}

fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// Makes a program that watches itself in a folder. `options` are those for `cns build`.
pub fn watched(dir: &Path, source: &str, options: &[&str]) -> PathBuf {
    write_c(dir, source, options);
    let watched = dir.join("watched");
    build_watched(dir, &watched).unwrap();
    watched
}

/// Writes a program and the C for it.
fn write_c(dir: &Path, source: &str, options: &[&str]) {
    let program = dir.join("main.cns");
    std::fs::write(&program, source).unwrap();
    let args = ["build", "--c", path(dir), path(&program)];
    let output = cns(&[&args, options].concat());
    assert!(output.status.success(), "{}", text(&output.stderr));
}

/// A program that watches itself, and the same one for the VM.
pub struct Both {
    pub dir: PathBuf,
    pub watched: PathBuf,
    module: VerifiedModule,
}

impl Both {
    /// Makes them in this folder.
    pub fn new(dir: PathBuf, source: &str) -> Both {
        let watched = watched(&dir, source, &[]);
        Both::with(dir, watched)
    }

    /// The same, but its tasks have no stacks.
    pub fn without_stacks(dir: PathBuf, source: &str) -> Both {
        write_c(&dir, source, &[]);
        let watched = dir.join("without_stacks");
        let built = build_without_stacks(&dir.join("main.cns"), &dir, &watched);
        built.expect("it is only one file").unwrap();
        Both::with(dir, watched)
    }

    fn with(dir: PathBuf, watched: PathBuf) -> Both {
        let (program, bytecode) = (dir.join("main.cns"), dir.join("main.csbc"));
        let output = cns(&["build", path(&program), "-o", path(&bytecode)]);
        assert!(output.status.success(), "{}", text(&output.stderr));
        let module = cns_bytecode::decode(&std::fs::read(bytecode).unwrap()).unwrap();
        let module = cns_bytecode::verify(module).unwrap();
        Both {
            dir,
            watched,
            module,
        }
    }

    /// What both do, if it is the same.
    pub fn run(&self, simulated: Simulated) -> Result<Outcome, String> {
        let wanted = self.run_in_vm(simulated);
        let found = run_simulated(&self.watched, &self.dir, simulated);
        if found == wanted {
            return Ok(wanted);
        }
        let dir = self.dir.display();
        Err(format!(
            "{dir} with {simulated:?}, in the VM:\n{wanted:?}\nnative:\n{found:?}"
        ))
    }

    /// The same as `cns run` does, which has not all of these options.
    fn run_in_vm(&self, simulated: Simulated) -> Outcome {
        let seed = simulated.seed;
        let number = seed.unwrap_or(0);
        let mut out = Vec::new();
        let mut report = String::new();
        let mut add = |trap: &Trap, goes_on: bool| {
            report += &trap.report(goes_on, cns_syntax::is_std);
            report += "\n";
        };
        let disk = Rc::<SimulatedDisk>::default();
        let folder = Rc::new(TemporaryFolder::new(false));
        let network = match simulated.faults {
            true => SimulatedNetwork::with_faults(number),
            false => SimulatedNetwork::default(),
        };
        let mut failed = |trap: &Trap| add(trap, true);
        let host = Host {
            out: &mut out,
            clock: &SimulatedClock::new(simulated.now).with_step(simulated.step),
            disk: &*disk,
            env: &cns_system::variable,
            args: &[],
            input: &NoInput,
            network: &network,
            databases: Rc::new(SimulatedDatabases::new(number, &disk, &folder, None)),
            failed: simulated.goes_on.then_some(&mut failed),
            seed,
        };
        let result = cns_vm::run(&self.module, &Limits::default(), host);
        let code = match result {
            Ok(exit) => {
                let (code, line) = exit.parts();
                report.extend(line.map(|line| line + "\n"));
                code.into()
            }
            Err(trap) => {
                add(&trap, false);
                3
            }
        };
        (Some(code), text(&out), report)
    }
}

#[derive(Debug, PartialEq)]
pub enum Checked {
    Same,
    /// It has errors, or needs an option that only the VM has.
    Other,
}

/// What `cns run` shows with `--seed` if there is no `--now`.
const SEED_TIME: &str = "2000-01-01T00:00:00Z";

/// Compares a native program with the VM. `folder` is for files, and `options` are those for
/// `cns run`.
pub fn check(program: &Path, folder: &Path, options: &[&str]) -> Result<Checked, String> {
    let program = program.canonicalize().unwrap();
    let path = program.to_str().unwrap();
    let (mut both, mut only_vm, mut now) = (Vec::new(), Vec::new(), None);
    for option in options.chunks(2) {
        match option {
            ["--memory" | "--tasks", _] => both.extend(option),
            ["--budget", _] => only_vm.extend(option),
            ["--now", time] => now = Some(*time),
            _ => return Ok(Checked::Other),
        }
    }

    let native = folder.join("native");
    let build = |rest: &[&str]| cns(&[&["build", path], &both[..], rest].concat());
    let built = build(&["--native", "-o", native.to_str().unwrap()]);
    if !built.status.success() {
        let report = text(&built.stderr);
        return match built.status.code() {
            Some(1) if !cns(&["check", path]).status.success() => Ok(Checked::Other),
            Some(1) if report.starts_with("[E0603] Error: a program in a browser cannot") => {
                Ok(Checked::Other)
            }
            _ => Err(format!("does not build:\n{report}")),
        };
    }
    let run = |dir: &Path, options: &[&str]| {
        let output = cns_in(
            dir,
            &[&["run"], &both[..], &only_vm, options, &[path]].concat(),
        );
        outcome(&output)
    };
    let same = |wanted: &Outcome, found: &Outcome, what: &str| match wanted == found {
        true => Ok(()),
        false => Err(format!("in the VM:\n{wanted:?}\n{what}:\n{found:?}")),
    };
    // Others can only be compared with a clock that both can set.
    let usual = now.is_none().then(|| run(Path::new("."), &[]));
    if let Some(wanted) = &usual {
        if wanted.2.starts_with("[R0006]") {
            return Ok(Checked::Other);
        }
        let output = on_one_core(&native);
        same(wanted, &outcome(&output), "native")?;
    }
    systems::remove(&native);
    let so_far = match usual {
        Some(_) => Checked::Same,
        None => Checked::Other,
    };
    let is_web = systems::is_web();
    if systems::are_wanted() && !is_web && !systems::is_windows() {
        // What follows is about programs that the C compiler of this computer makes. These others do the same.
        return Ok(so_far);
    }

    let written = build(&["--c", folder.to_str().unwrap()]);
    assert!(written.status.success(), "{}", text(&written.stderr));
    let watched = folder.join("watched");
    let start = std::fs::read_to_string(folder.join("cns_start.c")).unwrap();
    if is_web {
        // This always has the usual limits.
        let built = both
            .is_empty()
            .then(|| build_without_stacks(&program, folder, &watched));
        match built.flatten() {
            Some(built) => built?,
            None => return Ok(so_far),
        }
    } else {
        build_watched(folder, &watched)?;
    }
    if let Some(wanted) = &usual {
        let output = on_one_core(&watched);
        same(wanted, &outcome(&output), "native and watched")?;
    }
    if now.is_some() || start.contains("cns_start_tasks") {
        // In the usual order, and in some others.
        let time = now.unwrap_or(SEED_TIME);
        let files = folder.join("files");
        for seed in [None, Some(1), Some(2), Some(3), Some(4)] {
            // Only the program really changes files.
            let _ = std::fs::remove_dir_all(&files);
            std::fs::create_dir(&files).unwrap();
            let number = seed.map(|seed| seed.to_string());
            let mut options = vec!["--now", time];
            options.extend(number.iter().flat_map(|seed| ["--seed", seed]));
            let wanted = run(&files, &options);
            if wanted.2.starts_with("[R0006]") {
                // Without a budget, it might never end.
                return Ok(Checked::Other);
            }
            let now = cns_vm::parse_time(time).unwrap();
            let simulated = Simulated {
                now,
                seed,
                ..Simulated::default()
            };
            let found = run_simulated(&watched, &files, simulated);
            same(&wanted, &found, &format!("native with {simulated:?}"))?;
        }
    }
    systems::remove(&watched);
    Ok(Checked::Same)
}

/// Calls `run` with every number below `count`, several at a time, and collects the errors.
pub fn in_parallel(count: usize, run: impl Fn(usize) -> Result<(), String> + Sync) {
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    if let Err(error) = run(i) {
                        failures.lock().unwrap().push(error);
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    let shown: Vec<&String> = failures.iter().take(3).collect();
    let shown = shown.iter().map(|error| format!("{error}\n"));
    assert!(
        failures.is_empty(),
        "{} failed, such as\n{}",
        failures.len(),
        shown.collect::<String>()
    );
}
