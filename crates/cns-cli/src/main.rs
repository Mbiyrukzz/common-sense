//! The `cns` command.

mod apk;
mod app;
mod dll;
mod effects;
mod formatting;
mod godot;
mod instead;
mod key;
mod libraries;
mod lsp;
mod made_for;
mod native;
mod new;
mod page;
mod paths;
mod project;
mod queries;
mod resources;
mod simulation;
mod systems;
mod testing;
mod webassembly;

use std::collections::BTreeSet;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use ariadne::{Color, Config, IndexType, Label, Report, ReportKind};
use cns_bytecode::{FuncIdx, MAGIC, Module, VerifiedModule};
use cns_ir::{CProgram, NativeLimits};
use cns_library::System;
use cns_syntax::{Diagnostic, Purpose, Sources, Tests, Text};
use cns_system::databases::TemporaryFolder;
use cns_system::files::RealDisk;
use cns_system::network::RealNetwork;
use cns_system::real_databases::{OpenFiles, RealDatabases, is_database};
use cns_system::test_servers::TestServer;
use cns_system::{RealClock, RealInput, say};
use cns_vm::{Exit, Host, Limits, Trap, TrapKind};

use crate::godot::{Files, Godot};
use crate::libraries::Folder;
use crate::native::Trouble;
use crate::paths::{Shown, whole};
use crate::project::{App, Open, Problem, Root, Target};
use crate::simulation::{SEED_TIME, Simulation};
use crate::testing::{How, Seeds, Test};

const USAGE: &str = "\
cns-lang, the Common Sense language

Usage: cns <command> [file]

Commands:
  new <folder> [--godot]  Make a new project, with a program that says hello. With
                          --godot, it is a game for Godot, in which somebody walks
  run [file] [-- args]    Run a program (.cns source or .csbc bytecode). It gets
                          what comes after `--`, and decides about the exit code
  test [file] [name]      Run the tests of a project or file. With a name, only
                          those that have it in theirs
  check [file]            Look for errors without running
  fmt [file] [--check]    Put spaces and empty lines where they are in all files.
                          Line breaks stay. With --check, only say which files
                          would change
  build [file] [-o out]   Compile to bytecode, or to a program of its own
  disasm [file]           Show the bytecode
  lsp                     Tell an editor about mistakes while typing. The editor
                          starts this
  effects [file]          Show which packages use files, the network, databases or
                          environment variables, and how

Options for check:
  --database <url>        Also check the queries for PostgreSQL and MySQL, by asking
                          this server about them. It makes new databases there for
                          this, which are gone afterwards. No query runs

Options for build:
  --native                Make a program that runs without cns, and is much
                          faster. This needs a C compiler, which is Zig on Windows
  --for <system>          With --native: make it for another system, which is
                          linux-x86_64, linux-arm64, macos-arm64, android-arm64 or
                          windows-x86_64. It starts on every Linux since 2018, on
                          macOS from version 11 on, and on Android and Windows from
                          version 10 on. With `web`, make a page that runs the
                          program in a browser. This needs Zig as the C compiler
  --libraries <folder>    With --for, and always on Windows: take the libraries
                          that the program calls from this folder. They have to be
                          for that system, and have names such as libSDL3.so.0,
                          SDL3.dll, or SDL3.js for `web`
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
  --native                Make a program of its own and start it. This needs a C
                          compiler. It is ready sooner than one from
                          `cns build --native`, and not as fast. Of the other
                          options, it knows --memory and --tasks, and on Windows
                          --libraries as for build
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

Options for test:
  --seed <n>              Only try this seed, and show what the tests print
  --seeds <n>             Try the seeds 1 to n for each test, and not 1 to 100, or
                          to 1000 for one with faults
  --database <url>        As for run. This also checks the queries, as for check
  --budget <n>, --memory <mb>
                          As for run

Without a file, this is about the project in the current folder: the one with a
common.toml, which starts at src/main.cns. A project without that file is a
library, which has nothing to run or build.

A project for Godot has the line [godot] in its common.toml. `cns build --native`
makes a library of it, which goes into its folder cns. `cns run --native` does
the same and starts Godot, which gets what comes after `--`.";

/// How a command can fail, which decides the exit code.
enum Failure {
    /// The code has errors, which were already printed.
    Rejected,
    /// The program was stopped while running; already printed.
    Trapped,
    /// The program has chosen this exit code.
    Ended(u8),
    Other(String),
}

