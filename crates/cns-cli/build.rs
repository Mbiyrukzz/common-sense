//! Builds the library that is linked into native programs, which `cns` has inside of it. So
//! there is nothing else to install, and the two always fit together.
//!
//! Cargo cannot do this for a normal dependency: it would give no path to a static library.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

fn main() {
    let crates = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["cns-runtime", "cns-system", "cns-vm", "cns-bytecode"] {
        let folder = crates.join(name);
        println!("cargo::rerun-if-changed={}", folder.join("src").display());
        let manifest = folder.join("Cargo.toml");
        println!("cargo::rerun-if-changed={}", manifest.display());
    }
    let system = env::var("TARGET").unwrap();
    let is_other = system != env::var("HOST").unwrap();
    // For another system than this one, the C compiler is named as for all packages with C in them.
    let named = format!("CC_{}", system.replace('-', "_"));
    println!("cargo::rerun-if-env-changed=CC");
    println!("cargo::rerun-if-env-changed={named}");
    let compiler = is_other.then(|| env::var_os(named)).flatten();
    let compiler = compiler.or_else(|| env::var_os("CC"));

    // Always optimized, as programs are too. A folder of its own, because Cargo has locked
    // the usual one.
    let target = out.join("runtime");
    let mut cargo = Command::new(env::var_os("CARGO").unwrap());
    cargo
        .args(["build", "--release", "--quiet", "--package", "cns-runtime"])
        // An error in a request ends the calls of its task like a panic. The rest of `cns` does
        // not need that, see `Cargo.toml`.
        .args(["--config", "profile.release.panic=\"unwind\""])
        .arg("--manifest-path")
        .arg(crates.join("cns-runtime/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        // Clippy is only for the build around this one.
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env_remove("CLIPPY_ARGS");
    let mut made = target;
    if is_other {
        cargo.args(["--target", &system]);
        made.push(&system);
    }
    run(cargo);

    let library = made.join("release/libcns_runtime.a");
    let sources = fs::read_dir(crates.join("cns-runtime/src")).unwrap();
    let sources = sources.map(|entry| entry.unwrap().path());
    let mut sources: Vec<PathBuf> = sources
        .filter(|path| path.extension() == Some("rs".as_ref()))
        .collect();
    sources.sort();
    let small = out.join("cns_runtime.o");
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "linux" {
        let compiler = compiler.unwrap_or("cc".into());
        shrink(&sources, &library, &small, &compiler);
    } else {
        fs::copy(library, small).unwrap();
    }
}

/// Leaves out everything that the functions for C do not need, which is half of it. What a program
/// does not need is left out when that is linked. So parts with the same name stay apart, as one
/// that is needed would keep all others: every program with HTTP would contain SQLite.
fn shrink(sources: &[PathBuf], library: &Path, small: &Path, compiler: &OsStr) {
    let read = |path: &PathBuf| fs::read_to_string(path).unwrap();
    let source: String = sources.iter().map(read).collect();
    // Some of them are what the library needs from C, and stay missing.
    let functions = source.split("fn cns_").skip(1);
    let functions = functions.map(|rest| rest.split('(').next().unwrap());
    let mut linker = Command::new(compiler);
    linker.args([
        "-r",
        "-nostdlib",
        "-Wl,--gc-sections,--strip-debug,--unique",
    ]);
    for function in functions {
        linker.arg(format!("-Wl,-u,cns_{function}"));
    }
    linker.arg("-o").arg(small).arg(library);
    run(linker);
}

fn run(mut command: Command) {
    let status = command.status();
    let status = status.unwrap_or_else(|error| panic!("cannot start {command:?}: {error}"));
    assert!(status.success(), "{command:?} failed");
}
