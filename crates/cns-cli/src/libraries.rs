//! Finds what stands behind `extern`: libraries of the system, and C files next to the source.
//!
//! No headers are needed, and no package for developers. So a library can be one of which there only is what
//! programs need while they run, such as `libSDL3.so.0`.

use std::path::{Path, PathBuf};
use std::process::Command;

use cns_ir::Library;
use cns_syntax::{Diagnostic, Sources, is_c_file};

use crate::native::Compiler;

/// What a program is put together from, apart from its own C.
#[derive(Default)]
pub struct Libraries {
    /// C files, by their paths.
    pub files: Vec<PathBuf>,
    /// What the linker gets.
    pub args: Vec<String>,
}

/// Looks for all of them. Gives an error at the place of each one that is missing.
pub fn find(
    all: &[Library],
    sources: &Sources,
    compiler: &Compiler,
) -> Result<Libraries, Vec<Diagnostic>> {
    let mut found = Libraries::default();
    let mut missing = Vec::new();
    for library in all {
        let name = &library.name;
        let mistake = |message: String, label: String, help: String| {
            Diagnostic::new("E0702", library.span, message, label).help(help)
        };
        if is_c_file(name) {
            let source = Path::new(&sources.files()[sources.index(library.span)].name);
            let path = source.with_file_name("").join(name);
            if !path.is_file() {
                missing.push(mistake(
                    format!("there is no file `{}`", path.display()),
                    "not found".to_string(),
                    "the path starts where this file of the source is; for a library of the system, leave out \
                     `.c`"
                    .to_string(),
                ));
            } else if !found.files.contains(&path) {
                found.files.push(path);
            }
            continue;
        }
        if !compiler.has_system {
            missing.push(mistake(
                "there are no libraries without a system".to_string(),
                "this one would need one".to_string(),
                "a C file next to this one can be a part of the program, as in `extern \"screen.c\"`".to_string(),
            ));
            continue;
        }
        match find_library(name, compiler) {
            Some(arg) => found.args.push(arg),
            None if let Some(system) = compiler.system => missing.push(mistake(
                format!("there is no library `{name}` for {}", system.name),
                "those on this computer are only for this one".to_string(),
                "for another system, a program can only call `c`, `m` and C files next to the source yet, as in \
                 `extern \"screen.c\"`"
                    .to_string(),
            )),
            None => missing.push(mistake(
                format!("there is no library `{name}` on this computer"),
                format!("neither {} nor {}", file_name(name), static_name(name)),
                format!(
                    "install it with the system, as with `sudo dnf install {name}`; the package for \
                     developers is not needed"
                ),
            )),
        }
    }
    match missing.is_empty() {
        true => Ok(found),
        false => Err(missing),
    }
}

fn file_name(library: &str) -> String {
    let end = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    format!("lib{library}.{end}")
}

fn static_name(library: &str) -> String {
    format!("lib{library}.a")
}

/// What belongs to the C library of every Linux. Zig brings these for each system.
const OF_C: [&str; 6] = ["c", "m", "dl", "pthread", "rt", "util"];

/// What to give to the linker for a library.
fn find_library(name: &str, compiler: &Compiler) -> Option<String> {
    let is_other = compiler.system.is_some();
    if is_other && compiler.is_zig() {
        // It would answer the question below with what this computer has.
        return OF_C.contains(&name).then(|| format!("-l{name}"));
    }
    let is_there = |file: String| {
        // The compiler gives a path if it knows this file, and otherwise only the name again.
        let mut ask = compiler.command();
        ask.arg(format!("-print-file-name={file}"));
        let said = ask.output().ok()?.stdout;
        let said = String::from_utf8_lossy(&said).trim().to_string();
        (said != file && Path::new(&said).exists()).then_some(())
    };
    let known = is_there(file_name(name)).or_else(|| is_there(static_name(name)));
    if known.is_some() {
        return Some(format!("-l{name}"));
    }
    if is_other {
        return None;
    }
    if cfg!(target_os = "macos") {
        let folders = ["/opt/homebrew/lib", "/usr/local/lib"].iter();
        let mut paths = folders.map(|folder| Path::new(folder).join(file_name(name)));
        let path = paths.find(|path| path.is_file())?;
        return Some(path.display().to_string());
    }
    without_link(name)
}

