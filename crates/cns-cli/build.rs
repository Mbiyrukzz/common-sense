//! Builds the library that is linked into native programs, which `cns` has inside of it. So
//! there is nothing else to install, and the two always fit together.
//!
//! Cargo cannot do this for a normal dependency: it would give no path to a static library.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use cns_library::{OWN_LIBRARY, run};

fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for place in cns_library::places(&root) {
        println!("cargo::rerun-if-changed={}", place.display());
    }
    // The libraries for other systems have to be from the same.
    let made_from = cns_library::made_from(&root).unwrap();
    println!("cargo::rustc-env=CNS_MADE_FROM={made_from}");

    if env::var("CARGO_CFG_WINDOWS").is_ok() {
        for_windows(&out);
        return;
    }

    let system = env::var("TARGET").unwrap();
    let is_other = system != env::var("HOST").unwrap();
    // For another system than this one, the C compiler is named as for all packages with C in them.
    let named = format!("CC_{}", system.replace('-', "_"));
    println!("cargo::rerun-if-env-changed=CC");
    println!("cargo::rerun-if-env-changed={named}");
    let compiler = is_other.then(|| env::var_os(named)).flatten();
    let compiler = compiler.or_else(|| env::var_os("CC"));

    let cargo = env::var_os("CARGO").unwrap();
    let target = is_other.then_some(system.as_str());
    let (mut command, library) = cns_library::compile(&root, &cargo, &out.join("runtime"), target);
    // Clippy is only for the build around this one.
    command
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env_remove("CLIPPY_ARGS");
    run(command).unwrap();

    let small = out.join("cns_runtime.o");
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "linux" {
        let compiler = compiler.unwrap_or("cc".into());
        shrink(&root, &library, &small, &compiler);
    } else {
        fs::copy(library, small).unwrap();
    }
}

/// This one is the same as for `--for windows-x86_64`, and is packed already. `cns` also needs more room for calls inside of each other
/// than programs usually have there, as much as on Linux.
fn for_windows(out: &Path) {
    println!("cargo::rerun-if-env-changed={OWN_LIBRARY}");
    let library = env::var_os(OWN_LIBRARY);
    let library = library.expect("`cns` for Windows is made by release/windows.sh");
    println!("cargo::rerun-if-changed={}", library.display());
    fs::copy(library, out.join("cns_runtime.o")).unwrap();
    println!("cargo::rustc-link-arg=-Wl,--stack,8388608");
}

/// Leaves out everything that the functions for C do not need, which is half of it. What a program
/// does not need is left out when that is linked. So parts with the same name stay apart, as one
/// that is needed would keep all others: every program with HTTP would contain SQLite.
fn shrink(root: &Path, library: &Path, small: &Path, compiler: &OsStr) {
    let sources = cns_library::sources(root).unwrap().into_iter();
    let folder = root.join("crates/cns-runtime/src");
    let sources =
        sources.filter(|path| path.starts_with(&folder) && path.extension() == Some("rs".as_ref()));
    let source: String = sources
        .map(|path| fs::read_to_string(path).unwrap())
        .collect();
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
    run(linker).unwrap();
}
