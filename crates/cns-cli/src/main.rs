//! The `cns` command.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ariadne::{Color, Config, IndexType, Label, Report, ReportKind, Source};
use cns_bytecode::{MAGIC, Module, VerifiedModule};
use cns_syntax::Diagnostic;
use cns_vm::{Limits, Trap, TrapKind};

const USAGE: &str = "\
Common Sense

Usage: cns <command> [file]

Commands:
  run [file]              Run a program (.cns source or .csbc bytecode)
  check [file]            Look for errors without running
  build [file] [-o out]   Compile to bytecode
  disasm [file]           Show the bytecode

Options for run:
  --budget <n>            Stop after n calls and loop iterations
  --memory <mb>           Stop when strings, lists and maps need more than this
                          many megabytes (default 1024)

The file defaults to src/main.cns.";

const MAX_SOURCE_BYTES: usize = 64 << 20;

/// How a command can fail, which decides the exit code.
enum Failure {
    /// The code has errors, which were already printed.
    Rejected,
    /// The program was stopped while running; already printed.
    Trapped,
    Other(String),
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
            let options = Options::parse(rest, &["--budget", "--memory"])?;
            let mut limits = Limits::default();
            if let Some(n) = options.value("--budget") {
                let budget = n.parse().map_err(|_| format!("invalid budget `{n}`"))?;
                limits.budget = Some(budget);
            }
            if let Some(n) = options.value("--memory") {
                let bytes = n.parse().ok().and_then(|n: usize| n.checked_mul(1 << 20));
                limits.max_memory = bytes.ok_or(format!("invalid memory size `{n}`"))?;
            }
            run(&load(&options.file)?, &limits)
        }
        "check" => {
            let options = Options::parse(rest, &[])?;
            load(&options.file)?;
            println!("no errors");
            Ok(())
        }
        "build" => {
            let options = Options::parse(rest, &["-o"])?;
            let out = match options.value("-o") {
                Some(path) => PathBuf::from(path),
                None => options.file.with_extension("csbc"),
            };
            if out == options.file {
                return Err(Failure::Other(
                    "the output would overwrite the input".to_string(),
                ));
            }
            let module = load(&options.file)?;
            std::fs::write(&out, cns_bytecode::encode(module.module()))
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {}", out.display());
            Ok(())
        }
        "disasm" => {
            let options = Options::parse(rest, &[])?;
            // Not verified on purpose: this is how to inspect a broken module.
            let module = read_module(&options.file)?;
            print_all(&cns_bytecode::disassemble(&module))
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
    file: PathBuf,
    /// The flags that were given, with their values.
    values: Vec<(String, String)>,
}

impl Options {
    fn parse(args: &[String], flags: &[&str]) -> Result<Options, String> {
        let mut file = None;
        let mut values = Vec::new();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if flags.contains(&arg.as_str()) {
                let given = args.next().ok_or(format!("{arg} needs a value"))?;
                values.push((arg.clone(), given.clone()));
            } else if arg.starts_with('-') {
                return Err(format!("unknown option `{arg}`"));
            } else if file.replace(PathBuf::from(arg)).is_some() {
                return Err("only one file can be given".to_string());
            }
        }
        Ok(Options {
            file: file.unwrap_or_else(|| PathBuf::from("src/main.cns")),
            values,
        })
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
fn load(path: &Path) -> Result<VerifiedModule, Failure> {
    let module = read_module(path)?;
    cns_bytecode::verify(module)
        .map_err(|e| Failure::Other(format!("{}: invalid bytecode: {e}", path.display())))
}

/// Compiles a source file or decodes a bytecode file, judging by its content.
fn read_module(path: &Path) -> Result<Module, Failure> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if bytes.starts_with(&MAGIC) {
        return cns_bytecode::decode(&bytes)
            .map_err(|e| Failure::Other(format!("{}: {e}", path.display())));
    }
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(Failure::Other(format!("{} is too large", path.display())));
    }
    let source = String::from_utf8(bytes)
        .map_err(|_| format!("{} is not valid UTF-8 text", path.display()))?;
    let name = path.display().to_string();
    compile(&source, &name).map_err(|diags| {
        for diag in &diags {
            show(diag, &source, &name);
        }
        let plural = if diags.len() == 1 { "" } else { "s" };
        eprintln!("{} error{plural}", diags.len());
        Failure::Rejected
    })
}

fn compile(source: &str, name: &str) -> Result<Module, Vec<Diagnostic>> {
    let (tree, diags) = cns_syntax::parse(source);
    if !diags.is_empty() {
        return Err(diags);
    }
    let program = cns_sema::check(&tree)?;
    cns_ir::compile(&program, source, name)
}

fn show(diag: &Diagnostic, source: &str, name: &str) {
    let color = io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let span = |s: cns_syntax::Span| (name, s.start as usize..s.end as usize);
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
    labels.sort_by_key(|(at, ..)| at.start);
    for (at, text, color) in labels {
        report = report.with_label(Label::new(span(at)).with_message(text).with_color(color));
    }
    if let Some(help) = &diag.help {
        report = report.with_help(help);
    }
    // There is nowhere left to report a failure to write to stderr.
    let _ = report.finish().eprint((name, Source::from(source)));
}

fn run(module: &VerifiedModule, limits: &Limits) -> Result<(), Failure> {
    // Stdout is line-buffered, so output appears as the program produces it.
    match cns_vm::run(module, limits, &mut io::stdout().lock()) {
        Ok(()) => Ok(()),
        // The reader went away, as in `cns run x.cns | head`. Not an error.
        Err(Trap {
            kind: TrapKind::Output(e),
            ..
        }) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(trap) => {
            show_trap(&trap, &module.module().source_name);
            Err(Failure::Trapped)
        }
    }
}

/// How many calls to show at each end of a long trace.
const TRACE_ENDS: usize = 5;

fn show_trap(trap: &Trap, source_name: &str) {
    eprintln!("[{}] Stopped: {}", trap.kind.code(), trap.kind);
    let hidden = trap.trace.len().saturating_sub(2 * TRACE_ENDS);
    for (i, at) in trap.trace.iter().enumerate() {
        if hidden > 0 && i == TRACE_ENDS {
            eprintln!("  ... {hidden} more calls ...");
        }
        if hidden > 0 && (TRACE_ENDS..TRACE_ENDS + hidden).contains(&i) {
            continue;
        }
        match at.pos {
            Some(pos) => eprintln!("  in {} ({source_name}:{}:{})", at.func, pos.line, pos.col),
            None => eprintln!("  in {}", at.func),
        }
    }
}

fn print_all(text: &str) -> Result<(), Failure> {
    match io::stdout().lock().write_all(text.as_bytes()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            Err(Failure::Other(format!("cannot write output: {e}")))
        }
        _ => Ok(()),
    }
}
