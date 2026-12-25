//! The `cns` command.

mod client;
mod databases;
mod disk;
mod effects;
mod http1;
mod native;
mod network;
mod project;
mod real_databases;
mod server;
mod signals;
mod sql;
mod sqlite;
mod tls;

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ariadne::{Color, Config, IndexType, Label, Report, ReportKind};
use cns_bytecode::{MAGIC, Module, VerifiedModule};
use cns_syntax::{Diagnostic, Sources, Text};
use cns_vm::{Clock, Host, Limits, SimulatedClock, SimulatedNetwork, Trap, TrapKind};

use crate::databases::{SimulatedDatabases, TemporaryFolder};
use crate::disk::{RealDisk, SimulatedDisk};
use crate::network::RealNetwork;
use crate::project::{Problem, Root, Target};
use crate::real_databases::{OpenFiles, RealDatabases};

const USAGE: &str = "\
Common Sense

Usage: cns <command> [file]

Commands:
  run [file]              Run a program (.cns source or .csbc bytecode)
  check [file]            Look for errors without running
  build [file] [-o out]   Compile to bytecode, or to a program of its own
  disasm [file]           Show the bytecode
  effects [file]          Show which packages use files, the network or databases,
                          and how

Options for build:
  --native                Make a program that runs without cns, and is much
                          faster. This needs a C compiler. It cannot do
                          everything yet, and says so
  --c <folder>            Only write the C for that, and what it needs
  --memory <mb>           As for run, for a program of its own

Options for run:
  --budget <n>            Stop after n calls and loop iterations
  --faults                Let some requests go wrong in the simulated network: one
                          in ten is not sent, gets lost, has no answer or takes
                          long. This needs --seed or --seeds, which decide
                          which ones
  --memory <mb>           Stop when strings, lists, maps and channels need more
                          than this many megabytes (default 1024)
  --now <time>            Start with a clock that shows a time such as
                          2026-12-24T09:30:00Z. It stands still, except that it
                          jumps ahead when all tasks wait. So nothing takes any
                          time, and every run is the same. Files and databases
                          that the program changes stay as they are on the disk,
                          and requests only reach the servers in the program itself
  --seed <n>              Let tasks take turns in a random order. The same n
                          always gives the same run. The clock, the files, the
                          databases and the network are as with --now
  --seeds <n>             Try the seeds 1 to n without showing what the program
                          prints. If one stops the program, run that one again
                          and show everything
  --tasks <n>             Stop when there are more than n tasks at once
                          (default 100000)

Without a file, this is about the project in the current folder: the one with a
common.toml, which starts at src/main.cns. A project without that file is a
library, which has nothing to run or build.";

/// How a command can fail, which decides the exit code.
enum Failure {
    /// The code has errors, which were already printed.
    Rejected,
    /// The program was stopped while running; already printed.
    Trapped,
    Other(String),
}

impl From<Problem> for Failure {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Manifest(sources, diags) => reject(&diags, &sources),
            Problem::Other(message) => Failure::Other(message),
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Other(message)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match command(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Rejected) => ExitCode::from(1),
        Err(Failure::Trapped) => ExitCode::from(3),
        Err(Failure::Other(message)) => {
            eprintln!("error: {message}");
            ExitCode::from(2)
        }
    }
}

