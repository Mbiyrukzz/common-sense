//! The `cns` command.

mod effects;
mod native;
mod project;

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use ariadne::{Color, Config, IndexType, Label, Report, ReportKind};
use cns_bytecode::{MAGIC, Module, VerifiedModule};
use cns_ir::{CFile, NativeLimits};
use cns_syntax::{Diagnostic, Sources, Text};
use cns_system::databases::{SimulatedDatabases, TemporaryFolder};
use cns_system::disk::SimulatedDisk;
use cns_system::files::RealDisk;
use cns_system::network::RealNetwork;
use cns_system::real_databases::{OpenFiles, RealDatabases, is_database};
use cns_system::test_servers::TestServer;
use cns_system::{RealClock, say};
use cns_vm::{
    Databases, DatabasesWithFaults, Host, Limits, Line, SimulatedClock, SimulatedNetwork, Trap,
    TrapKind,
};

use crate::project::{Problem, Root, Target};

const USAGE: &str = "\
Common Sense

Usage: cns <command> [file]

Commands:
  run [file]              Run a program (.cns source or .csbc bytecode)
  check [file]            Look for errors without running
  build [file] [-o out]   Compile to bytecode, or to a program of its own
  disasm [file]           Show the bytecode
  effects [file]          Show which packages use files, the network, databases or
                          environment variables, and how

Options for build:
  --native                Make a program that runs without cns, and is much
                          faster. This needs a C compiler
  --c <folder>            Only write the C for that, and what it needs
  --memory <mb>, --tasks <n>
                          As for run, for a program of its own

