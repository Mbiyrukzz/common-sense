//! Finds what stands behind `extern`: libraries of the system, and C files next to the source.
//!
//! No headers are needed, and no package for developers. So a library can be one of which there only is what
//! programs need while they run, such as `libSDL3.so.0`. For another system, somebody has to say where it is.
//!
//! In a browser, a library is a file in JavaScript instead, such as `SDL3.js`. This one comes with `cns`.

use std::cmp::Reverse;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;

use cns_ir::{Library, is_in_javascript};
use cns_library::System;
use cns_syntax::{Diagnostic, Sources, is_c_file};

use crate::dll::Dll;
use crate::made_for;
use crate::native::{Compiler, Form};
use crate::page::Script;
use crate::paths::{Shown, whole};
use crate::systems;

/// The libraries in JavaScript that come with `cns`.
const SCRIPTS: [(&str, &str); 1] = [("SDL3", include_str!("SDL3.js"))];

/// What a program is put together from, apart from its own C.
#[derive(Default)]
pub struct Libraries {
    /// C files, by their paths.
    pub files: Vec<PathBuf>,
    /// What the linker gets.
    pub args: Vec<String>,
    /// Those for another system that are in a folder. The linker gets them by their names.
    pub others: Vec<PathBuf>,
    /// Those for a browser, which are a part of its page.
    pub scripts: Vec<Script>,
    /// Those for Windows, which looks for them next to the program, and the names that it looks for.
    pub beside: Vec<(String, PathBuf)>,
}

impl Libraries {
    /// Puts links to those for another system into this folder, for the linker. It should not look into their own, as
    /// that can have everything of another computer, also the C library of a newer Linux.
    pub fn link_into(&self, folder: &Path) -> Result<(), String> {
        for path in &self.others {
            let link = folder.join(path.file_name().unwrap_or_default());
            let linked = whole(path).and_then(|path| link_to(&path, &link));
            linked.map_err(|error| format!("cannot use {}: {error}", path.shown()))?;
        }
        Ok(())
    }

    /// Copies those that have to be next to the program to where it is, and gives the paths of the copies.
    pub fn put_next_to(&self, program: &Path) -> Result<Vec<PathBuf>, String> {
        let mut paths = Vec::new();
        for (name, from) in &self.beside {
            let to = program.with_file_name(name);
            let is_there = match (whole(from), whole(&to)) {
                (Ok(from), Ok(to)) => from == to,
                _ => false,
            };
            if is_there {
                continue;
            }
            let copied = match fs::copy(from, &to) {
                // On Windows, nobody can write into it while a program uses it. It may well be the same.
                Err(_) if is_same(from, &to) => Ok(0),
                copied => copied,
            };
            copied.map_err(|error| {
                format!("cannot copy {} to {}: {error}", from.shown(), to.shown())
            })?;
            paths.push(to);
        }
        Ok(paths)
    }

    /// Notes that a library has to be next to the program, and so do those that it needs itself, as far as they are in the same
    /// folder. Windows has the others, or whoever starts the program has to know about them.
    fn add_beside(&mut self, path: &Path, folder: Option<&Folder>) -> Result<(), String> {
        let mut waiting = vec![path.to_path_buf()];
        while let Some(path) = waiting.pop() {
            let cannot = |error| format!("cannot read {}: {error}", path.shown());
            let file = fs::read(&path).map_err(cannot)?;
            // A static library becomes a part of the program.
            let Some(dll) = Dll::read(&file) else {
                continue;
            };
            let own = path.file_name().unwrap_or_default().to_string_lossy();
            let name = dll.name().unwrap_or(&own).to_string();
            let is_same = |known: &str| known.eq_ignore_ascii_case(&name);
            if self.beside.iter().any(|(known, _)| is_same(known)) {
                continue;
            }
            for needed in dll.needs() {
                let Some(folder) = folder else { continue };
                let mut files = folder.files.iter();
                let file = files.find(|file| file.eq_ignore_ascii_case(needed));
                waiting.extend(file.map(|file| folder.path.join(file)));
            }
            self.beside.push((name, path));
        }
        Ok(())
    }
}

fn is_same(one: &Path, other: &Path) -> bool {
    matches!((fs::read(one), fs::read(other)), (Ok(one), Ok(other)) if one == other)
}