fn command(args: &[String]) -> Result<(), Failure> {
    let Some((name, rest)) = args.split_first() else {
        println!("{USAGE}");
        return Ok(());
    };
    match name.as_str() {
        "run" => {
            let flags = [
                "--budget", "--memory", "--now", "--seed", "--seeds", "--tasks",
            ];
            let options = Options::parse(rest, &flags, &["--faults"])?;
            let mut limits = Limits::default();
            if let Some(n) = options.value("--budget") {
                let budget = n.parse().map_err(|_| format!("invalid budget `{n}`"))?;
                limits.budget = Some(budget);
            }
            limits.max_memory = options.memory()?;
            if let Some(n) = options.value("--tasks") {
                let tasks = n.parse().map_err(|_| format!("invalid number `{n}`"))?;
                limits.max_tasks = tasks;
            }
            let seed = options.value("--seed").map(|n| {
                let seed = n.parse::<u64>();
                seed.map_err(|_| format!("invalid seed `{n}`; it is a number from 0 on"))
            });
            let seed = seed.transpose()?;
            let seeds = options.value("--seeds").map(|n| {
                let seeds = n.parse::<u64>().ok().filter(|&n| n > 0);
                seeds.ok_or(format!("invalid number of seeds `{n}`"))
            });
            let seeds = seeds.transpose()?;
            if seed.and(seeds).is_some() {
                let message = "--seed runs one seed and --seeds tries many; use one of them";
                return Err(Failure::Other(message.to_string()));
            }
            let faults = options.has("--faults");
            if faults && seed.or(seeds).is_none() {
                let message = "--faults needs --seed or --seeds, which decide what goes wrong";
                return Err(Failure::Other(message.to_string()));
            }
            let now = options.value("--now").map(|text| {
                let time = cns_vm::parse_time(text);
                time.ok_or(format!(
                    "invalid time `{text}`; write it as in 2026-12-24T09:30:00Z"
                ))
            });
            let now = now.transpose()?.or(seed.and(Some(SEED_TIME)));
            let module = load(&options.program()?)?;
            let simulation = Simulation {
                module: &module,
                limits: &limits,
                now: now.unwrap_or(SEED_TIME),
                faults,
                folder: Rc::new(TemporaryFolder::new(seeds.is_some())),
            };
            match (seeds, now) {
                (Some(seeds), _) => simulation.try_seeds(seeds),
                (None, Some(_)) => simulation.show(seed),
                (None, None) => {
                    let clock = &RealClock(Instant::now());
                    let network = &RealNetwork::new();
                    let files = Rc::<OpenFiles>::default();
                    let databases = RealDatabases::new(Rc::clone(&files), network.events());
                    let host = Host {
                        out: &mut io::stdout().lock(),
                        clock,
                        disk: &RealDisk { databases: files },
                        network,
                        databases: Rc::new(databases),
                        // Whoever started the program is not there for each request.
                        failed: Some(&mut |trap| show_trap(trap, true)),
                        seed: None,
                    };
                    show_result(cns_vm::run(&module, &limits, host))
                }
            }
        }
        "check" => {
            let options = Options::parse(rest, &[], &[])?;
            let target = options.target()?;
            let whole = target.project.is_some();
            let module = match read(&target)? {
                Input::Bytecode(module) => module,
                Input::Source(text) => compile(&target, text, whole)?.module,
            };
            verify(module, &target.file)?;
            println!("no errors");
            Ok(())
        }
        "build" => {
            let options = Options::parse(rest, &["-o", "--c", "--memory"], &["--native"])?;
            let native = options.has("--native");
            let memory = options.memory()?;
            if options.value("--memory").is_some() && !native && options.value("--c").is_none() {
                let message = "--memory is for --native and --c; give it to `cns run` for bytecode";
                return Err(Failure::Other(message.to_string()));
            }
            if options.value("--c").is_some() && (native || options.value("-o").is_some()) {
                let message = "--c only writes C; use it without --native and -o";
                return Err(Failure::Other(message.to_string()));
            }
            let target = options.program()?;
            let extension = if native { "" } else { "csbc" };
            let out = match (options.value("-o"), &target.project) {
                (Some(path), _) => PathBuf::from(path),
                (None, Some((folder, name))) => folder.join(name).with_added_extension(extension),
                (None, None) => target.file.with_extension(extension),
            };
            if out == target.file {
                return Err(Failure::Other(
                    "the output would overwrite the input".to_string(),
                ));
            }
            if let Some(folder) = options.value("--c") {
                let name = target
                    .file
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy();
                let name = target.project.as_ref().map_or(&*name, |(_, name)| name);
                for path in native::write(Path::new(folder), name, &to_c(&target, memory)?)? {
                    println!("wrote {}", path.display());
                }
                return Ok(());
            }
            if native {
                native::build(&to_c(&target, memory)?, &out)?;
                println!("wrote {}", out.display());
                return Ok(());
            }
            let module = load(&target)?;
            std::fs::write(&out, cns_bytecode::encode(module.module()))
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {}", out.display());
            Ok(())
        }
        "disasm" => {
            let options = Options::parse(rest, &[], &[])?;
            // Not verified on purpose: this is how to inspect a broken module.
            let module = read_module(&options.program()?)?;
            print_all(&cns_bytecode::disassemble(&module))
        }
        "effects" => {
            let options = Options::parse(rest, &[], &[])?;
            let target = options.target()?;
            let whole = target.project.is_some();
            let Input::Source(text) = read(&target)? else {
                return Err(Failure::Other(format!(
                    "{} is bytecode, which does not say what is from which package; \
                     name a source file",
                    target.file.display()
                )));
            };
            // To decide what to allow, one has to know what there is.
            let compiled = compile_anyway(&target, text, whole)?;
            let mut shown = effects::table(&compiled);
            if whole {
                shown += &effects::unused(&compiled);
            }
            print_all(&shown)?;
            only_allowed(compiled).map(|_| ())
        }
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        "version" | "--version" | "-V" => {
            println!("cns {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => Err(Failure::Other(format!(
            "unknown command `{other}`; see `cns help`"
        ))),
    }
}

