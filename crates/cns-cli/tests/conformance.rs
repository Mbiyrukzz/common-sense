//! Runs every program in `tests/conformance` through the `cns` binary.
//!
//! Expectations are comments in the programs themselves, so any
//! implementation of the language can use the same files:
//! - `// expect: text`       the next line of output
//! - `// expect-error: CODE` compile errors on this line (space-separated)
//! - `// expect-trap: CODE`  the program is stopped on this line
//! - `// options: ...`        options for `cns run`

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

/// The `(line, code)` of each error report.
fn reported_errors(stderr: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut code = None;
    for line in stderr.lines() {
        if let Some(rest) = line.strip_prefix('[') {
            code = rest.split(']').next().map(str::to_string);
        } else if line.contains("─[")
            && let Some(code) = code.take()
        {
            let at = line.rsplit(':').nth(1).and_then(|n| n.trim().parse().ok());
            found.push((at.expect("a line number"), code));
        }
    }
    found
}

fn check(path: &Path, scratch: &Path) -> Result<(), String> {
    let source = std::fs::read_to_string(path).unwrap();
    let errors: Vec<(usize, String)> = expectations(&source, "expect-error")
        .into_iter()
        .flat_map(|(line, codes)| codes.split(' ').map(move |c| (line, c.to_string())))
        .collect();

    if !errors.is_empty() {
        let output = cns(&["check".as_ref(), path]);
        let stderr = text(&output.stderr);
        let found = reported_errors(&stderr);
        if stderr.contains("├─[") {
            return Err(format!("an error is shown in several pieces:\n{stderr}"));
        }
        if output.status.code() != Some(1) || found != errors {
            return Err(format!("expected {errors:?}\nfound {found:?}\n{stderr}"));
        }
        return Ok(());
    }

    let stdout: String = expectations(&source, "expect")
        .iter()
        .map(|(_, line)| format!("{line}\n"))
        .collect();
    let trap = expectations(&source, "expect-trap").pop();

    // Run from source, and again from a bytecode file.
    let bytecode = scratch.join(path.with_extension("csbc").file_name().unwrap());
    let built = cns(&["build".as_ref(), path, "-o".as_ref(), &bytecode]);
    if !built.status.success() {
        return Err(format!("does not build:\n{}", text(&built.stderr)));
    }
    for file in [path, &bytecode] {
        let mut args: Vec<&Path> = vec!["run".as_ref(), file];
        for (_, options) in expectations(&source, "options") {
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
        if let Some((line, code)) = trap {
            let innermost = stderr.lines().nth(1).unwrap_or_default();
            if !stderr.starts_with(&format!("[{code}]"))
                || !innermost.contains(&format!(":{line}:"))
            {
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
        .filter(|path| path.extension().is_some_and(|ext| ext == "cns"))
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