/// On Windows, only some may make links.
fn link_to(library: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(library, link);
    #[cfg(not(unix))]
    return fs::copy(library, link).map(drop);
}

/// What `--libraries` names: a folder with libraries for another system.
pub struct Folder {
    path: PathBuf,
    /// The names of all files in it.
    files: Vec<String>,
}

impl Folder {
    pub fn open(path: &str) -> Result<Self, String> {
        let cannot = |error| format!("cannot look into {path}, which --libraries names: {error}");
        let mut files = Vec::new();
        for entry in fs::read_dir(path).map_err(cannot)? {
            // One whose name is no text cannot be a library.
            files.extend(entry.map_err(cannot)?.file_name().into_string().ok());
        }
        let path = PathBuf::from(path);
        Ok(Folder { path, files })
    }

    /// The first file that can be this library and is for this system. Gives an error if there are only others.
    fn find(&self, library: &Library, system: &System) -> Result<Option<PathBuf>, Diagnostic> {
        let wanted = system.name;
        // The first of each kind. What one is for says more than why another one cannot be used.
        let (mut for_others, mut wrong) = (None, None);
        for file in self.files_for(&library.name, system) {
            let path = self.path.join(file);
            let shown = path.shown();
            let mistake = |message| Diagnostic::new("E0702", library.span, message, "needed here");
            match fs::read(&path).map(|file| made_for::system(&file, wanted)) {
                Ok(Some(found)) if found == wanted => return Ok(Some(path)),
                Ok(Some(found)) => {
                    let says = format!("`{shown}` is for {found}, and not for {wanted}");
                    let help = match system {
                        system if system.is_android() => OTHER_FOR_ANDROID.to_string(),
                        system if system.is_windows() => OTHER_FOR_WINDOWS.to_string(),
                        _ => format!(
                            "take it from a computer with {wanted}, where it has the same name"
                        ),
                    };
                    for_others.get_or_insert(mistake(says).help(help));
                }
                Ok(None) => {
                    let says = format!("`{shown}` is not a library for {wanted}");
                    let help =
                        "it may be a text that only says where the library is; copy that too";
                    wrong.get_or_insert(mistake(says).help(help));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    let end = end_of_link(&path);
                    let says = format!(
                        "`{shown}` is a link to `{}`, which is not there",
                        end.shown()
                    );
                    let help = "copy that file too, or instead of the link";
                    wrong.get_or_insert(mistake(says).help(help));
                }
                Err(error) => {
                    wrong.get_or_insert(mistake(format!("cannot read `{shown}`: {error}")));
                }
            }
        }
        for_others.or(wrong).map_or(Ok(None), Err)
    }

    /// The files that can be this library, by their names. First comes the one without a version, then the newest version.
    fn files_for(&self, library: &str, system: &System) -> Vec<&String> {
        let is_windows = system.is_windows();
        // There, capital letters are the same as small ones.
        let same = |name: &str| match is_windows {
            true => name.to_ascii_lowercase(),
            false => name.to_string(),
        };
        let library = same(library);
        let place = |file: &String| {
            let file = same(file);
            let named = file
                .strip_prefix("lib")
                .and_then(|rest| rest.strip_prefix(&library));
            if named == Some(".a") {
                return Some((2, Reverse(Vec::new())));
            }
            // As in `libz.so.1`, `libz.1.dylib`, and `z.dll` or `libz-1.dll`.
            let (version, point) = if system.is_like_linux() {
                (named?.strip_prefix(".so")?, '.')
            } else if is_windows {
                let named = named.or_else(|| file.strip_prefix(&library));
                (named?.strip_suffix(".dll")?, '-')
            } else {
                (named?.strip_suffix(".dylib")?, '.')
            };
            if version.is_empty() {
                return Some((0, Reverse(Vec::new())));
            }
            let numbers = version.strip_prefix(point)?.split('.');
            let numbers = numbers.map(|part| part.parse::<u32>().ok());
            Some((1, Reverse(numbers.collect::<Option<_>>()?)))
        };
        let files = self.files.iter();
        let mut files: Vec<_> = files
            .filter_map(|file| Some((place(file)?, file)))
            .collect();
        files.sort();
        files.into_iter().map(|(_, file)| file).collect()
    }
}

/// SDL has a part in Java, which a program that is no app cannot have.
const ONLY_IN_APPS: &str =
    "it is in every app, and only there; `[app]` in `common.toml` makes one out of this program";