Options for run:
  --budget <n>            Stop after n calls and loop iterations
  --database <url>        In a run with --now, --seed or --seeds, use this server
                          with PostgreSQL or MySQL for all databases that the
                          program connects to. Each run gets new ones there, and
                          they are gone afterwards. The others on it stay as
                          they are
  --faults                Let some requests go wrong in the simulated network: one
                          in ten is not sent, gets lost, has no answer or takes
                          long. The same happens to one in twenty calls to a
                          database. This needs --seed or --seeds, which decide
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
                "--budget",
                "--database",
                "--memory",
                "--now",
                "--seed",
                "--seeds",
                "--tasks",
            ];
            let options = Options::parse(rest, &flags, &["--faults"])?;
            let mut limits = Limits::default();
            if let Some(n) = options.value("--budget") {
                let budget = n.parse().map_err(|_| format!("invalid budget `{n}`"))?;
                limits.budget = Some(budget);
            }
            limits.max_memory = options.memory()?;
            limits.max_tasks = options.tasks()?;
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
            let server = options.value("--database");
            if server.is_some() && seeds.is_none() && now.is_none() {
                let message = "--database is for tests, and needs --seed, --seeds or --now; a real run \
                               connects to the server that the program names";
                return Err(Failure::Other(message.to_string()));
            }
            let module = load(&options.program()?)?;
            let simulation = Simulation {
                module: &module,
                limits: &limits,
                now: now.unwrap_or(SEED_TIME),
                faults,
                folder: Rc::new(TemporaryFolder::new(seeds.is_some())),
                server: server.map(TestServer::connect).transpose()?,
            };
            match (seeds, now) {
                (Some(seeds), _) => simulation.try_seeds(seeds),
                (None, Some(_)) => simulation.show(seed),
                (None, None) => {
                    let clock = &RealClock::start();
                    let network = &RealNetwork::new();
                    let files = Rc::<OpenFiles>::default();
                    let databases = RealDatabases::new(
                        Rc::clone(&files),
                        network.events(),
                        Some(cns_system::servers::open),
                    );
                    let disk = RealDisk::new(|path: &str| match files.has(path) {
                        true => Err(is_database()),
                        false => Ok(()),
                    });
                    let host = Host {
                        out: &mut io::stdout().lock(),
                        clock,
                        disk: &disk,
                        env: &cns_system::variable,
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
            let limits = ["--memory", "--tasks"];
            let options =
                Options::parse(rest, &[&["-o", "--c"][..], &limits].concat(), &["--native"])?;
            let native = options.has("--native");
            let limit = limits.iter().find(|limit| options.value(limit).is_some());
            if let Some(limit) = limit
                && !native
                && options.value("--c").is_none()
            {
                return Err(Failure::Other(format!(
                    "{limit} is for --native and --c; give it to `cns run` for bytecode"
                )));
            }
            let limits = NativeLimits {
                memory: options.memory()?,
                tasks: options.tasks()?,
            };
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
                for path in native::write(Path::new(folder), to_c(&target, limits)?)? {
                    println!("wrote {}", path.display());
                }
                return Ok(());
            }
            if native {
                native::build(to_c(&target, limits)?, &out)?;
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

    fn tasks(&self) -> Result<usize, String> {
        let Some(n) = self.value("--tasks") else {
            return Ok(Limits::default().max_tasks);
        };
        n.parse().map_err(|_| format!("invalid number `{n}`"))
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
fn to_c(target: &Target, limits: NativeLimits) -> Result<Vec<CFile>, Failure> {
    let Input::Source(text) = read(target)? else {
        return Err(Failure::Other(format!(
            "{} is bytecode; a native program is made from the source",
            target.file.display()
        )));
    };
    let compiled = compile(target, text, false)?;
    let sources = &compiled.source.sources;
    let code = cns_ir::to_c(&compiled.checked, sources, limits);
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
    /// Whether some requests and calls to databases go wrong.
    faults: bool,
    /// For copies of databases.
    folder: Rc<TemporaryFolder>,
    /// For databases on a server.
    server: Option<Rc<TestServer>>,
}

impl Simulation<'_> {
    /// Also gives a line for all that went wrong because of `--faults`.
    fn run(
        &self,
        seed: Option<u64>,
        out: &mut dyn Write,
        disk: &Rc<SimulatedDisk>,
    ) -> (Result<(), Trap>, Vec<Line>) {
        let server = self.server.as_ref();
        let databases = SimulatedDatabases::new(seed.unwrap_or(0), disk, &self.folder, server);
        let databases: Rc<dyn Databases> = Rc::new(databases);
        let clock = Rc::new(SimulatedClock::new(self.now));
        let (network, faulty) = match seed.filter(|_| self.faults) {
            None => (SimulatedNetwork::default(), None),
            Some(seed) => {
                let (databases, clock) =
                    (Rc::clone(&databases), Rc::<SimulatedClock>::clone(&clock));
                let faulty = DatabasesWithFaults::new(seed, databases, clock);
                (SimulatedNetwork::with_faults(seed), Some(Rc::new(faulty)))
            }
        };
        let host = Host {
            out,
            clock: &*clock,
            disk: &**disk,
            env: &cns_system::variable,
            network: &network,
            databases: match &faulty {
                Some(faulty) => Rc::<DatabasesWithFaults>::clone(faulty),
                None => databases,
            },
            failed: None,
            seed,
        };
        let result = cns_vm::run(self.module, self.limits, host);
        let mut lines = network.faults();
        lines.extend(faulty.iter().flat_map(|faulty| faulty.faults()));
        lines.sort_by_key(|(time, _)| *time);
        (result, lines)
    }

    /// If something is wrong with the server, a run says nothing about the program.
    fn check_server(&self) -> Result<(), Failure> {
        let problem = self.server.as_ref().and_then(|server| server.problem());
        problem.map_or(Ok(()), |why| Err(Failure::Other(why)))
    }

    /// Runs the program once, and shows everything.
    fn show(&self, seed: Option<u64>) -> Result<(), Failure> {
        let disk = Rc::<SimulatedDisk>::default();
        let (result, faults) = self.run(seed, &mut io::stdout().lock(), &disk);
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
        if !faults.is_empty() {
            let mut lines = vec!["This went wrong because of --faults:".to_string()];
            // The last ones are the most likely reason if the program has stopped.
            let hidden = faults.len().saturating_sub(MAX_LINES);
            if hidden > 0 {
                lines.push(format!("  ... {hidden} more ..."));
            }
            let shown = faults[hidden..].iter();
            lines.extend(shown.map(|(_, fault)| format!("  {fault}")));
            say(&lines.join("\n"));
        }
        self.check_server()?;
        result
    }

    /// Looks for a seed that stops the program, starting at 1.
    fn try_seeds(&self, seeds: u64) -> Result<(), Failure> {
        for seed in 1..=seeds {
            let (result, _) = self.run(Some(seed), &mut io::sink(), &Rc::default());
            self.check_server()?;
            if result.is_ok() {
                continue;
            }
            // A seed always gives the same run, so there was no need to keep the output.
            let result = self.show(Some(seed));
            let faults = if self.faults { " --faults" } else { "" };
            let server = match self.server {
                Some(_) => " and the same --database",
                None => "",
            };
            say(&format!(
                "This was seed {seed}. To repeat it, use --seed {seed}{faults}{server}"
            ));
            return result;
        }
        println!("no seed from 1 to {seeds} stops the program");
        Ok(())
    }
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
