//! Starts programs that use the real clock, network and files.
//!
//! The files `native_*.rs` that include another one have the same tests as that, but with native
//! programs. The only difference is here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};

/// Where these tests put what they need. No two files of tests have the same place, as they can run
/// at the same time.
pub fn place() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(env!("CARGO_CRATE_NAME"))
}

fn are_native() -> bool {
    env!("CARGO_CRATE_NAME").starts_with("native_")
}

/// `cns` with these arguments, in a folder. In tests for native programs, `run` gives such a program
/// instead, made from the same source with the same options. Only the VM has simulated runs and a
/// budget.
pub fn cns(dir: &Path, args: &[&str]) -> Command {
    const ONLY_VM: [&str; 4] = ["--seed", "--seeds", "--now", "--budget"];
    let mut command = match args {
        ["run", args @ ..] if are_native() && !args.iter().any(|arg| ONLY_VM.contains(arg)) => {
            Command::new(native(dir, args))
        }
        _ => {
            let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
            command.args(args);
            command
        }
    };
    command.current_dir(dir);
    command
}

/// Makes the program in a folder if it is a native one. For tests that measure how long it runs.
pub fn prepare(dir: &Path) {
    cns(dir, &["run", "main.cns"]);
}

/// Makes a native program next to the folder, unless it is there already.
fn native(dir: &Path, args: &[&str]) -> PathBuf {
    /// What each program was made from.
    static MADE: LazyLock<Mutex<HashMap<PathBuf, Vec<String>>>> = LazyLock::new(Mutex::default);
    let files = std::fs::read_dir(dir).unwrap();
    let files = files.map(|file| file.unwrap().path());
    let mut files: Vec<PathBuf> = files
        .filter(|file| file.extension().is_some_and(|extension| extension == "cns"))
        .collect();
    files.sort();
    let mut from: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    from.extend(
        files
            .iter()
            .map(|file| std::fs::read_to_string(file).unwrap()),
    );

    let made = dir.with_extension("native");
    if MADE.lock().unwrap().get(&made) == Some(&from) {
        return made;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_cns"))
        .args(["build", "--native", "-o"])
        .arg(&made)
        .args(args)
        .current_dir(dir)
        .env("XDG_CACHE_HOME", place().join("cache"))
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}: {report}", dir.display());
    MADE.lock().unwrap().insert(made.clone(), from);
    made
}