struct Options {
    file: Option<PathBuf>,
    /// Those that were given and have no value.
    switches: Vec<String>,
    /// The flags that were given, with their values.
    values: Vec<(String, String)>,
}

impl Options {
    /// `flags` have a value, and `switches` have none.
    fn parse(args: &[String], flags: &[&str], switches: &[&str]) -> Result<Options, String> {
        let mut file = None;
        let mut given_switches = Vec::new();
        let mut values = Vec::new();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if flags.contains(&arg.as_str()) {
                let given = args.next().ok_or(format!("{arg} needs a value"))?;
                values.push((arg.clone(), given.clone()));
            } else if switches.contains(&arg.as_str()) {
                given_switches.push(arg.clone());
            } else if arg.starts_with('-') {
                return Err(format!("unknown option `{arg}`"));
            } else if file.replace(PathBuf::from(arg)).is_some() {
                return Err("only one file can be given".to_string());
            }
        }
        Ok(Options {
            file,
            switches: given_switches,
            values,
        })
    }

    /// How many bytes a program may use.
    fn memory(&self) -> Result<usize, String> {
        let Some(n) = self.value("--memory") else {
            return Ok(Limits::default().max_memory);
        };
        let bytes = n.parse().ok().and_then(|n: usize| n.checked_mul(1 << 20));
        bytes.ok_or(format!("invalid memory size `{n}`"))
    }

    fn target(&self) -> Result<Target, Problem> {
        match &self.file {
            Some(file) => Ok(Target {
                file: file.clone(),
                project: None,
            }),
            None => project::current(),
        }
    }

    /// The same for commands that need something to run.
    fn program(&self) -> Result<Target, Problem> {
        let target = self.target()?;
        match target.is_library() {
            true => Err(Problem::Other(format!(
                "there is no {}, so this project is a library; \
                 it can only be checked, with `cns check`",
                target.file.display()
            ))),
            false => Ok(target),
        }
    }

    fn has(&self, switch: &str) -> bool {
        self.switches.iter().any(|given| given == switch)
    }

    /// The value of a flag. If it was given twice, the last one counts.
    fn value(&self, flag: &str) -> Option<&str> {
        let mut given = self.values.iter().rev();
        let found = given.find(|(name, _)| name == flag);
        found.map(|(_, value)| value.as_str())
    }
}

/// Reads and verifies a program. Freshly compiled code is verified too, so a
/// compiler bug cannot reach the VM.
fn load(target: &Target) -> Result<VerifiedModule, Failure> {
    verify(read_module(target)?, &target.file)
}

fn verify(module: Module, path: &Path) -> Result<VerifiedModule, Failure> {
    cns_bytecode::verify(module)
        .map_err(|e| Failure::Other(format!("{}: invalid bytecode: {e}", path.display())))
}

fn read_module(target: &Target) -> Result<Module, Failure> {
    match read(target)? {
        Input::Bytecode(module) => Ok(module),
        Input::Source(text) => Ok(compile(target, text, false)?.module),
    }
}

/// Turns a program into C. Its bytecode is verified as well: that finds mistakes of the
/// compiler that would be in both.
fn to_c(target: &Target, memory: usize) -> Result<String, Failure> {
    let Input::Source(text) = read(target)? else {
        return Err(Failure::Other(format!(
            "{} is bytecode; a native program is made from the source",
            target.file.display()
        )));
    };
    let compiled = compile(target, text, false)?;
    let sources = &compiled.source.sources;
    let code = cns_ir::to_c(&compiled.checked, sources, memory);
    let code = code.map_err(|diags| reject(&diags, sources))?;
    verify(compiled.module, &target.file)?;
    Ok(code)
}

/// What is in the file that a program starts with.
enum Input {
    Source(Text),
    Bytecode(Module),
}

/// Reads and decodes a file, judging by its content. For a library, which has no
/// such file, this gives a program that does nothing.
fn read(target: &Target) -> Result<Input, Failure> {
    if target.is_library() {
        let nothing = ("(start)".to_string(), "fn main() { }".to_string());
        return Ok(Input::Source(nothing));
    }
    let path = &target.file;
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if bytes.starts_with(&MAGIC) {
        return cns_bytecode::decode(&bytes)
            .map(Input::Bytecode)
            .map_err(|e| Failure::Other(format!("{}: {e}", path.display())));
    }
    Ok(Input::Source(project::to_text(bytes, path)?))
}

