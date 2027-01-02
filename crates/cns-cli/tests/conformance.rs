//! Runs every program in `tests/conformance` through the `cns` binary.
//!
//! Expectations are comments in the programs themselves, so any
//! implementation of the language can use the same files:
//! - `// expect: text`       the next line of output
//! - `// expect-error: CODE` compile errors on this line (space-separated)
//! - `// expect-trap: CODE`  the program is stopped on this line
//! - `// options: ...`        options for `cns run`
//!
//! A program with several files is a folder. It starts at `main.cns` or
//! `src/main.cns`, and every file in it can have expectations.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn cns(args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cns"))
        .args(args)
        .output()
        .expect("cns should start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("output should be UTF-8")
}

/// `(line number, rest of the comment)` for each comment starting with `tag`.
fn expectations<'s>(source: &'s str, tag: &str) -> Vec<(usize, &'s str)> {
    let tag = format!("// {tag}:");
    source
        .lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let (_, value) = line.split_once(&tag)?;
            Some((i + 1, value.trim()))
        })
        .collect()
}

/// A line in one of the files of a program.
type At = (PathBuf, usize);

/// The place and code of each error report. All pieces of code that a report
/// shows from one file have to be together.
fn reported_errors(stderr: &str) -> Result<Vec<(At, String)>, String> {
    let mut found: Vec<(At, String)> = Vec::new();
    let mut code = None;
    let mut shown: Vec<PathBuf> = Vec::new();
    for line in stderr.lines() {
        if let Some(rest) = line.strip_prefix('[') {
            code = rest.split(']').next().map(str::to_string);
            shown.clear();
        } else if let Some((_, place)) = line.split_once("─[ ") {
            let mut parts = place.rsplitn(3, ':').skip(1);
            let at = parts.next().and_then(|n| n.parse().ok());
            let file = PathBuf::from(parts.next().expect("a file name"));
            if shown.contains(&file) {
                return Err(format!("an error is shown in several pieces:\n{stderr}"));
            }
            shown.push(file.clone());
            if let Some(code) = code.take() {
                found.push(((file, at.expect("a line number")), code));
            }
        }
    }
    Ok(found)
}

/// The source files of a program, given the one it starts at.
fn files(main: &Path, folder: Option<&Path>) -> Vec<(PathBuf, String)> {
    let mut paths = Vec::new();
    let mut folders: Vec<PathBuf> = folder.into_iter().map(Path::to_path_buf).collect();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "cns") && path != main {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths.insert(0, main.to_path_buf());
    let read = |path: PathBuf| (path.clone(), std::fs::read_to_string(path).unwrap());
    paths.into_iter().map(read).collect()
}

fn check(program: &Path, scratch: &Path) -> Result<(), String> {
    let folder = program.is_dir().then_some(program);
    let starts = [program.join("src/main.cns"), program.join("main.cns")];
    let main = match folder {
        Some(_) => starts.iter().find(|main| main.is_file()).unwrap(),
        None => program,
    };
    let files = files(main, folder);
    let mut errors: Vec<(At, String)> = Vec::new();
    let mut traps: Vec<(At, &str)> = Vec::new();
    for (path, source) in &files {
        for (line, codes) in expectations(source, "expect-error") {
            let codes = codes.split(' ');
            errors.extend(codes.map(|code| ((path.clone(), line), code.to_string())));
        }
        let expected = expectations(source, "expect-trap").into_iter();
        traps.extend(expected.map(|(line, code)| ((path.clone(), line), code)));
    }
    let path = main;
    let source = &files[0].1;

    if !errors.is_empty() {
        let output = cns(&["check".as_ref(), path]);
        let stderr = text(&output.stderr);
        let mut found = reported_errors(&stderr)?;
        // The files are not reported in alphabetical order.
        errors.sort_by_key(|(at, _)| at.clone());
        found.sort_by_key(|(at, _)| at.clone());
        if output.status.code() != Some(1) || found != errors {
            return Err(format!("expected {errors:?}\nfound {found:?}\n{stderr}"));
        }
        return Ok(());
    }

    let stdout: String = expectations(source, "expect")
        .iter()
        .map(|(_, line)| format!("{line}\n"))
        .collect();
    let trap = traps.pop();

    // Run from source, and again from a bytecode file.
    let bytecode = scratch.join(program.with_extension("csbc").file_name().unwrap());
    let built = cns(&["build".as_ref(), path, "-o".as_ref(), &bytecode]);
    if !built.status.success() {
        return Err(format!("does not build:\n{}", text(&built.stderr)));
    }
    for file in [path, &bytecode] {
        let mut args: Vec<&Path> = vec!["run".as_ref(), file];
        for (_, options) in expectations(source, "options") {
            args.extend(options.split(' ').map(Path::new));
        }
        let output = cns(&args);
        let stderr = text(&output.stderr);
        let expected_exit = if trap.is_some() { 3 } else { 0 };
        if output.status.code() != Some(expected_exit) {
            return Err(format!("exit {:?}\n{stderr}", output.status.code()));
        }
        if text(&output.stdout) != stdout {
            return Err(format!(
                "expected output:\n{stdout}\nactual output:\n{}",
                text(&output.stdout)
            ));
        }
        if let Some(((file, line), code)) = &trap {
            let innermost = stderr.lines().nth(1).unwrap_or_default();
            let mut place = format!("({}:{line}:", file.display());
            if cfg!(windows) {
                // `cns` shows all paths with `/`.
                place = place.replace('\\', "/");
            }
            if !stderr.starts_with(&format!("[{code}]")) || !innermost.contains(&place) {
                return Err(format!("expected {code} on line {line}, got:\n{stderr}"));
            }
        }
    }
    Ok(())
}

#[test]
fn conformance() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir() || path.extension().is_some_and(|ext| ext == "cns"))
        .collect();
    files.sort();
    assert!(!files.is_empty());

    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let run = |files: &[PathBuf]| -> Vec<String> {
        files
            .iter()
            .filter_map(|path| {
                let error = check(path, scratch).err()?;
                Some(format!("== {}\n{error}", path.display()))
            })
            .collect()
    };
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    let failures: Vec<String> = std::thread::scope(|scope| {
        let threads: Vec<_> = files
            .chunks(files.len().div_ceil(workers))
            .map(|chunk| scope.spawn(|| run(chunk)))
            .collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect()
    });
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    println!("{} programs passed", files.len());
}
