//! The library that is linked into native programs, which is `cns-runtime`: for which systems there is one, and how it
//! is made.
//!
//! `cns` has the one for its own system inside, from its build script. Those for others are files next to it, from
//! `release/system.sh`. Both of them, and `cns` itself, have to know the same about these files, so it is all here.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

/// A system that programs can be made for.
#[derive(Debug, PartialEq)]
pub struct System {
    /// What comes after `--for`. The downloads of `cns` have the same names.
    pub name: &'static str,
    /// What Rust calls it.
    pub rust: &'static str,
    /// What Zig calls it. It also says the version that every program needs at least: of the C library for Linux, of macOS, of Windows,
    /// and the number that Android has for its own.
    pub zig: &'static str,
}

/// The page of a browser, which programs run in with WebAssembly. Zig only has a C library for that together with a system called
/// WASI. A browser has none, so no program may use anything of that.
pub const WEB: System = System {
    name: "web",
    rust: "wasm32-unknown-unknown",
    zig: "wasm32-wasi",
};

/// All that `--for` knows. Version 2.28 of the C library is from August 2018, and macOS 11 is the first one for processors
/// by Apple, from November 2020. Android calls its version 10 number 29, which is from September 2019. Windows 10 is from July 2015.
pub const SYSTEMS: [System; 6] = [
    System {
        name: "linux-x86_64",
        rust: "x86_64-unknown-linux-gnu",
        zig: "x86_64-linux-gnu.2.28",
    },
    System {
        name: "linux-arm64",
        rust: "aarch64-unknown-linux-gnu",
        zig: "aarch64-linux-gnu.2.28",
    },
    System {
        name: "macos-arm64",
        rust: "aarch64-apple-darwin",
        zig: "aarch64-macos.11.0",
    },
    System {
        name: "android-arm64",
        rust: "aarch64-linux-android",
        zig: "aarch64-linux-android.29",
    },
    System {
        name: "windows-x86_64",
        // This one ends calls after an error with the library by LLVM, as Zig does. The one without `llvm` needs that of GCC.
        rust: "x86_64-pc-windows-gnullvm",
        zig: "x86_64-windows.win10-gnu",
    },
    WEB,
];

/// With which version of Zig all of this was tried.
pub const ZIG: &str = "0.17.1";

/// Without this, Zig uses all that the processor of this computer can do, and a program would not start on an older one.
pub const EVERY_PROCESSOR: &str = "-mcpu=baseline";

/// The folder next to the libraries with what Zig does not have for Android: the headers of its C library, and what every program is
/// put together with. All of it is by Google, and `release/android.py` loads it.
pub const ANDROID: &str = "android";

/// The first version of WebAssembly, which all browsers know. Both compilers call it by this name.
const FIRST_VERSION: &str = "mvp";

impl System {
    pub fn named(name: &str) -> Option<&'static System> {
        SYSTEMS.iter().find(|system| system.name == name)
    }

    pub fn is_linux(&self) -> bool {
        self.name.starts_with("linux-")
    }

    pub fn is_android(&self) -> bool {
        self.name.starts_with("android-")
    }

    pub fn is_windows(&self) -> bool {
        self.name.starts_with("windows-")
    }

    /// Whether programs and libraries are files as on Linux. Android has the same kernel, but a C library of its own.
    pub fn is_like_linux(&self) -> bool {
        self.is_linux() || self.is_android()
    }

    pub fn is_web(&self) -> bool {
        *self == WEB
    }

    /// What Zig needs so that every computer with this system can run a program.
    pub fn processor(&self) -> String {
        match self.is_web() {
            true => format!("-mcpu={FIRST_VERSION}"),
            false => EVERY_PROCESSOR.to_string(),
        }
    }

    /// Whether this computer has it.
    pub fn is_here(&self) -> bool {
        let is_same = self.rust.starts_with(std::env::consts::ARCH);
        let is_mac = self.name.starts_with("macos-");
        is_same
            && (self.is_linux() && cfg!(target_os = "linux")
                || is_mac && cfg!(target_os = "macos")
                || self.is_windows() && cfg!(windows))
    }

    /// The name of its file in the folder `systems`.
    pub fn file(&self) -> String {
        format!("{}.a.gz", self.name)
    }

    /// What this file ends with, once it is unpacked. It is no part of the library.
    pub fn end(&self, made_from: &str) -> String {
        format!("\ncns-library for {} from {made_from}\n", self.name)
    }
}

/// What Zig wants to know about a C library that it does not have. This is for a file, which the variable `ZIG_LIBC` names. `folder` is
/// the one called [`ANDROID`], with its whole path.
pub fn android_for_zig(folder: &Path) -> String {
    let place = |name: &str| folder.join(name).display().to_string();
    let (headers, parts) = (place("include"), place("lib"));
    format!(
        "include_dir={headers}\nsys_include_dir={headers}/aarch64-linux-android\ncrt_dir={parts}\nmsvc_lib_dir=\n\
         kernel32_lib_dir=\ncc_dir={parts}\ndarwin_sdk_dir=\n"
    )
}

