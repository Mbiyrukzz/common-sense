//! Makes native programs: writes the C, and lets the C compiler of this computer do the rest.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use crate::databases::TemporaryFolder;

/// The C that every program starts with.
const HEADER: &str = include_str!("../../cns-runtime/src/cns.h");

/// The functions that are in Rust, as an object file or a library.
const RUNTIME: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/cns_runtime.o"));

/// What the C compiler has to know. With `-g1`, a debugger shows the lines of the source. Without
/// the last three, the compiler could assume that something never happens which does, or calculate
/// with more digits than a Float has.
const OPTIONS: &[&str] = &[
    "-std=gnu11",
    "-O2",
    "-g1",
    "-w",
    "-fwrapv",
    "-fno-strict-aliasing",
    "-ffp-contract=off",
];

/// Writes the C into a folder, and returns the paths of the files.
pub fn write(folder: &Path, name: &str, code: &str) -> Result<Vec<PathBuf>, String> {
    let cannot = |path: &Path, error| format!("cannot write {}: {error}", path.display());
    fs::create_dir_all(folder).map_err(|error| cannot(folder, error))?;
    let files = [
        (format!("{name}.c"), code.as_bytes()),
        ("cns.h".to_string(), HEADER.as_bytes()),
        ("cns_runtime.o".to_string(), RUNTIME),
    ];
    let mut paths = Vec::new();
    for (name, content) in files {
        let path = folder.join(name);
        fs::write(&path, content).map_err(|error| cannot(&path, error))?;
        paths.push(path);
    }
    Ok(paths)
}

/// Compiles the C into a program at `out`.
pub fn build(code: &str, out: &Path) -> Result<(), String> {
    if out.is_dir() {
        return Err(format!(
            "{} is a folder; name another file with -o",
            out.display()
        ));
    }
    let temporary = TemporaryFolder::new(false);
    let folder = temporary.new_path();
    let folder = folder.map_err(|error| format!("cannot make a temporary folder: {error}"))?;
    write(&folder, "program", code)?;

    let named = env::var("CC").unwrap_or_default();
    let mut words = named.split_whitespace();
    let compiler = words.next().unwrap_or("cc");
    let output = Command::new(compiler)
        .args(words)
        .args(OPTIONS)
        // The folder is another one each time, and should not show in the program.
        .arg(format!("-fdebug-prefix-map={}=cns", folder.display()))
        .arg(folder.join("program.c"))
        .arg(folder.join("cns_runtime.o"))
        .arg("-o")
        .arg(out)
        .arg("-lm")
        .output();
    let output = output.map_err(|error| match error.kind() {
        ErrorKind::NotFound => format!(
            "native programs need a C compiler, and there is no `{compiler}`. Install one, as with \
             `sudo dnf install gcc` or `sudo apt install gcc`, or name one in the variable CC"
        ),
        _ => format!("cannot start `{compiler}`: {error}"),
    })?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(format!("`{compiler}` failed:\n{}", said.trim_end()))
}