/// A program without errors, and what became of it.
struct Compiled {
    root: Root,
    source: cns_syntax::Program,
    checked: cns_sema::hir::Program,
    module: Module,
}

/// Compiles the program that starts with this text. `whole` includes the files
/// of the project that nothing imports.
fn compile(target: &Target, text: Text, whole: bool) -> Result<Compiled, Failure> {
    only_allowed(compile_anyway(target, text, whole)?)
}

/// Rejects a program if one of its packages does what it may not.
fn only_allowed(compiled: Compiled) -> Result<Compiled, Failure> {
    let diags = effects::not_allowed(&compiled);
    match diags.is_empty() {
        true => Ok(compiled),
        false => Err(reject(&diags, &compiled.source.sources)),
    }
}

/// The same as `compile`, whatever its packages do.
fn compile_anyway(target: &Target, text: Text, whole: bool) -> Result<Compiled, Failure> {
    let (root, name) = Root::of(&target.file)?;
    // No import can lead to a module without a name.
    let name = if target.is_library() { "" } else { &name };
    let (others, problems) = match whole {
        true => root.all(),
        false => (Vec::new(), Vec::new()),
    };
    let (source, diags) = cns_syntax::load(name, text, others, &root.packages, &mut |wanted| {
        root.find(wanted)
    });
    let compiled = match diags.is_empty() {
        true => cns_sema::check(&source).and_then(|checked| {
            let module = cns_ir::compile(&checked, &source.sources)?;
            Ok((checked, module))
        }),
        false => Err(diags),
    };
    let (checked, module) = compiled.map_err(|diags| reject(&diags, &source.sources))?;
    // Had it been imported, the error would be there.
    match problems.into_iter().next() {
        Some(problem) => Err(Failure::Other(problem)),
        None => Ok(Compiled {
            root,
            source,
            checked,
            module,
        }),
    }
}

fn reject(diags: &[Diagnostic], sources: &Sources) -> Failure {
    for diag in diags {
        show(diag, sources);
    }
    let plural = if diags.len() == 1 { "" } else { "s" };
    eprintln!("{} error{plural}", diags.len());
    Failure::Rejected
}

fn show(diag: &Diagnostic, sources: &Sources) {
    let color = io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let files = sources.files();
    let span = |span: cns_syntax::Span| {
        let file = &files[sources.index(span)];
        let at = |position: u32| (position - file.start) as usize;
        (file.name.clone(), at(span.start)..at(span.end))
    };
    let mut report = Report::build(ReportKind::Error, span(diag.span))
        .with_config(
            Config::default()
                .with_index_type(IndexType::Byte)
                .with_color(color),
        )
        .with_code(diag.code)
        .with_message(&diag.message);
    let mut labels = vec![(diag.span, &diag.label, Color::Red)];
    labels.extend(diag.notes.iter().map(|(at, text)| (*at, text, Color::Blue)));
    // Out of order, each label would be shown as a separate piece of the file.
    // The file with the mistake goes first.
    let main = sources.index(diag.span);
    labels.sort_by_key(|(at, ..)| (sources.index(*at) != main, at.start));
    let mut shown: Vec<usize> = labels.iter().map(|(at, ..)| sources.index(*at)).collect();
    shown.dedup();
    for (at, text, color) in labels {
        report = report.with_label(Label::new(span(at)).with_message(text).with_color(color));
    }
    if let Some(help) = &diag.help {
        report = report.with_help(help);
    }
    let shown = shown.into_iter().map(|index| &files[index]);
    let texts: Vec<_> = shown.map(|f| (f.name.clone(), f.text.clone())).collect();
    // There is nowhere left to report a failure to write to stderr.
    let _ = report.finish().eprint(ariadne::sources(texts));
}

/// What the clock first shows with `--seed`, if there is no `--now`: the start of
/// 2000.
const SEED_TIME: i64 = 946_684_800_000_000;

/// The clock of this computer, and when the program started.
struct RealClock(Instant);

fn micros(time: Duration) -> i64 {
    i64::try_from(time.as_micros()).unwrap_or(i64::MAX)
}

/// The time now, in microseconds since the start of 1970 in UTC.
fn unix_time() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(since) => micros(since),
        Err(before) => -micros(before.duration()),
    }
}

impl Clock for RealClock {
    fn now(&self) -> i64 {
        unix_time()
    }

    fn elapsed(&self) -> i64 {
        micros(self.0.elapsed())
    }

