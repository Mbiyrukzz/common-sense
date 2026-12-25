//! Builds the library that is linked into native programs, which `cns` has inside of it. So
//! there is nothing else to install, and the two always fit together.
//!
//! Cargo cannot do this for a normal dependency: it would give no path to a static library.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

fn main() {
    let crates = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["cns-runtime", "cns-vm", "cns-bytecode"] {
        let folder = crates.join(name);
        println!("cargo::rerun-if-changed={}", folder.join("src").display());
        let manifest = folder.join("Cargo.toml");
        println!("cargo::rerun-if-changed={}", manifest.display());
    }
    println!("cargo::rerun-if-env-changed=CC");

    // Always optimized, as programs are too. A folder of its own, because Cargo has locked
    // the usual one.
    let target = out.join("runtime");
    let mut cargo = Command::new(env::var_os("CARGO").unwrap());
    cargo
        .args(["build", "--release", "--quiet", "--package", "cns-runtime"])
        .arg("--manifest-path")
        .arg(crates.join("cns-runtime/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        // Clippy is only for the build around this one.
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env_remove("CLIPPY_ARGS");
    run(cargo);

    let library = target.join("release/libcns_runtime.a");
    let small = out.join("cns_runtime.o");
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "linux" {
        shrink(&crates.join("cns-runtime/src/lib.rs"), &library, &small);
    } else {
        fs::copy(library, small).unwrap();
    }
}

/// Leaves out everything that the functions for C do not need. That is most of it: the library
/// is 24 MB, and this is less than 1.
fn shrink(source: &Path, library: &Path, small: &Path) {
    let source = fs::read_to_string(source).unwrap();
    let functions = source.split("extern \"C\" fn cns_").skip(1);
    let functions = functions.map(|rest| rest.split('(').next().unwrap());
    let mut linker = Command::new(env::var_os("CC").unwrap_or("cc".into()));
    linker.args(["-r", "-nostdlib", "-Wl,--gc-sections,--strip-debug"]);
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