impl From<Problem> for Failure {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Mistakes(sources, diags) => reject(&diags, &sources),
            Problem::Other(message) => Failure::Other(message),
        }
    }
}

impl From<String> for Problem {
    fn from(message: String) -> Self {
        Problem::Other(message)
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Other(message)
    }
}

fn main() -> ExitCode {
    match command(&cns_system::arguments()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Rejected) => ExitCode::from(1),
        Err(Failure::Trapped) => ExitCode::from(3),
        Err(Failure::Ended(code)) => ExitCode::from(code),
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
        "new" => {
            let options = Options::parse(rest, &[], &["--godot"])?;
            let is_for_godot = options.has("--godot");
            let folder = options
                .file
                .ok_or("name a folder, as in `cns new my-api`".to_string())?;
            for path in new::make(&folder, is_for_godot)? {
                println!("wrote {}", path.shown());
            }
            let run = match is_for_godot {
                true => "cns run --native",
                false => "cns run",
            };
            match folder.file_name() {
                Some(_) => println!("To start it: cd {} && {run}", folder.shown()),
                None => println!("To start it: {run}"),
            }
            Ok(())
        }
        "run" => {
            let flags = [
                "--budget",
                "--database",
                "--libraries",
                "--memory",
                "--now",
                "--seed",
                "--seeds",
                "--tasks",
            ];
            let own = rest.iter().position(|arg| arg == "--");
            let (rest, args) = match own {
                Some(at) => (&rest[..at], &rest[at + 1..]),
                None => (rest, &[][..]),
            };
            let options = Options::parse(rest, &flags, &["--faults", "--native"]);
            let options = options.map_err(|why| match own.is_none() && why == ONLY_ONE {
                true => format!("{why}; what the program gets comes after `--`"),
                false => why,
            })?;
            if options.has("--native") {
                return run_native(&options, args);
            }
            if options.value("--libraries").is_some() {
                let message = "--libraries is for --native; the VM calls no C";
                return Err(Failure::Other(message.to_string()));
            }
            let (seed, seeds) = options.seeds()?;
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
            let target = options.program(false)?;
            let limits = options.limits(&target)?;
            let module = load(&target)?;
            let simulation = Simulation {
                module: &module,
                entry: module.module().entry,
                limits: &limits,
                args,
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
                    let network = &RealNetwork::new(1);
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
                        args,
                        input: &RealInput::new(network.events()),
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
        "test" => {
            let flags = ["--budget", "--database", "--memory", "--seed", "--seeds"];
            let (options, names) = Options::parse_all(rest, &flags, &[])?;
            test(options, names)
        }
        "fmt" => {
            let options = Options::parse(rest, &[], &["--check"])?;
            let target = options.target()?;
            let files = if target.project.is_some() {
                let (root, _) = Root::of(&target.file)?;
                let (files, problems) = root.all();
                if let Some(problem) = problems.into_iter().next() {
                    return Err(Failure::Other(problem));
                }
                files.into_iter().map(|(_, text)| text).collect()
            } else {
                match read(&target)? {
                    Input::Source(text) => vec![text],
                    Input::Bytecode(_) => {
                        let file = target.file.shown();
                        return Err(Failure::Other(format!("{file} is bytecode, and no text")));
                    }
                }
            };
            formatting::run(files, options.has("--check"))
        }
        "lsp" => {
            // Some editors always add this.
            Options::parse(rest, &[], &["--stdio"])?;
            if io::stdin().is_terminal() {
                let message = "`cns lsp` is for editors, which start it themselves; to look for \
                               mistakes, use `cns check`";
                return Err(Failure::Other(message.to_string()));
            }
            cns_system::checking::only_check().map_err(Failure::Other)?;
            lsp::run(io::BufReader::new(io::stdin()), io::stdout().lock())
        }
        "check" => {
            let options = Options::parse(rest, &["--database"], &[])?;
            cns_system::checking::only_check().map_err(Failure::Other)?;
            let server = options.value("--database").map(TestServer::connect);
            let server = server.transpose()?;
            let target = options.target()?;
            let whole = target.project.is_some();
            let (module, unchecked) = match read(&target)? {
                Input::Bytecode(module) => (module, None),
                Input::Source(text) => {
                    let compiled = compile_anyway(&target, text, whole, Tests::Included)?;
                    let compiled = accepted(compiled, whole, server.as_ref())?;
                    (compiled.module, compiled.unchecked)
                }
            };
            verify(module, &target.file)?;
            println!("no errors");
            if let Some(unchecked) = unchecked {
                println!("{unchecked}");
            }
            Ok(())
        }
        "build" => {
            let limits = ["--memory", "--tasks"];
            let options = Options::parse(
                rest,
                &[&["-o", "--c", "--for", "--libraries"][..], &limits].concat(),
                &["--native"],
            )?;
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
            if options.value("--c").is_some() && (native || options.value("-o").is_some()) {
                let message = "--c only writes C; use it without --native and -o";
                return Err(Failure::Other(message.to_string()));
            }
            let system = options.value("--for");
            if system.is_some() && !native {
                let message = "--for is for --native; bytecode is the same for all systems";
                return Err(Failure::Other(message.to_string()));
            }
            let folder = options.libraries(native, system.is_some())?;
            let system = system.map(systems::named).transpose()?;
            let is_web = system.is_some_and(System::is_web);
            let is_android = system.is_some_and(System::is_android);
            let is_windows = system
                .or_else(systems::usual)
                .is_some_and(System::is_windows);
            let writes_c = options.value("--c").is_some();
            let target = options.program(native || writes_c)?;
            let limits = options.native_limits(&target, system)?;
            if target.is_for_godot && native {
                if options.value("-o").is_some() {
                    let message = "a library for Godot is in the folder `cns` of the project, where Godot finds it; \
                                   leave out -o";
                    return Err(Failure::Other(message.to_string()));
                }
                let files = build_for_godot(&target, limits, system, folder.as_ref())?;
                println!("wrote {}", files.library.shown());
                println!("wrote {}", files.tell()?.shown());
                return Ok(());
            }
            // The program without an extension.
            let whole = match &target.project {
                Some((folder, name)) => folder.join(name),
                None => target.file.with_extension(""),
            };
            let out = match options.value("-o") {
                Some(path) => PathBuf::from(path),
                None if is_web => {
                    let mut folder = whole.clone().into_os_string();
                    folder.push("-web");
                    folder.into()
                }
                None if native && is_windows => whole.with_added_extension("exe"),
                None if native => whole.clone(),
                None => whole.with_added_extension("csbc"),
            };
            if out == target.file {
                return Err(Failure::Other(
                    "the output would overwrite the input".to_string(),
                ));
            }
            if let Some(folder) = options.value("--c") {
                let (program, ..) = to_c(&target, limits, system)?;
                let names = program.libraries.iter().map(|library| library.name.clone());
                let names: BTreeSet<String> = names.collect();
                for path in native::write(Path::new(folder), program)? {
                    println!("wrote {}", path.shown());
                }
                for name in names {
                    println!("it also needs {name}");
                }
                return Ok(());
            }
            if native {
                let (program, sources, app) = to_c(&target, limits, system)?;
                let folder = folder.as_ref();
                if let (Some(system), Some(app), true) = (system, &app, is_android) {
                    let out = match options.value("-o") {
                        Some(_) => out,
                        None => whole.with_added_extension("apk"),
                    };
                    let built = native::build_app(program, &sources, system, app, folder, &out);
                    built.map_err(|trouble| no_program(trouble, &sources))?;
                    println!("wrote {}", out.shown());
                    return Ok(());
                }
                let built = if is_web {
                    let name = whole.file_name().unwrap_or_default().to_string_lossy();
                    native::build_page(program, &sources, app.as_ref(), &name, folder, &out)
                } else {
                    native::build(program, &sources, system, app.as_ref(), folder, &out)
                };
                for path in built.map_err(|trouble| no_program(trouble, &sources))? {
                    println!("wrote {}", path.shown());
                }
                return Ok(());
            }
            let module = load(&target)?;
            std::fs::write(&out, cns_bytecode::encode(module.module()))
                .map_err(|e| format!("cannot write {}: {e}", out.shown()))?;
            println!("wrote {}", out.shown());
            Ok(())
        }
        "disasm" => {
            let options = Options::parse(rest, &[], &[])?;
            // Not verified on purpose: this is how to inspect a broken module.
            let module = read_module(&options.program(false)?)?;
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
                    target.file.shown()
                )));
            };
            // To decide what to allow, one has to know what there is.
            let compiled = compile_anyway(&target, text, whole, Tests::LeftOut)?;
            let mut shown = effects::table(&compiled);
            if whole {
                shown += &effects::unused(&compiled);
            }
            print_all(&shown)?;
            only_allowed(compiled)?;
            Ok(())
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