    fn wait_until(&self, elapsed: i64) {
        let left = elapsed.saturating_sub(self.elapsed());
        std::thread::sleep(Duration::from_micros(left.max(0) as u64));
    }
}

/// Shows why a program was stopped, if it was.
fn show_result(result: Result<(), Trap>) -> Result<(), Failure> {
    match result {
        Ok(()) => Ok(()),
        // The reader went away, as in `cns run x.cns | head`. Not an error.
        Err(Trap {
            kind: TrapKind::Output(e),
            ..
        }) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(trap) => {
            show_trap(&trap, false);
            Err(Failure::Trapped)
        }
    }
}

/// How many changed files and faults to show after a simulated run.
const MAX_LINES: usize = 10;

/// Runs a program in a way that can be repeated exactly.
struct Simulation<'a> {
    module: &'a VerifiedModule,
    limits: &'a Limits,
    /// What the clock shows first.
    now: i64,
    /// Whether some requests go wrong.
    faults: bool,
    /// For copies of databases.
    folder: Rc<TemporaryFolder>,
}

impl Simulation<'_> {
    fn run(
        &self,
        seed: Option<u64>,
        out: &mut dyn Write,
        disk: &Rc<SimulatedDisk>,
        network: &SimulatedNetwork,
    ) -> Result<(), Trap> {
        let databases = SimulatedDatabases::new(seed.unwrap_or(0), disk, &self.folder);
        let host = Host {
            out,
            clock: &SimulatedClock::new(self.now),
            disk: &**disk,
            network,
            databases: Rc::new(databases),
            failed: None,
            seed,
        };
        cns_vm::run(self.module, self.limits, host)
    }

    fn network(&self, seed: Option<u64>) -> SimulatedNetwork {
        let seed = seed.filter(|_| self.faults);
        seed.map_or_else(SimulatedNetwork::default, SimulatedNetwork::with_faults)
    }

    /// Runs the program once, and shows everything.
    fn show(&self, seed: Option<u64>) -> Result<(), Failure> {
        let (disk, network) = (Rc::<SimulatedDisk>::default(), self.network(seed));
        let result = self.run(seed, &mut io::stdout().lock(), &disk, &network);
        let result = show_result(result);
        let changes = disk.changes();
        if !changes.is_empty() {
            let mut lines = vec![
                "This run was simulated, and nothing on the disk has changed. These files would have:"
                    .to_string(),
            ];
            let shown = changes.iter().take(MAX_LINES);
            lines.extend(shown.map(|path| format!("  {path}")));
            let hidden = changes.len().saturating_sub(MAX_LINES);
            if hidden > 0 {
                lines.push(format!("  ... {hidden} more ..."));
            }
            say(&lines.join("\n"));
        }
        let faults = network.faults();
        if !faults.is_empty() {
            let mut lines = vec!["These requests went wrong because of --faults:".to_string()];
            // The last ones are the most likely reason if the program has stopped.
            let hidden = faults.len().saturating_sub(MAX_LINES);
            if hidden > 0 {
                lines.push(format!("  ... {hidden} more ..."));
            }
            lines.extend(faults[hidden..].iter().map(|fault| format!("  {fault}")));
            say(&lines.join("\n"));
        }
        result
    }

    /// Looks for a seed that stops the program, starting at 1.
    fn try_seeds(&self, seeds: u64) -> Result<(), Failure> {
        let stops = |&seed: &u64| {
            let (disk, network) = (Rc::<SimulatedDisk>::default(), self.network(Some(seed)));
            let result = self.run(Some(seed), &mut io::sink(), &disk, &network);
            result.is_err()
        };
        let Some(seed) = (1..=seeds).find(stops) else {
            println!("no seed from 1 to {seeds} stops the program");
            return Ok(());
        };
        // A seed always gives the same run, so there was no need to keep the output.
        let result = self.show(Some(seed));
        let more = if self.faults { " --faults" } else { "" };
        say(&format!(
            "This was seed {seed}. To repeat it, use --seed {seed}{more}"
        ));
        result
    }
}

/// Writes a line to stderr. If nobody reads that, this is no reason to stop.
fn say(text: &str) {
    let _ = io::stderr().write_all(format!("{text}\n").as_bytes());
}

/// `goes_on` is true if only a request was stopped.
fn show_trap(trap: &Trap, goes_on: bool) {
    // For a program, the standard library is a part of the language.
    say(&trap.report(goes_on, cns_syntax::is_std));
}

fn print_all(text: &str) -> Result<(), Failure> {
    match io::stdout().lock().write_all(text.as_bytes()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            Err(Failure::Other(format!("cannot write output: {e}")))
        }
        _ => Ok(()),
    }
}