/// Whoever has a library for Android has it for several processors.
const OTHER_FOR_ANDROID: &str = "whoever makes this library may have one for Android too, in a folder with the name `arm64-v8a`";

/// The same for Windows, which brings none.
const OTHER_FOR_WINDOWS: &str = "whoever makes this library may have one for Windows too, mostly in a folder with the name `x64`";

/// Where a link leads, also if nothing is there. It can lead to another link.
fn end_of_link(path: &Path) -> PathBuf {
    let mut path = path.to_path_buf();
    while let Ok(next) = fs::read_link(&path) {
        path = path.with_file_name("").join(next);
    }
    path
}

/// Looks for all of them. Gives an error at the place of each one that is missing.
pub fn find(
    all: &[Library],
    sources: &Sources,
    compiler: &Compiler,
    folder: Option<&Folder>,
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
                    format!("there is no file `{}`", path.shown()),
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
        if compiler.is_for_web() && is_in_javascript(name) {
            match script(library, folder) {
                Ok(script) => found.scripts.push(script),
                Err(mistakes) => missing.extend(mistakes),
            }
            continue;
        }
        if !compiler.has_system {
            missing.push(mistake(
                "there are no libraries without a system".to_string(),
                "this one would need a system".to_string(),
                "a C file next to this one can be a part of the program, as in `extern \"screen.c\"`".to_string(),
            ));
            continue;
        }
        if let Some(system) = compiler.system {
            match find_for(system, library, compiler, folder) {
                Ok(Found::InApp) => {}
                Ok(Found::Arg(arg)) => found.args.push(arg),
                // One for macOS or Windows says its own name.
                Ok(Found::File(path)) if !system.is_like_linux() => {
                    found.args.push(path.shown());
                    if system.is_windows()
                        && let Err(why) = found.add_beside(&path, folder)
                    {
                        missing.push(Diagnostic::new("E0702", library.span, why, "needed here"));
                    }
                }
                Ok(Found::File(path)) => {
                    let file = path.file_name().unwrap_or_default().to_string_lossy();
                    found.args.push(format!("-l:{file}"));
                    found.others.push(path);
                }
                Err(mistake) => missing.push(mistake),
            }
            continue;
        }
        match find_library(name, compiler) {
            Some(arg) => found.args.push(arg),
            None => missing.push(mistake(
                format!("there is no library `{name}` on this computer"),
                neither(name, compiler),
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

fn file_name(library: &str, compiler: &Compiler) -> String {
    if compiler.is_for_windows() {
        return format!("{library}.dll");
    }
    let end = if compiler.is_like_linux() {
        "so"
    } else {
        "dylib"
    };
    format!("lib{library}.{end}")
}

fn static_name(library: &str) -> String {
    format!("lib{library}.a")
}

/// Says what was not found.
fn neither(library: &str, compiler: &Compiler) -> String {
    let (shared, fixed) = (file_name(library, compiler), static_name(library));
    format!("neither {shared} nor {fixed}")
}

/// A library for another system.
enum Found {
    /// The compiler knows it by this.
    Arg(String),
    File(PathBuf),
    /// Every app for Android has it, see `native::build_app`.
    InApp,
}

/// Finds a library in JavaScript. One in this folder comes before one that `cns` has.
fn script(library: &Library, folder: Option<&Folder>) -> Result<Script, Vec<Diagnostic>> {
    let name = format!("{}.js", library.name);
    let path = folder.map(|folder| folder.path.join(&name));
    let path = path.filter(|path| path.exists());
    let known = SCRIPTS.iter().find(|(known, _)| *known == library.name);
    let mistake = |message, label: String, help: String| {
        vec![Diagnostic::new("E0702", library.span, message, label).help(help)]
    };
    let code = match (&path, known) {
        (Some(path), _) => fs::read_to_string(path).map_err(|error| {
            let message = format!("cannot read `{}`: {error}", path.shown());
            let help = "in a browser, a library is a text in JavaScript";
            mistake(message, "needed here".to_string(), help.to_string())
        })?,
        (None, Some((_, code))) => (*code).to_string(),
        (None, None) => {
            let message = format!("there is no library `{}` for a browser", library.name);
            let label = match folder {
                Some(folder) => format!("no {name} in {}", folder.path.shown()),
                None => format!("{name} is not known"),
            };
            let help = format!(
                "there, a library is a file in JavaScript with functions that have these names; to use such a {name}, name its \
                 folder, as in `--libraries web`"
            );
            return Err(mistake(message, label, help));
        }
    };
    let wrong = library.functions.iter().filter_map(|function| {
        let wrong = |message, label, help: &str| {
            Some(Diagnostic::new("E0702", function.span, message, label).help(help))
        };
        let called = &function.name;
        if !has_function(&code, called) {
            let help = match path.is_none() {
                true => {
                    "this file comes with `cns` and only has what a game needs; a copy of it with more can be in the folder that \
                     `--libraries` names"
                }
                false => "nobody there has a function with this name; it may be written in another way",
            };
            let mistake = wrong(format!("`{called}` is not in {name}"), "not found", help)?;
            return Some(mistake.note(library.span, "looked for here"));
        }
        if function.calls_back {
            let message = format!("`{called}` gets a function, and JavaScript cannot call that");
            let help = "in a browser, a program can only look itself whether something has happened";
            return wrong(message, "not in a browser", help);
        }
        None
    });
    let wrong: Vec<Diagnostic> = wrong.collect();
    match wrong.is_empty() {
        true => Ok(Script { name, code }),
        false => Err(wrong),
    }
}

/// Whether a file in JavaScript seems to have a function with this name, as in `name: function`, `name(` or `name =`. Only the page
/// itself can know it, and says so when it starts.
fn has_function(code: &str, name: &str) -> bool {
    let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    code.match_indices(name).any(|(at, _)| {
        let (before, after) = (&code[..at], &code[at + name.len()..]);
        let after = after.trim_start_matches(['"', '\'']).trim_start();
        !before.ends_with(is_part) && after.starts_with([':', '(', '=', ',', '}'])
    })
}

/// What belongs to the C library of every Linux, and all but the last two to that of macOS. Zig brings these for each system.
const OF_C: [&str; 6] = ["c", "m", "dl", "pthread", "rt", "util"];

/// The same for Android, where the last one writes into the log of the phone. They come with `cns`.
const OF_ANDROID: [&str; 4] = ["c", "m", "dl", "log"];

/// The same for Windows. After the C library, these are what most programs there use of the system. Every Windows has them, and Zig
/// knows which functions are in there.
const OF_WINDOWS: [&str; 16] = [
    "c", "m", "kernel32", "user32", "gdi32", "advapi32", "shell32", "ole32", "oleaut32",
    "comdlg32", "comctl32", "ws2_32", "winmm", "opengl32", "d3d11", "dxgi",
];

/// Looks for a library for another system. Nothing that is on this computer belongs to that.
fn find_for(
    system: &System,
    library: &Library,
    compiler: &Compiler,
    folder: Option<&Folder>,
) -> Result<Found, Diagnostic> {
    let (name, wanted) = (&library.name, system.name);
    let of_c = if system.is_linux() {
        &OF_C[..]
    } else if system.is_android() {
        &OF_ANDROID
    } else if system.is_windows() {
        &OF_WINDOWS
    } else {
        &OF_C[..4]
    };
    if name == "SDL3" && system.is_android() && compiler.form == Form::App {
        return Ok(Found::InApp);
    }
    let is_of_c = of_c.contains(&name.as_str());
    // Zig would say that it knows what this computer has.
    let is_known = match compiler.is_zig() {
        true => is_of_c,
        false => knows(compiler, name),
    };
    let known = Found::Arg(format!("-l{name}"));
    // The C library is the one of the compiler, also if the folder has another one.
    if is_known && is_of_c {
        return Ok(known);
    }
    if let Some(folder) = folder
        && let Some(path) = folder.find(library, system)?
    {
        return Ok(Found::File(path));
    }
    if is_known {
        return Ok(known);
    }
    let mistake = |message, label| Diagnostic::new("E0702", library.span, message, label);
    // It comes with `cns`, and another version can be in the folder.
    if name == "SDL3" && system.is_windows() {
        let sdl = systems::sdl_for_windows().map(Found::File);
        return sdl.map_err(|why| mistake(why, "needed here".to_string()));
    }
    Err(match folder {
        Some(folder) => {
            let folder = folder.path.shown();
            let message = format!("there is no library `{name}` in {folder}");
            let example = match system {
                system if system.is_like_linux() => format!("lib{name}.so.1"),
                system if system.is_windows() => format!("lib{name}-1.dll"),
                _ => format!("lib{name}.1.dylib"),
            };
            mistake(message, neither(name, compiler)).help(match system {
                system if system.is_android() && name == "SDL3" => ONLY_IN_APPS.to_string(),
                system if system.is_android() => OTHER_FOR_ANDROID.to_string(),
                system if system.is_windows() => format!(
                    "its name can also have a version in it, as in `{example}`; if it has another one there, a copy can be called \
                     `{name}.dll`"
                ),
                _ => format!(
                    "its name can also have a version in it, as in `{example}`, and it has to be for {wanted}"
                ),
            })
        }
        None => {
            let message = format!("it is not known where the library `{name}` for {wanted} is");
            let label = match systems::is_own(system) {
                true => "Windows has no place where all libraries are",
                false => "--for takes nothing from this computer by itself",
            };
            // Whoever makes a program for others often has the same system.
            let here = without_link(name).filter(|_| system.is_here());
            let folder = here.as_deref().and_then(|path| Path::new(path).parent());
            mistake(message, label.to_string()).help(match folder {
                Some(folder) => {
                    format!("this computer has one: `--libraries {}`", folder.shown())
                }
                None if system.is_android() && name == "SDL3" => ONLY_IN_APPS.to_string(),
                None if system.is_android() => {
                    format!("{OTHER_FOR_ANDROID}; name that, as in `--libraries sdl/arm64-v8a`")
                }
                None if system.is_windows() => {
                    format!("{OTHER_FOR_WINDOWS}; name that, as in `--libraries sdl/x64`")
                }
                None => format!(
                    "take it from a computer with {wanted}, and name the folder that has it, as in \
                     `--libraries sdl/{wanted}`"
                ),
            })
        }
    })
}

/// Whether the compiler finds a library by itself.
fn knows(compiler: &Compiler, name: &str) -> bool {
    let is_there = |file: String| {
        // The compiler gives a path if it knows this file, and otherwise only the name again.
        let mut ask = compiler.command();
        ask.arg(format!("-print-file-name={file}"));
        let said = ask.output().map(|output| output.stdout);
        let said = String::from_utf8_lossy(&said.unwrap_or_default())
            .trim()
            .to_string();
        said != file && Path::new(&said).exists()
    };
    is_there(file_name(name, compiler)) || is_there(static_name(name))
}

/// What to give to the linker for a library of this computer.
fn find_library(name: &str, compiler: &Compiler) -> Option<String> {
    if knows(compiler, name) {
        return Some(format!("-l{name}"));
    }
    if cfg!(target_os = "macos") {
        let folders = ["/opt/homebrew/lib", "/usr/local/lib"].iter();
        let mut paths = folders.map(|folder| Path::new(folder).join(file_name(name, compiler)));
        let path = paths.find(|path| path.is_file())?;
        return Some(path.shown());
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

/// What the linker for WebAssembly says about a function that has other types in C. The name comes after it.
pub const OTHER_TYPES: &str = "function signature mismatch: ";

/// Finds out with which functions the linker had a problem, from what it says: those that it has not found, and those that
/// have other types. Gives errors for these.
pub fn not_linked(said: &str, all: &[Library]) -> Vec<Diagnostic> {
    let said = format!("{said}\n");
    let functions = all.iter().flat_map(|library| {
        let functions = library.functions.iter();
        functions.map(move |function| (library, &function.name, function.span))
    });
    let wrong = functions.filter_map(|(library, name, span)| {
        // GNU, LLVM, Zig for macOS, and Apple.
        let missing = [
            format!("undefined reference to `{name}'"),
            format!("undefined symbol: {name}\n"),
            format!("undefined symbol: _{name}\n"),
            format!("\"_{name}\", referenced from"),
        ];
        if missing.iter().any(|text| said.contains(text.as_str())) {
            let message = format!("`{name}` is not in {}", library.name);
            let help = "nobody there has a function with this name; it may be written in another way, be in \
                        another version, or be only a macro in the header";
            let mistake = Diagnostic::new("E0702", span, message, "not found");
            return Some(mistake.note(library.span, "looked for here").help(help));
        }
        said.contains(&format!("{OTHER_TYPES}{name}\n")).then(|| {
            let message = format!("`{name}` has other types in {}", library.name);
            let help = "in a browser, an address, a `size_t` and a `long` have 32 bits; a few lines of C can make a function \
                        with the types that are here out of it, as in `extern \"text.c\"`";
            Diagnostic::new("E0702", span, message, "not as in C").help(help)
        })
    });
    wrong.collect()
}

#[cfg(test)]
mod tests {
    use cns_system::databases::TemporaryFolder;

    use super::*;
    use crate::dll::library;

    /// A folder with these files in it.
    fn folder(temporary: &TemporaryFolder, files: &[(&str, &[u8])]) -> Folder {
        let path = temporary.new_path().unwrap();
        fs::create_dir(&path).unwrap();
        for (name, content) in files {
            fs::write(path.join(name), content).unwrap();
        }
        Folder::open(path.to_str().unwrap()).unwrap()
    }

    #[test]
    fn libraries_for_windows_have_other_names() {
        let temporary = TemporaryFolder::new(false);
        let names = [
            "Number-2.dll",
            "libnumber-10.dll",
            "libnumber.a",
            "libnumber.dll",
            "libnumber.so",
            "number-old.dll",
            "number.DLL",
            "number.lib",
            "number2.dll",
        ];
        let folder = folder(&temporary, &names.map(|name| (name, &b""[..])));
        let windows = System::named("windows-x86_64").unwrap();
        let found = folder.files_for("number", windows);
        // The first two are the same, so their names decide.
        let wanted = [
            "libnumber.dll",
            "number.DLL",
            "libnumber-10.dll",
            "Number-2.dll",
            "libnumber.a",
        ];
        assert_eq!(found, wanted);
        assert_eq!(folder.files_for("number2", windows), ["number2.dll"]);
    }

    /// The program looks for them by their own names, and nobody would look for what one of them needs somewhere else.
    #[test]
    fn those_for_windows_are_put_next_to_the_program() {
        let temporary = TemporaryFolder::new(false);
        let dll = |name, needs: &[&str]| library(0x8664, name, needs);
        let from = folder(
            &temporary,
            &[
                (
                    "a.dll",
                    &dll("liba-1.dll", &["KERNEL32.dll", "b.dll", "missing.dll"]),
                ),
                ("B.DLL", &dll("b.dll", &["liba-1.dll", "c.dll"])),
                ("c.dll", &dll("../c.dll", &["b.dll"])),
                ("libs.a", b"!<arch>\n"),
                ("other.dll", &dll("other.dll", &[])),
            ],
        );
        let mut all = Libraries::default();
        for name in ["a.dll", "libs.a", "c.dll"] {
            all.add_beside(&from.path.join(name), Some(&from)).unwrap();
        }
        let program = folder(&temporary, &[("c.dll", b"from before")])
            .path
            .join("a.exe");
        let mut paths = all.put_next_to(&program).unwrap();
        paths.sort();
        let wanted = ["b.dll", "c.dll", "liba-1.dll"].map(|name| program.with_file_name(name));
        assert_eq!(paths, wanted);
        for (from_name, to_name) in [
            ("a.dll", "liba-1.dll"),
            ("B.DLL", "b.dll"),
            ("c.dll", "c.dll"),
        ] {
            let read = |path: PathBuf| fs::read(path).unwrap();
            assert_eq!(
                read(from.path.join(from_name)),
                read(program.with_file_name(to_name))
            );
        }
        // If they are there already, nothing has to be done.
        let mut here = Libraries::default();
        here.add_beside(&from.path.join("other.dll"), Some(&from))
            .unwrap();
        let copied = here.put_next_to(&from.path.join("a.exe")).unwrap();
        assert_eq!(copied, Vec::<PathBuf>::new());
        assert!(!fs::read(from.path.join("other.dll")).unwrap().is_empty());
    }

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

    #[test]
    fn functions_in_javascript() {
        for code in [
            "return { a: 1, SDL_Quit: function () {} };",
            "return { 'SDL_Quit': close };",
            "all.SDL_Quit = close;",
            "return { SDL_Quit(now) {} }",
            "return { SDL_Init, SDL_Quit }",
            "function SDL_Quit () {}",
        ] {
            assert!(has_function(code, "SDL_Quit"), "{code}");
        }
        for code in [
            "",
            "// There is no `SDL_Quit` here.",
            "SDL_QuitAll: close",
            "my_SDL_Quit: close",
        ] {
            assert!(!has_function(code, "SDL_Quit"), "{code}");
        }
    }
}