/// Makes a native program and starts it.
fn run_native(options: &Options, args: &[String]) -> Result<(), Failure> {
    let given = options.values.iter().map(|(name, _)| name.as_str());
    let given = given.chain(options.switches.iter().map(String::as_str));
    let own = ["--native", "--libraries", "--memory", "--tasks"];
    let mut others = given.filter(|name| !own.contains(name));
    if let Some(other) = others.next() {
        return Err(Failure::Other(format!(
            "{other} is for runs in the VM; leave out --native, or {other}"
        )));
    }
    let folder = options.libraries(true, false)?;
    let target = options.program(true)?;
    let limits = options.native_limits(&target, None)?;
    if target.is_for_godot {
        let (project, _) = whole_project(&target)?;
        // Nobody has to wait for the C compiler if the game cannot start after that.
        let godot = Godot::find(project)?;
        let files = build_for_godot(&target, limits, None, folder.as_ref())?;
        files.tell()?;
        return Err(Failure::Other(godot.start(&files, args)));
    }
    if !limits.has_system && !args.is_empty() {
        let message = "a program without a system gets no arguments";
        return Err(Failure::Other(message.to_string()));
    }
    let (program, sources, _) = to_c(&target, limits, None)?;
    let ended = native::run(program, &sources, &target.file, folder.as_ref(), args);
    match ended.map_err(|trouble| no_program(trouble, &sources))? {
        0 => Ok(()),
        code => Err(Failure::Ended(code)),
    }
}