/// The variable that names the library for the system of a `cns` that is made for Windows.
pub const OWN_LIBRARY: &str = "CNS_LIBRARY";

/// The packages with the library in them.
const PACKAGES: [&str; 5] = [
    "cns-runtime",
    "cns-system",
    "cns-windows",
    "cns-vm",
    "cns-bytecode",
];

/// Where everything is that the library is made from, and the C that belongs to it: files, and folders with more of them.
/// `root` is the folder of the workspace.
pub fn places(root: &Path) -> Vec<PathBuf> {
    let packages = PACKAGES.map(|package| root.join("crates").join(package));
    let packages = packages.iter();
    let packages = packages.flat_map(|folder| [folder.join("Cargo.toml"), folder.join("src")]);
    let all = [root.join("Cargo.toml"), root.join("Cargo.lock")];
    all.into_iter().chain(packages).collect()
}

/// All of these files.
pub fn sources(root: &Path) -> io::Result<Vec<PathBuf>> {
    let (mut folders, mut all): (Vec<_>, Vec<_>) =
        places(root).into_iter().partition(|place| place.is_dir());
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            let end = path.extension().and_then(OsStr::to_str);
            if path.is_dir() {
                folders.push(path);
            } else if end.is_some_and(|end| ["rs", "c", "h", "ld"].contains(&end)) {
                // An editor can have files of its own there.
                all.push(path);
            }
        }
    }
    all.sort();
    Ok(all)
}

/// Something that is different for every version of these files. The library and the C of a program have to fit together
/// exactly, and nothing else would notice if they do not.
pub fn made_from(root: &Path) -> io::Result<String> {
    let mut all = Vec::new();
    for path in sources(root)? {
        let name = path.strip_prefix(root).unwrap_or(&path);
        for part in [name.as_os_str().as_encoded_bytes(), &fs::read(&path)?] {
            all.extend((part.len() as u64).to_le_bytes());
            all.extend(part);
        }
    }
    Ok(short(&all))
}

/// The same bytes always give the same 32 digits. This is FNV-1a with 128 bits: it only has to find mistakes, and nobody
/// who wants to deceive.
pub fn short(bytes: &[u8]) -> String {
    let start: u128 = 0x6c62272e07bb014262b821756295c58d;
    let add = |sum: u128, byte: &u8| {
        (sum ^ u128::from(*byte)).wrapping_mul(0x0000000001000000000000000000013b)
    };
    format!("{:032x}", bytes.iter().fold(start, add))
}

/// Prepares to compile the library in a folder of its own, as Cargo has locked the usual one. `target` is what Rust calls
/// another system than this one. Also gives the path where it will be.
pub fn compile(
    root: &Path,
    cargo: &OsStr,
    folder: &Path,
    target: Option<&str>,
) -> (Command, PathBuf) {
    let is_web = target == Some(WEB.rust);
    // An error in a request ends the calls of its task like a panic. The rest of `cns` does not need that, see `Cargo.toml`. A
    // browser has no requests, and an old one could not do it.
    let panic = if is_web { "abort" } else { "unwind" };
    let mut command = Command::new(cargo);
    command
        // Always optimized, as programs are too.
        .args(["build", "--release", "--quiet", "--package", "cns-runtime"])
        .args(["--config", &format!("profile.release.panic=\"{panic}\"")]);
    if is_web {
        let flags = format!(
            "target.{}.rustflags=[\"-Ctarget-cpu={FIRST_VERSION}\"]",
            WEB.rust
        );
        command.args(["--config", &flags]);
    }
    command
        .arg("--manifest-path")
        .arg(root.join("crates/cns-runtime/Cargo.toml"))
        .arg("--target-dir")
        .arg(folder);
    let mut made = folder.to_path_buf();
    if let Some(target) = target {
        command.args(["--target", target]);
        made.push(target);
    }
    (command, made.join("release/libcns_runtime.a"))
}

/// Runs a command that has to work.
pub fn run(mut command: Command) -> Result<(), String> {
    let status = command.status();
    let status = status.map_err(|error| format!("cannot start {command:?}: {error}"))?;
    match status.success() {
        true => Ok(()),
        false => Err(format!("{command:?} failed")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// These are from the description of FNV.
    #[test]
    fn short_is_fnv() {
        assert_eq!(short(b""), "6c62272e07bb014262b821756295c58d");
        assert_eq!(short(b"a"), "d228cb696f1a8caf78912b704e4a8964");
        assert_eq!(short(b"foobar"), "343e1662793c64bf6f0d3597ba446f18");
    }

    #[test]
    fn all_that_belongs_to_the_library_counts() {
        let root = root();
        let sources = sources(&root).unwrap();
        for wanted in [
            "Cargo.lock",
            "crates/cns-runtime/src/cns.h",
            "crates/cns-runtime/src/cns_tasks.c",
            "crates/cns-runtime/src/lib.rs",
            "crates/cns-system/src/sqlite.rs",
            "crates/cns-vm/Cargo.toml",
        ] {
            assert!(sources.contains(&root.join(wanted)), "{wanted}");
        }
        assert_eq!(made_from(&root).unwrap(), made_from(&root).unwrap());
    }
}