/// On Linux, `libSDL3.so` is a link that comes with the package for developers. Programs that are there already find
/// `libSDL3.so.0`, and so does this: in the list that the system has.
fn without_link(name: &str) -> Option<String> {
    let list = ["ldconfig", "/sbin/ldconfig", "/usr/sbin/ldconfig"].iter();
    let list = list.filter_map(|program| Command::new(program).arg("-p").output().ok());
    let mut list = list.filter(|output| output.status.success());
    let list = String::from_utf8_lossy(&list.next()?.stdout).into_owned();
    in_list(&list, name, std::env::consts::ARCH)
}

/// A line of the list is `libSDL3.so.0 (libc6,x86-64) => /lib64/libSDL3.so.0`.
fn in_list(list: &str, name: &str, processor: &str) -> Option<String> {
    let start = format!("lib{name}.so.");
    let processor = match processor {
        "x86_64" => "x86-64",
        "aarch64" => "AArch64",
        other => other,
    };
    let found = list.lines().filter_map(|line| {
        let (file, path) = line.trim().split_once(" => ")?;
        let version = file.strip_prefix(&start)?;
        let (version, kind) = version.split_once(' ')?;
        kind.contains(processor).then(|| {
            let numbers = version.split('.').map(|part| part.parse().unwrap_or(0));
            (numbers.collect::<Vec<u32>>(), path.to_string())
        })
    });
    found.max().map(|(_, path)| path)
}

/// Finds out which of the functions the linker has not found, from what it says. Gives errors for these.
pub fn undefined(said: &str, all: &[Library]) -> Vec<Diagnostic> {
    let is_missing = |name: &str| {
        // GNU, LLVM and Apple.
        let texts = [
            format!("undefined reference to `{name}'"),
            format!("undefined symbol: {name}\n"),
            format!("\"_{name}\", referenced from"),
        ];
        texts.iter().any(|text| said.contains(text.as_str()))
    };
    let functions = all.iter().flat_map(|library| {
        let functions = library.functions.iter();
        functions.map(move |(name, span)| (library, name, *span))
    });
    let missing = functions.filter(|(_, name, _)| is_missing(name));
    missing
        .map(|(library, name, span)| {
            let message = format!("`{name}` is not in {}", library.name);
            let help = "nobody there has a function with this name; it may be written in another way, be in \
                        another version, or be only a macro in the header";
            Diagnostic::new("E0702", span, message, "not found")
                .note(library.span, "looked for here")
                .help(help)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_newest_library_for_this_processor() {
        let list = "3 libs found in cache `/etc/ld.so.cache'\n\
                    \tlibSDL3.so.0 (libc6,x86-64) => /lib64/libSDL3.so.0\n\
                    \tlibz.so.1 (libc6,x86-64) => /lib64/libz.so.1\n\
                    \tlibz.so.1.10 (libc6,x86-64) => /lib64/libz.so.1.10\n\
                    \tlibz.so.1.9 (libc6,x86-64) => /lib64/libz.so.1.9\n\
                    \tlibz.so.2 (libc6) => /lib/libz.so.2\n\
                    \tlibzstd.so.1 (libc6,x86-64) => /lib64/libzstd.so.1\n";
        let find = |name| in_list(list, name, "x86_64");
        assert_eq!(find("SDL3").as_deref(), Some("/lib64/libSDL3.so.0"));
        assert_eq!(find("z").as_deref(), Some("/lib64/libz.so.1.10"));
        assert_eq!(find("SDL"), None);
        assert_eq!(in_list(list, "SDL3", "aarch64"), None);
    }
}