/// The folder and the name of a project for Godot, which is always built as a whole.
fn whole_project(target: &Target) -> Result<&(PathBuf, String), Failure> {
    target.project.as_ref().ok_or_else(|| {
        let file = target.file.shown();
        Failure::Other(format!(
            "{file} is a part of a program for Godot, and cannot be built alone; leave out its name"
        ))
    })
}

/// Makes the library of a project for Godot.
fn build_for_godot(
    target: &Target,
    limits: NativeLimits,
    system: Option<&'static System>,
    others: Option<&Folder>,
) -> Result<Files, Failure> {
    let (project, name) = whole_project(target)?;
    if system.is_some_and(System::is_web) {
        let message = "a game with Godot cannot run in a browser, as its libraries have to be made in another way there";
        return Err(Failure::Other(message.to_string()));
    }
    let (program, sources, _) = to_c(target, limits, system)?;
    let files = Files::of(project, name, system);
    files.make_folder()?;
    let built = native::build_library(program, &sources, system, others, &files.library);
    built.map_err(|trouble| no_program(trouble, &sources))?;
    Ok(files)
}

const ONLY_ONE: &str = "only one file can be given";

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
        let (mut options, files) = Options::parse_all(args, flags, switches)?;
        let mut files = files.into_iter();
        options.file = files.next().map(PathBuf::from);
        match files.next() {
            Some(_) => Err(ONLY_ONE.to_string()),
            None => Ok(options),
        }
    }

    /// The same for a command that decides itself what to do with the arguments that are no
    /// options. They come after the options here, which have no file.
    fn parse_all(
        args: &[String],
        flags: &[&str],
        switches: &[&str],
    ) -> Result<(Options, Vec<String>), String> {
        let mut others = Vec::new();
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
            } else {
                others.push(arg.clone());
            }
        }
        let options = Options {
            file: None,
            switches: given_switches,
            values,
        };
        Ok((options, others))
    }

    /// What a run may use.
    fn limits(&self, target: &Target) -> Result<Limits, String> {
        let budget = self.value("--budget");
        let budget = budget.map(|n| n.parse().map_err(|_| format!("invalid budget `{n}`")));
        Ok(Limits {
            budget: budget.transpose()?,
            max_memory: self.memory(target)?,
            max_tasks: self.tasks()?,
            ..Limits::default()
        })
    }

    /// The values of `--seed` and `--seeds`, of which there can only be one.
    fn seeds(&self) -> Result<(Option<u64>, Option<u64>), String> {
        let seed = self.value("--seed").map(|n| {
            let seed = n.parse::<u64>();
            seed.map_err(|_| format!("invalid seed `{n}`; it is a number from 0 on"))
        });
        let seeds = self.value("--seeds").map(|n| {
            let seeds = n.parse::<u64>().ok().filter(|&n| n > 0);
            seeds.ok_or(format!("invalid number of seeds `{n}`"))
        });
        match (seed.transpose()?, seeds.transpose()?) {
            (Some(_), Some(_)) => {
                Err("--seed runs one seed and --seeds tries many; use one of them".to_string())
            }
            given => Ok(given),
        }
    }

    /// The same for a program of its own, which can be for another system.
    fn native_limits(
        &self,
        target: &Target,
        system: Option<&System>,
    ) -> Result<NativeLimits, String> {
        let is_web = system.is_some_and(System::is_web);
        let memory = self.memory(target)?;
        Ok(NativeLimits {
            // An address in a page has 32 bits.
            memory: if is_web {
                memory.min(u32::MAX as usize)
            } else {
                memory
            },
            tasks: self.tasks()?,
            has_system: target.area.is_none(),
            has_stacks: !is_web,
        })
    }

    /// The folder with libraries for a program of its own.
    fn libraries(&self, is_native: bool, names_system: bool) -> Result<Option<Folder>, String> {
        let folder = self.value("--libraries");
        let is_needed = is_native && (names_system || systems::usual().is_some());
        if folder.is_some() && !is_needed {
            let message = "--libraries is for --for; those of this computer are found without it";
            return Err(message.to_string());
        }
        folder.map(Folder::open).transpose()
    }

    /// How many bytes a program may use.
    fn memory(&self, target: &Target) -> Result<usize, String> {
        let Some(n) = self.value("--memory") else {
            return Ok(target.area.unwrap_or(Limits::default().max_memory));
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
            Some(file) => Ok(Target::file(file.clone())),
            None => project::current(),
        }
    }

    /// The same for commands that need something to run.
    fn program(&self, is_native: bool) -> Result<Target, Problem> {
        let target = self.target()?;
        if target.is_for_godot {
            return match is_native {
                true => Ok(target),
                false => Err(Problem::Other(
                    "this project is for Godot, which starts it as a native program; \
                     use `cns run --native` or `cns build --native`"
                        .to_string(),
                )),
            };
        }
        match target.is_library() {
            true => Err(Problem::Other(format!(
                "there is no {}, so this project is a library; \
                 it can only be checked, with `cns check`",
                target.file.shown()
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

/// Runs tests. `names` can have a file, and a part of the names of the tests that are wanted.
fn test(mut options: Options, mut names: Vec<String>) -> Result<(), Failure> {
    let file = names.iter().position(|name| name.ends_with(".cns"));
    options.file = file.map(|at| names.remove(at).into());
    // A name can end like a file, as in "it reads a.cns".
    let is_file = |name: &String| name.ends_with(".cns") && !name.contains(' ');
    if names.len() > 1 || names.iter().any(is_file) {
        let message = "only one file and one name can be given; if the name has spaces, put it in \
                       quotes, as in `cns test \"nobody pays twice\"`";
        return Err(Failure::Other(message.to_string()));
    }
    let wanted = names.first();
    let seeds = match options.seeds()? {
        (Some(seed), _) => Seeds::Only(seed),
        (None, Some(seeds)) => Seeds::UpTo(seeds),
        (None, None) => Seeds::Usual,
    };
    let server = options.value("--database").map(TestServer::connect);
    let server = server.transpose()?;

    let target = options.target()?;
    let limits = options.limits(&target)?;
    let whole = target.project.is_some();
    let Input::Source(text) = read(&target)? else {
        let file = target.file.shown();
        let message = format!("{file} is bytecode, which has no tests; name a source file");
        return Err(Failure::Other(message));
    };
    let compiled = compile_anyway(&target, text, whole, Tests::Wanted)?;
    let compiled = accepted(compiled, whole, server.as_ref())?;
    let all = compiled.checked.tests.iter();
    let modules = &compiled.source.modules;
    let all = all.filter(|test| whole || modules[test.module].path == compiled.file);
    let mut tests: Vec<Test> = all
        .map(|test| Test {
            module: compiled.source.modules[test.module].path.clone(),
            name: test.name.clone(),
            has_faults: test.has_faults,
            func: FuncIdx(test.func as u16),
        })
        .collect();
    let place = match (&options.file, &target.project) {
        (Some(file), _) => file.shown(),
        (None, Some((_, name))) => format!("the project {name}"),
        (None, None) => "this project".to_string(),
    };
    if tests.is_empty() {
        let message = format!(
            "there are no tests in {place}; write one as in `test \"nobody pays twice\" {{ ... }}`"
        );
        return Err(Failure::Other(message));
    }
    if let Some(wanted) = wanted {
        tests.retain(|test| test.name.contains(wanted.as_str()));
        if tests.is_empty() {
            let message = format!("no test in {place} has `{wanted}` in its name");
            return Err(Failure::Other(message));
        }
    }
    // Which file imports which one says nothing to whoever reads this.
    tests.sort_by(|a, b| a.module.cmp(&b.module));
    let module = &verify(compiled.module, &target.file)?;
    let how = How {
        module,
        limits: &limits,
        seeds,
    };
    testing::run(&tests, how, options.file.as_deref(), server)
}

/// Reads and verifies a program. Freshly compiled code is verified too, so a
/// compiler bug cannot reach the VM.
fn load(target: &Target) -> Result<VerifiedModule, Failure> {
    verify(read_module(target)?, &target.file)
}

fn verify(module: Module, path: &Path) -> Result<VerifiedModule, Failure> {
    cns_bytecode::verify(module)
        .map_err(|e| Failure::Other(format!("{}: invalid bytecode: {e}", path.shown())))
}

fn read_module(target: &Target) -> Result<Module, Failure> {
    match read(target)? {
        Input::Bytecode(module) => Ok(module),
        Input::Source(text) => Ok(compile(target, text)?.module),
    }
}

/// Turns a program into C. Its bytecode is verified as well: that finds mistakes of the
/// compiler that would be in both. Also gives what the program is as an app.
fn to_c(
    target: &Target,
    limits: NativeLimits,
    system: Option<&System>,
) -> Result<(CProgram, Sources, Option<App>), Failure> {
    let Input::Source(text) = read(target)? else {
        return Err(Failure::Other(format!(
            "{} is bytecode; a native program is made from the source",
            target.file.shown()
        )));
    };
    let compiled = compile(target, text)?;
    let sources = &compiled.source.sources;
    let mut diags = effects::not_native(&compiled);
    if system.is_some_and(System::is_web) {
        diags.extend(effects::not_in_browser(&compiled));
    }
    if !diags.is_empty() {
        return Err(reject(&diags, sources));
    }
    if target.is_for_godot && compiled.checked.scripts.is_empty() {
        let message = "there is no script in this project, so Godot would do nothing with it. A struct with the trait \
                       `godot.Script` is one; `cns new --godot island` makes a project with an example";
        return Err(Failure::Other(message.to_string()));
    }
    let code = cns_ir::to_c(&compiled.checked, sources, limits);
    let code = code.map_err(|diags| reject(&diags, sources))?;
    verify(compiled.module, &target.file)?;
    Ok((code, compiled.source.sources, compiled.root.app))
}

fn no_program(trouble: Trouble, sources: &Sources) -> Failure {
    match trouble {
        Trouble::Mistakes(diags) => reject(&diags, sources),
        Trouble::Other(message) => Failure::Other(message),
    }
}

/// What is in the file that a program starts with.
enum Input {
    Source(Text),
    Bytecode(Module),
}

/// A program that does nothing.
fn nothing() -> Text {
    ("(start)".to_string(), "fn main() { }".to_string())
}

/// Reads and decodes a file, judging by its content. For a project that does not start in a file, this gives a
/// program that does nothing.
fn read(target: &Target) -> Result<Input, Problem> {
    if target.project.is_some() && !target.has_start() {
        return Ok(Input::Source(nothing()));
    }
    let path = &target.file;
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.shown()))?;
    if bytes.starts_with(&MAGIC) {
        return cns_bytecode::decode(&bytes)
            .map(Input::Bytecode)
            .map_err(|e| Problem::Other(format!("{}: {e}", path.shown())));
    }
    Ok(Input::Source(project::to_text(bytes, path)?))
}

/// A program without errors, and what became of it.
struct Compiled {
    root: Root,
    /// The path of the module that the command is about.
    file: String,
    source: cns_syntax::Program,
    checked: cns_sema::hir::Program,
    module: Module,
    /// Which queries could not be checked, if anybody has tried.
    unchecked: Option<String>,
}

/// Compiles the program that starts with this text, to run it.
fn compile(target: &Target, text: Text) -> Result<Compiled, Failure> {
    // Nothing imports the scripts, and Godot knows all of them.
    let whole = target.is_for_godot && target.project.is_some();
    let compiled = compile_anyway(target, text, whole, Tests::LeftOut)?;
    Ok(accepted(compiled, whole, None)?)
}

/// Looks for mistakes like `cns check`, with what is open in an editor. Gives all files of the program.
fn check(target: &Target, open: &Rc<Open>) -> Result<Sources, Problem> {
    let file = whole(&target.file).ok();
    let file = file.filter(|_| target.has_start());
    let text = match file.and_then(|file| open.get(&file)) {
        Some(text) => (target.file.shown(), text.clone()),
        None => match read(target)? {
            Input::Source(text) => text,
            Input::Bytecode(_) => {
                let file = target.file.shown();
                return Err(Problem::Other(format!("{file} is bytecode, and no text")));
            }
        },
    };
    let whole = target.project.is_some();
    let compiled = compile_with(target, text, whole, Tests::Included, open)?;
    Ok(accepted(compiled, whole, None)?.source.sources)
}

/// Rejects a program if one of its packages does what it may not.
fn only_allowed(compiled: Compiled) -> Result<Compiled, Problem> {
    let diags = effects::not_allowed(&compiled);
    match diags.is_empty() {
        true => Ok(compiled),
        false => Err(Problem::Mistakes(compiled.source.sources, diags)),
    }
}

/// Rejects a program that cannot be used: one of its packages does what it may not, or a query is wrong.
/// `whole` is true if this is about all files of a project.
/// With a server, this also counts for queries for PostgreSQL and MySQL.
fn accepted(
    compiled: Compiled,
    whole: bool,
    server: Option<&Rc<TestServer>>,
) -> Result<Compiled, Problem> {
    let mut diags = effects::not_allowed(&compiled);
    diags.extend(effects::without_system(&compiled));
    diags.extend(effects::not_in_godot(&compiled));
    let queries = queries::check(&compiled, whole, server)?;
    diags.extend(queries.mistakes);
    match diags.is_empty() {
        true => Ok(Compiled {
            unchecked: queries.unchecked,
            ..compiled
        }),
        false => Err(Problem::Mistakes(compiled.source.sources, diags)),
    }
}

/// The same whatever its packages do. `whole` includes the files of the project that nothing
/// imports.
fn compile_anyway(
    target: &Target,
    text: Text,
    whole: bool,
    tests: Tests,
) -> Result<Compiled, Problem> {
    compile_with(target, text, whole, tests, &Rc::default())
}

fn compile_with(
    target: &Target,
    text: Text,
    whole: bool,
    tests: Tests,
    open: &Rc<Open>,
) -> Result<Compiled, Problem> {
    let (root, file) = Root::with(&target.file, open)?;
    let (mut others, problems) = match whole {
        true => root.all(),
        false => (Vec::new(), Vec::new()),
    };
    let (name, start) = match target.has_start() {
        true => (file.as_str(), text),
        // No import can lead to a module without a name.
        false if target.project.is_some() => ("", text),
        // This is one file of a program for Godot.
        false => {
            others.push((file.clone(), text));
            ("", nothing())
        }
    };
    let purpose = Purpose {
        tests,
        is_for_godot: target.is_for_godot,
    };
    let packages = &root.packages;
    let (source, diags) =
        cns_syntax::load_with(purpose, name, start, others, packages, &mut |wanted| {
            root.find(wanted)
        });
    let compiled = match diags.is_empty() {
        true => cns_sema::check(&source).and_then(|checked| {
            let module = cns_ir::compile(&checked, &source.sources)?;
            Ok((checked, module))
        }),
        false => Err(diags),
    };
    let (checked, module) = match compiled {
        Ok(compiled) => compiled,
        Err(diags) => return Err(Problem::Mistakes(source.sources, diags)),
    };
    // Had it been imported, the error would be there.
    match problems.into_iter().next() {
        Some(problem) => Err(Problem::Other(problem)),
        None => Ok(Compiled {
            root,
            file,
            source,
            checked,
            module,
            unchecked: None,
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
    #[cfg(windows)]
    let color = color && cns_windows::shows_colors();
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

/// Shows why a program was stopped, or its own error, if there is one.
fn show_result(result: Result<Exit, Trap>) -> Result<(), Failure> {
    match result {
        Ok(exit) => {
            let (code, line) = exit.parts();
            line.iter().for_each(|line| say(line));
            match code {
                0 => Ok(()),
                _ => Err(Failure::Ended(code)),
            }
        }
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
