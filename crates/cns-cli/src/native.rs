//! Makes native programs: writes the C, and lets a C compiler do the rest.
//!
//! That takes much longer than everything before. So each file of C becomes an object file, which
//! is kept for the next time.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use std::{env, fs};

use aws_lc_rs::digest;
use cns_ir::{CFile, CProgram};
use cns_library::{EVERY_PROCESSOR, System, WEB, ZIG};
use cns_syntax::{Diagnostic, Sources};
use cns_system::databases::TemporaryFolder;

use crate::key::{self, Key};
use crate::libraries::{self, Folder, Libraries, OTHER_TYPES};
use crate::paths::{Shown, whole};
use crate::project::App;
use crate::systems;
use crate::{apk, app, instead, page, resources, webassembly};

/// What the C of every program starts with.
const HEADER: &str = include_str!("../../cns-runtime/src/cns.h");

/// The C that is the same for all programs.
const COMMON: [(&str, &str); 2] = [
    ("cns", include_str!("../../cns-runtime/src/cns.c")),
    (
        "cns_tasks",
        include_str!("../../cns-runtime/src/cns_tasks.c"),
    ),
];

/// What comes before `main` in an app for Android.
const APP: (&str, &str) = ("cns_app", include_str!("../../cns-runtime/src/cns_app.c"));

/// The same for Windows, where the `main` of the program gets another name.
const WINDOW: (&str, &str) = ("cns_window", include_str!("windows/cns_window.c"));
const NAME_OF_MAIN: &str = "#define main cns_main_of_app\n";

/// What is between Godot and the scripts in a library for it, and what the C of these starts with.
const FOR_GODOT: (&str, &str) = (
    "cns_godot",
    include_str!("../../cns-runtime/src/cns_godot.c"),
);
const HEADER_FOR_GODOT: &str = include_str!("../../cns-runtime/src/cns_godot.h");

/// What a program without a system has instead of one, and where everything in it is.
const BARE: (&str, &str) = ("cns_bare", include_str!("../../cns-runtime/src/cns_bare.c"));
const PLACES: (&str, &str) = (
    "cns_bare.ld",
    include_str!("../../cns-runtime/src/cns_bare.ld"),
);

/// What the C compiler has to know. With `-g1`, a debugger shows the lines of the source. Without
/// the three before the last one, the compiler could assume that something never happens which does, or calculate
/// with more digits than a Float has. `-fexceptions` lets an error end only the request that a task
/// answers. With the last one, the root of a Float is one instruction.
const OPTIONS: &[&str] = &[
    "-std=gnu11",
    "-g1",
    "-w",
    "-fexceptions",
    "-fwrapv",
    "-fno-strict-aliasing",
    "-ffp-contract=off",
    "-fno-math-errno",
];

/// The same for C that somebody else has written.
const OPTIONS_FOR_OTHERS: &[&str] = &["-O2", "-g1"];

/// What all of the C also gets for a program without a system. The compilers of some systems would otherwise add
/// checks that need one.
const OPTIONS_WITHOUT_SYSTEM: &[&str] =
    &["-DCNS_BARE", "-U_FORTIFY_SOURCE", "-fno-stack-protector"];

/// And `cns_bare.c`, which has functions such as `memcpy`. A loop in one of them must not become a call of it.
const OPTIONS_FOR_BARE: &[&str] = &["-fno-builtin", "-fno-tree-loop-distribute-patterns"];

/// How to put such a program together.
const LINK_WITHOUT_SYSTEM: &[&str] = &[
    "-nostdlib",
    "-static",
    "-no-pie",
    "-Wl,-z,max-page-size=4096",
    "-Wl,--build-id=none",
];

/// Newer phones have pages of memory with 16 KB, and those of all others are smaller.
const PAGES_OF_ANDROID: &str = "-Wl,-z,max-page-size=16384";

/// How to put a program for Android together. It has to work anywhere in memory, and so does all of its C.
const LINK_FOR_ANDROID: &[&str] = &["-fPIE", "-pie"];

/// The same for an app. There, the program is a library with one function that others can call, as Android itself starts something in
/// Java.
const LINK_FOR_APP: &[&str] = &["-shared", "-Wl,-soname,libmain.so"];
const FUNCTIONS_OF_APP: (&str, &str) = ("app.map", "{ global: SDL_main; local: *; };\n");

/// The same for Godot. Without the last one, it would only turn out when Godot loads the library that something is missing.
const LINK_FOR_GODOT: &[&str] = &["-shared", "-Wl,-z,defs"];
const FUNCTIONS_FOR_GODOT: (&str, &str) = ("godot.map", "{ global: cns_godot; local: *; };\n");

/// What the C of such a library also gets. Other libraries have functions with the same names as ours, which must not take their place.
const OPTIONS_FOR_GODOT: &[&str] = &["-fPIC", "-fvisibility=hidden"];

/// What Android's own compiler adds by itself. The first one ends the calls of a task after an error, and the second one has
/// calculations that a processor may not know.
const PARTS_OF_ANDROID: [&str; 2] = ["libunwind.a", "libclang_rt.builtins-aarch64-android.a"];

/// How to put a program for a browser together. It has no `main`, as others call it, which Zig knows as a reactor. Zig puts the
/// stack in front of everything else, so using too much of it would never change something. C gets half of these 4 MB, and
/// the browser has most of the calls somewhere else.
const LINK_FOR_WEB: &[&str] = &[
    "-mexec-model=reactor",
    "-Wl,-z,stack-size=4194304",
    "-Wl,--strip-all",
];

/// The module that has the functions of the page, see `page.rs` in `cns-runtime`.
const MODULE: &str = "cns";

/// How to put a program for Windows together. Without the last one, Zig would write a file of its own with what a debugger wants to
/// know, which nobody has asked for. Our library says itself what it needs of Windows.
const LINK_FOR_WINDOWS: &[&str] = &["-Wl,--gc-sections", "-s"];

/// The same for an app. Without this, Windows would open a console for it. The file says what others see of the app.
const LINK_FOR_WINDOW: &str = "-Wl,--subsystem,windows";
const RESOURCES: &str = "app.res";

/// When a file for Windows was made is a part of it. With the same time for all, the same program always gives the same file.
const TIME_IN_FILES: (&str, &str) = ("SOURCE_DATE_EPOCH", "0");

/// What our library needs of macOS besides the C library, to find out whom the system trusts. Zig does not bring these, as they
/// are by Apple. The linker only has to know which functions are in them.
const FRAMEWORKS: [(&str, &str); 2] = [
    ("CoreFoundation", include_str!("macos/CoreFoundation.tbd")),
    ("Security", include_str!("macos/Security.tbd")),
];

/// How much time the C compiler may take to make a program fast.
#[derive(Clone, Copy, PartialEq)]
pub enum Speed {
    /// For what is passed on to others.
    Program,
    /// For somebody who waits for it after each change. This takes about two thirds of the time.
    Now,
}

impl Speed {
    fn option(self, file: &CFile) -> &'static str {
        // Those that never change are only made once.
        let is_common = COMMON
            .iter()
            .chain([&BARE, &FOR_GODOT])
            .any(|(name, _)| *name == file.name);
        match self {
            Speed::Now if !is_common => "-O1",
            _ => "-O2",
        }
    }
}

/// Why there is no program.
pub enum Trouble {
    /// Something in the source is wrong.
    Mistakes(Vec<Diagnostic>),
    Other(String),
}

impl From<String> for Trouble {
    fn from(message: String) -> Self {
        Trouble::Other(message)
    }
}

fn with_common(mut program: CProgram) -> CProgram {
    let for_godot = program.is_for_godot.then_some(FOR_GODOT);
    let all = COMMON.into_iter().chain(for_godot);
    program.files.extend(all.map(|(name, code)| CFile {
        name: name.to_string(),
        code: code.to_string(),
        is_own: false,
    }));
    program
}

/// Writes the C into a folder, and returns the paths of the files.
pub fn write(folder: &Path, program: CProgram) -> Result<Vec<PathBuf>, String> {
    write_all(folder, &with_common(program), &systems::library(None)?)
}

fn write_all(folder: &Path, program: &CProgram, runtime: &[u8]) -> Result<Vec<PathBuf>, String> {
    let cannot = |path: &Path, error| format!("cannot write {}: {error}", path.shown());
    fs::create_dir_all(folder).map_err(|error| cannot(folder, error))?;
    let code = program.files.iter();
    let code = code.map(|file| (format!("{}.c", file.name), file.code.as_bytes()));
    let (name, places) = PLACES;
    let bare = [
        (format!("{}.c", BARE.0), BARE.1.as_bytes()),
        (name.to_string(), places.as_bytes()),
    ];
    let bare = bare.into_iter().filter(|_| !program.limits.has_system);
    let for_godot = ("cns_godot.h".to_string(), HEADER_FOR_GODOT.as_bytes());
    let for_godot = program.is_for_godot.then_some(for_godot);
    let others = [
        ("cns.h".to_string(), HEADER.as_bytes()),
        ("cns_runtime.o".to_string(), runtime),
    ];
    let others = others.into_iter().chain(for_godot);
    let mut paths = Vec::new();
    for (name, content) in code.chain(others).chain(bare) {
        let path = folder.join(name);
        fs::write(&path, content).map_err(|error| cannot(&path, error))?;
        paths.push(path);
    }
    Ok(paths)
}

/// Compiles the C into a program at `out`, for this system or another one. The libraries for that can be in a folder. If it is an app,
/// that only changes something on Windows. Gives the paths of all files.
pub fn build(
    mut program: CProgram,
    sources: &Sources,
    system: Option<&'static System>,
    app: Option<&App>,
    others: Option<&Folder>,
    out: &Path,
) -> Result<Vec<PathBuf>, Trouble> {
    if out.is_dir() {
        let message = format!("{} is a folder; name another file with -o", out.shown());
        return Err(Trouble::Other(message));
    }
    let system = system.or_else(systems::usual);
    let app = app.filter(|_| system.is_some_and(System::is_windows));
    // If something is wrong with the icon, nobody has to wait for the C compiler first.
    let icons = app.map(app::for_windows).transpose()?;
    let resources = app.zip(icons).map(|(app, icons)| {
        put_window_around(&mut program, app);
        resources::with(app, &icons)
    });
    let mut compiler = Compiler::new(program.limits.has_system, system)?;
    if app.is_some() {
        compiler.form = Form::App;
    }
    let cache = Cache::open(&compiler);
    let mut builder = Builder::new(program, sources, compiler, others, Speed::Program)?;
    builder.resources = resources;
    builder.build(cache.as_ref(), out)?;
    let mut paths = vec![out.to_path_buf()];
    paths.extend(builder.libraries.put_next_to(out)?);
    Ok(paths)
}

/// Adds what an app for Windows has around its program.
fn put_window_around(program: &mut CProgram, app: &App) {
    for file in &mut program.files {
        if file.code.contains("\nint main(") {
            file.code.insert_str(0, NAME_OF_MAIN);
        }
    }
    // Windows has 16 bits for each letter, and C knows every one of them by its number.
    let title = app.title.encode_utf16();
    let title: String = title.map(|letter| format!("\\x{letter:04x}")).collect();
    program.files.push(CFile {
        name: WINDOW.0.to_string(),
        code: format!("#define CNS_APP L\"{title}\"\n{}", WINDOW.1),
        is_own: false,
    });
}

/// Compiles the C into a library for Godot. If it is the same as the one that is there, that stays: an editor that is open would load
/// each new one again.
pub fn build_library(
    program: CProgram,
    sources: &Sources,
    system: Option<&'static System>,
    others: Option<&Folder>,
    out: &Path,
) -> Result<(), Trouble> {
    let mut compiler = Compiler::new(program.limits.has_system, system)?;
    compiler.form = Form::Godot;
    let cache = Cache::open(&compiler);
    let builder = Builder::new(program, sources, compiler, others, Speed::Program)?;
    builder.libraries.put_next_to(out)?;
    // Godot may have loaded the one from before, so nobody may write into that. An open editor does not look into a folder like this.
    let folder = out.with_file_name(format!(".new-{}", std::process::id()));
    let new = folder.join(out.file_name().unwrap_or_default());
    let cannot = |error| Trouble::Other(format!("cannot write {}: {error}", out.shown()));
    fs::create_dir(&folder).map_err(cannot)?;
    let made = builder.build(cache.as_ref(), &new).and_then(|()| {
        let is_same = match (fs::read(&new), fs::read(out)) {
            (Ok(new), Ok(known)) => new == known,
            _ => false,
        };
        match is_same {
            true => Ok(()),
            false => {
                make_room(out);
                fs::rename(&new, out).map_err(cannot)
            }
        }
    });
    let _ = fs::remove_dir_all(&folder);
    made
}

/// Compiles the C into a page for browsers. It goes into a folder, together with what TVs have to know if it is an app. The libraries
/// can be in the folder `others`. If it is no app, `name` is its title. Gives the paths of all files.
pub fn build_page(
    program: CProgram,
    sources: &Sources,
    app: Option<&App>,
    name: &str,
    others: Option<&Folder>,
    folder: &Path,
) -> Result<Vec<PathBuf>, Trouble> {
    if folder.is_file() {
        let shown = folder.shown();
        let message =
            format!("{shown} is a file, and a page needs a folder; name another one with -o");
        return Err(Trouble::Other(message));
    }
    // If something is wrong with the icon, nobody has to wait for the C compiler first.
    let mut files = app.map_or(Ok(Vec::new()), app::files)?;

    let compiler = Compiler::new(program.limits.has_system, Some(&WEB))?;
    let cache = Cache::open(&compiler);
    let builder = Builder::new(program, sources, compiler, others, Speed::Program)?;
    let temporary = TemporaryFolder::new(false);
    let linked = temporary.new_path();
    let linked = linked.map_err(|error| format!("cannot make a temporary folder: {error}"))?;
    builder.build(cache.as_ref(), &linked)?;
    let program = fs::read(&linked).map_err(|error| format!("cannot read the program: {error}"))?;
    let scripts = &builder.libraries.scripts;
    let modules = scripts.iter().map(|script| script.name.as_str());
    let modules: Vec<&str> = modules.chain([MODULE]).collect();
    let program = webassembly::for_old_browsers(&program, &modules);
    let program = program.map_err(|why| format!("this program cannot run in a browser: {why}"))?;

    let title = app.map_or(name, |app| &app.title);
    let page = page::with(&program, title, app.is_some(), scripts);
    files.insert(0, ("index.html", page.into_bytes()));
    let cannot = |path: &Path, error| format!("cannot write {}: {error}", path.shown());
    fs::create_dir_all(folder).map_err(|error| cannot(folder, error))?;
    let mut paths = Vec::new();
    for (name, content) in files {
        let path = folder.join(name);
        fs::write(&path, content).map_err(|error| cannot(&path, error))?;
        paths.push(path);
    }
    Ok(paths)
}

/// Compiles the C into an app for Android, with SDL and the libraries in it that the program calls.
pub fn build_app(
    mut program: CProgram,
    sources: &Sources,
    system: &'static System,
    about: &App,
    others: Option<&Folder>,
    out: &Path,
) -> Result<(), Trouble> {
    if out.is_dir() {
        let message = format!("{} is a folder; name another file with -o", out.shown());
        return Err(Trouble::Other(message));
    }
    // If something of this is wrong, nobody has to wait for the C compiler first.
    let pictures = app::for_android(about)?;
    let sdl = systems::sdl()?;
    let place = key::place().map_err(|error| error.to_string())?;
    let key = Key::find(&place).map_err(|error| error.to_string())?;

    // The log shows the last part of the id, which only has letters and digits.
    let name = about.id.rsplit('.').next().unwrap_or_default();
    program.files.push(CFile {
        name: APP.0.to_string(),
        code: format!("#define CNS_APP \"{name}\"\n{}", APP.1),
        is_own: false,
    });
    let uses_network = program.uses_network;
    let mut compiler = Compiler::new(program.limits.has_system, Some(system))?;
    compiler.form = Form::App;
    let cache = Cache::open(&compiler);
    let builder = Builder::new(program, sources, compiler, others, Speed::Program)?;
    let temporary = TemporaryFolder::new(false);
    let linked = temporary.new_path();
    let linked = linked.map_err(|error| format!("cannot make a temporary folder: {error}"))?;
    builder.build(cache.as_ref(), &linked)?;

    let read = |path: &Path| {
        fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.shown()))
    };
    let mut libraries = vec![
        apk::File::library("libmain.so", read(&linked)?),
        apk::File::library(systems::SDL, read(&sdl.join(systems::SDL))?),
    ];
    for path in &builder.libraries.others {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        libraries.push(apk::File::library(&name, read(path)?));
    }
    let code = read(&sdl.join("classes.dex"))?;
    let key = match key {
        Some(key) => key,
        None => {
            let (key, is_new) = Key::open(&place).map_err(|error| error.to_string())?;
            // Nobody would hear of it later, even if something goes wrong after this.
            if is_new {
                println!(
                    "made a key for your apps: {}\nKeep a copy of it. A phone only takes a new version of an app if it is signed \
                     with the same key.",
                    place.shown()
                );
            }
            key
        }
    };
    let app = apk::with(about, pictures, uses_network, code, libraries, &key);
    let app = app.map_err(|error| error.to_string())?;
    fs::write(out, app).map_err(|error| format!("cannot write {}: {error}", out.shown()))?;
    Ok(())
}

/// Compiles the C and starts the program, which takes the place of this one. It is kept, so if nothing has changed, it
/// starts at once. `name` is what the program is known by. One without a system starts in QEMU.
pub fn run(
    program: CProgram,
    sources: &Sources,
    name: &Path,
    folder: Option<&Folder>,
    args: &[String],
) -> Result<u8, Trouble> {
    let (limits, uses_computer) = (program.limits, program.uses_computer);
    let compiler = Compiler::new(limits.has_system, None)?;
    let cache = Cache::open(&compiler);
    let builder = Builder::new(program, sources, compiler, folder, Speed::Now)?;
    let temporary = TemporaryFolder::new(false);
    let path = match &cache {
        Some(cache) => {
            let path = cache.program(name);
            let path = path.map_err(|error| format!("cannot keep the program: {error}"))?;
            let made_from = path.with_extension("from");
            let from = builder.name(cache);
            let is_same = |known: String| known == from;
            if !path.is_file() || !fs::read_to_string(&made_from).is_ok_and(is_same) {
                let _ = fs::remove_file(&made_from);
                // Somebody may still run the one from before.
                let new = path.with_extension(format!("{}.part", std::process::id()));
                let built = builder.build(Some(cache), &new);
                let moved = built.and_then(|()| {
                    make_room(&path);
                    let moved = fs::rename(&new, &path);
                    moved.map_err(|error| {
                        Trouble::Other(format!("cannot keep the program: {error}"))
                    })
                });
                if moved.is_err() {
                    let _ = fs::remove_file(&new);
                }
                moved?;
                let _ = fs::write(&made_from, from);
            }
            // These can change without the program.
            builder.libraries.put_next_to(&path)?;
            path
        }
        None => {
            let path = temporary.new_path();
            let path = path.map_err(|error| format!("cannot make a temporary folder: {error}"))?;
            let path = path.with_extension(env::consts::EXE_EXTENSION);
            builder.build(None, &path)?;
            builder.libraries.put_next_to(&path)?;
            path
        }
    };
    if !limits.has_system {
        return Ok(emulate(&path, limits.memory, uses_computer)?);
    }
    let mut command = Command::new(&path);
    command.args(args);
    let cannot = |error| Trouble::Other(format!("cannot start the program: {error}"));
    if cache.is_some() {
        return Err(cannot(instead::start(command)));
    }
    let status = command.status().map_err(cannot)?;
    let code = status.code().and_then(|code| u8::try_from(code).ok());
    Ok(code.unwrap_or(1))
}

/// Windows does not replace a program that runs, nor a library that one uses. But these can get another name.
fn make_room(path: &Path) {
    if !cfg!(windows) {
        return;
    }
    let entries = path.parent().and_then(|folder| fs::read_dir(folder).ok());
    for entry in entries.into_iter().flatten().flatten() {
        let old = entry.path();
        // Each has the number of the `cns` that has made room. Removing it fails as long as somebody still uses it.
        let before = old.with_extension("").with_extension("");
        if old.extension().is_some_and(|end| end == "old") && before == path.with_extension("") {
            let _ = fs::remove_file(old);
        }
    }
    if fs::remove_file(path).is_err() && path.exists() {
        let old = path.with_extension(format!("{}.old", std::process::id()));
        let _ = fs::rename(path, old);
    }
}

/// How much more memory QEMU gets than the program says. The program itself has to be there too, and what comes before it.
const MORE_MEMORY: usize = 32 << 20;

const QEMU: &str = "qemu-system-x86_64";

/// How QEMU can show a window here, if it can.
fn window() -> Option<&'static str> {
    let has_screen = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if !["WAYLAND_DISPLAY", "DISPLAY"].into_iter().any(has_screen) {
        return None;
    }
    let known = Command::new(QEMU)
        .args(["-display", "help"])
        .output()
        .ok()?;
    let known = String::from_utf8_lossy(&known.stdout);
    let mut wanted = ["gtk", "sdl"].into_iter();
    wanted.find(|name| known.lines().any(|line| line.trim() == *name))
}

/// Starts a program without a system in QEMU, and gives its exit code. Its serial port is this terminal. If it uses the
/// computer itself, somebody may want to see its screen and use the keyboard, so there is a window.
fn emulate(program: &Path, memory: usize, uses_computer: bool) -> Result<u8, String> {
    let window = if uses_computer { window() } else { None };
    let mut command = Command::new(QEMU);
    // With this, the program runs on this processor as it is, and otherwise more slowly.
    let is_fast = fs::File::options().read(true).write(true).open("/dev/kvm");
    command.args(["-accel", if is_fast.is_ok() { "kvm" } else { "tcg" }]);
    command.args(["-cpu", "max", "-nic", "none", "-no-reboot"]);
    command.args(["-display", window.unwrap_or("none")]);
    command.args(["-serial", "stdio", "-monitor", "none"]);
    // This is how the program can end QEMU, see `cns_bare.c`.
    command.args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"]);
    command.args(["-m", &format!("{}k", (memory + MORE_MEMORY) >> 10)]);
    command.arg("-kernel").arg(program);
    let status = command.status().map_err(|error| match error.kind() {
        ErrorKind::NotFound => format!(
            "a program without a system runs in QEMU, and there is no `{QEMU}`. Install it, as with \
             `sudo dnf install qemu-system-x86` or `sudo apt install qemu-system-x86`"
        ),
        _ => format!("cannot start `{QEMU}`: {error}"),
    })?;
    match status.code() {
        // See `_exit` there.
        Some(255) => Ok(0),
        // Somebody has closed the window.
        Some(0) if window.is_some() => Ok(0),
        Some(code) if code & 1 == 1 && code > 1 => Ok((code >> 1) as u8),
        _ => Err("QEMU has ended, but not because of the program".to_string()),
    }
}

/// What a program is made from.
struct Builder {
    program: CProgram,
    libraries: Libraries,
    /// The functions that are in Rust.
    runtime: Cow<'static, [u8]>,
    /// What others see of an app for Windows, as a file for the linker.
    resources: Option<Vec<u8>>,
    compiler: Compiler,
    speed: Speed,
}

impl Builder {
    fn new(
        program: CProgram,
        sources: &Sources,
        compiler: Compiler,
        others: Option<&Folder>,
        speed: Speed,
    ) -> Result<Self, Trouble> {
        let runtime = systems::library(compiler.system)?;
        // So that this is not said about a library first.
        if !program.libraries.is_empty() {
            compiler.version()?;
        }
        let libraries = libraries::find(&program.libraries, sources, &compiler, others);
        let libraries = libraries.map_err(Trouble::Mistakes)?;
        Ok(Builder {
            program: with_common(program),
            libraries,
            runtime,
            resources: None,
            compiler,
            speed,
        })
    }

    fn build(&self, cache: Option<&Cache>, out: &Path) -> Result<(), Trouble> {
        let temporary = TemporaryFolder::new(false);
        let folder = temporary.new_path();
        let folder = folder.map_err(|error| format!("cannot make a temporary folder: {error}"))?;
        write_all(&folder, &self.program, &self.runtime)?;
        if let Some(resources) = &self.resources {
            let written = fs::write(folder.join(RESOURCES), resources);
            written.map_err(|error| format!("cannot write a temporary file: {error}"))?;
        }
        self.libraries.link_into(&folder)?;
        if !self.program.limits.has_system {
            self.hide(&folder, cache)?;
        }
        let objects = self.compile(&folder, cache)?;
        let mut linked = self.link(&objects, &folder, out);
        if linked.is_err() && cache.is_some() {
            // Something may have damaged what was kept, such as a power cut. So this makes all of it
            // again. The library is the one from before `hide`.
            write_all(&folder, &self.program, &self.runtime)?;
            if !self.program.limits.has_system {
                self.hide(&folder, None)?;
            }
            let objects = self.compile(&folder, None)?;
            linked = self.link(&objects, &folder, out);
            if let (Ok(()), Some(cache)) = (&linked, cache) {
                for (file, object) in self.program.files.iter().zip(&objects) {
                    cache.keep(&cache.path(file, self.speed), object);
                }
            }
        }
        linked.map_err(|said| {
            let wrong = libraries::not_linked(&said, &self.program.libraries);
            match wrong.is_empty() {
                true => Trouble::Other(said),
                false => Trouble::Mistakes(wrong),
            }
        })
    }

    fn link(&self, objects: &[PathBuf], folder: &Path, out: &Path) -> Result<(), String> {
        self.compiler.link(objects, folder, &self.libraries, out)
    }

    /// Puts the library and what there is instead of a system into one object file, in the place of the library.
    /// After that, nobody else sees what `cns_bare.c` hides.
    fn hide(&self, folder: &Path, cache: Option<&Cache>) -> Result<(), String> {
        let bare = CFile {
            name: BARE.0.to_string(),
            code: BARE.1.to_string(),
            is_own: false,
        };
        let path = cache.map(|cache| {
            let mut all = cache.common.clone();
            add(&mut all, &self.runtime);
            add(&mut all, BARE.1.as_bytes());
            cache.folder.join(hex(all.finish().as_ref()) + ".o")
        });
        let runtime = folder.join("cns_runtime.o");
        let made = kept(cache, path, || {
            let object = self.compiler.compile(&bare, self.speed, folder)?;
            let hidden = BARE.1.split("CNS_HIDDEN(").skip(1);
            let hidden = hidden.map(|rest| rest.split(')').next().unwrap_or_default());
            let both = folder.join("cns_both.o");
            let mut command = self.compiler.command();
            command.args(["-r", "-nostdlib", "-Wl,--unique"]);
            // The definition in `CNS_HIDDEN` itself has another name.
            for name in hidden
                .filter(|name| *name != "name")
                .collect::<BTreeSet<_>>()
            {
                command.arg(format!("-Wl,--wrap={name}"));
            }
            command.arg(&runtime).arg(object).arg("-o").arg(&both);
            self.compiler.run(command)?;
            Ok(both)
        })?;
        fs::copy(made, runtime)
            .map(drop)
            .map_err(|error| format!("cannot copy the library: {error}"))
    }

    /// Gives all object files. First come those of the program.
    fn compile(&self, folder: &Path, cache: Option<&Cache>) -> Result<Vec<PathBuf>, String> {
        let (files, others) = (&self.program.files, &self.libraries.files);
        let one = |i: usize| match files.get(i) {
            Some(file) => {
                let path = cache.map(|cache| cache.path(file, self.speed));
                kept(cache, path, || {
                    self.compiler.compile(file, self.speed, folder)
                })
            }
            None => {
                let file = &others[i - files.len()];
                let path = cache
                    .map(|cache| cache.path_of_other(file, &self.compiler))
                    .transpose()?;
                let object = folder.join(format!("other_{i}.o"));
                kept(cache, path, || self.compiler.compile_other(file, &object))
            }
        };
        at_once(files.len() + others.len(), one)
    }

    /// Something that is different whenever the program would be.
    fn name(&self, cache: &Cache) -> String {
        let files = self.program.files.iter();
        let own = files.map(|file| cache.path(file, self.speed));
        let others = self.libraries.files.iter();
        let others = others.map(|file| {
            cache
                .path_of_other(file, &self.compiler)
                .unwrap_or_default()
        });
        let all = own.chain(others).map(|path| path.display().to_string());
        // `cns` itself has a part of the program in it.
        let runtime = digest::digest(&digest::SHA256, &self.runtime);
        let bare = [BARE.1, PLACES.1].concat();
        let bare = digest::digest(&digest::SHA256, bare.as_bytes());
        let all = all.chain([hex(runtime.as_ref()), hex(bare.as_ref())]);
        all.chain(self.libraries.args.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Gives what was made before at this path, or makes and keeps it.
fn kept(
    cache: Option<&Cache>,
    path: Option<PathBuf>,
    make: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    let (Some(cache), Some(path)) = (cache, path) else {
        return make();
    };
    if cache.find(&path) {
        return Ok(path);
    }
    let made = make()?;
    cache.keep(&path, &made);
    Ok(made)
}

/// Does something for each number up to `count`, several at a time.
fn at_once(
    count: usize,
    one: impl Fn(usize) -> Result<PathBuf, String> + Sync,
) -> Result<Vec<PathBuf>, String> {
    let next = AtomicUsize::new(0);
    let results: Vec<_> = (0..count).map(|_| Mutex::new(None)).collect();
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(count) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    let result = one(i);
                    if result.is_err() {
                        // The others would only take time.
                        next.store(count, Ordering::Relaxed);
                    }
                    *results[i].lock().unwrap() = Some(result);
                }
            });
        }
    });
    let results = results.into_iter();
    let mut results: Vec<_> = results
        .filter_map(|result| result.into_inner().unwrap())
        .collect();
    if let Some(at) = results.iter().position(Result::is_err) {
        results.swap(0, at);
    }
    results.into_iter().collect()
}

/// The C compiler of this computer, or one that makes programs for another system.
pub struct Compiler {
    program: String,
    /// What comes before all other arguments.
    args: Vec<String>,
    /// Whether the program has one.
    pub has_system: bool,
    /// The one that the program is for, if somebody has named it. Then nothing on this computer belongs to it.
    pub system: Option<&'static System>,
    /// For Zig, if that is Android.
    android: Option<Android>,
    /// What the program becomes.
    pub form: Form,
}

/// What others make of a program.
#[derive(Clone, Copy, PartialEq)]
pub enum Form {
    /// It starts by itself.
    Program,
    /// A part of an app for Android, or an app for Windows.
    App,
    /// A library that Godot loads.
    Godot,
}

/// The headers and all else that Zig does not have for Android.
struct Android {
    folder: PathBuf,
    /// Tells Zig where they are. This has whole paths in it, so it is only made when somebody needs it.
    for_zig: PathBuf,
    /// Removes that at the end. Several threads compile at once, and none of them needs this.
    _temporary: Mutex<TemporaryFolder>,
}

impl Android {
    fn open() -> Result<Self, String> {
        let folder = systems::android()?;
        let temporary = TemporaryFolder::new(false);
        let written = temporary.new_path().and_then(|path| {
            fs::write(&path, cns_library::android_for_zig(&folder))?;
            Ok(path)
        });
        let for_zig = written.map_err(|error| format!("cannot make a temporary file: {error}"))?;
        Ok(Android {
            folder,
            for_zig,
            _temporary: Mutex::new(temporary),
        })
    }
}

impl Compiler {
    fn new(has_system: bool, system: Option<&'static System>) -> Result<Self, String> {
        if !has_system && system.is_some() {
            let message = "a program without a system is not for one, so leave out --for";
            return Err(message.to_string());
        }
        if !has_system && !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return Err(
                "a program without a system is for processors by Intel and AMD, and can only be \
                 built on a computer with one of them and Linux"
                    .to_string(),
            );
        }
        let system = system.or_else(systems::usual);
        let named = env::var("CC").unwrap_or_default();
        let is_named = !named.trim().is_empty();
        let usual = if system.is_some() { "zig cc" } else { "cc" };
        let mut words = if is_named { &named } else { usual }.split_whitespace();
        let mut compiler = Compiler {
            program: words.next().unwrap_or(usual).to_string(),
            args: words.map(str::to_string).collect(),
            has_system,
            system,
            android: None,
            form: Form::Program,
        };
        if !has_system && compiler.is_zig() {
            return Err(
                "a program without a system needs GCC, and `CC` names Zig; leave out `CC`"
                    .to_string(),
            );
        }
        let says = |start: &[&str]| {
            let is_it = |arg: &String| start.iter().any(|start| arg.starts_with(start));
            compiler.args.iter().any(is_it)
        };
        let (says_which, says_where) = (says(&["-mcpu", "-march"]), says(&["-target", "--target"]));
        if compiler.is_zig() && !says_which {
            // Otherwise, the program would only start on a computer that has all that the processor of this one can do.
            let every = system.map_or(EVERY_PROCESSOR.to_string(), System::processor);
            compiler.args.push(every);
        }
        if let Some(system) = system {
            let only_with_zig = match system {
                system if system.is_web() => Some("a browser"),
                system if system.is_windows() => Some("Windows"),
                _ => None,
            };
            if let (Some(what), false) = (only_with_zig, compiler.is_zig()) {
                return Err(format!(
                    "a program for {what} needs Zig, and `CC` names `{}`; leave out `CC`",
                    compiler.program
                ));
            }
            if compiler.is_zig() && !says_where {
                let target = ["-target", system.zig];
                compiler.args.extend(target.map(str::to_string));
            } else {
                compiler.has_to_be_for(system)?;
            }
            if compiler.is_zig() && system.is_android() {
                compiler.android = Some(Android::open()?);
            }
        }
        Ok(compiler)
    }

    /// Somebody has named a compiler. If it is for another system, the linker would say something that nobody
    /// understands, or there would be a program that does not start.
    fn has_to_be_for(&self, system: &System) -> Result<(), String> {
        let mut ask = self.command();
        // All names that it knows before a program has any. This header is everywhere, and with it, the C library has
        // said which one it is.
        let nothing = if cfg!(windows) { "NUL" } else { "/dev/null" };
        ask.args(["-E", "-dM", "-include", "limits.h", "-x", "c", nothing]);
        let known = self.run(ask)?.stdout;
        let known = String::from_utf8_lossy(&known);
        let has = |name: &str| {
            let mut lines = known.lines();
            lines.any(|line| line.split(' ').nth(1) == Some(name))
        };
        let processors = [("__x86_64__", "x86_64"), ("__aarch64__", "arm64")];
        let processor = processors.iter().find(|(name, _)| has(name));
        let found = match processor {
            None if has("__wasm32__") => WEB.name.to_string(),
            Some((_, processor)) if has("__ANDROID__") => format!("android-{processor}"),
            Some((_, processor)) if has("__linux__") => format!("linux-{processor}"),
            Some((_, processor)) if has("__APPLE__") => format!("macos-{processor}"),
            _ => "another system".to_string(),
        };
        let (compiler, wanted) = (&self.program, system.name);
        let mut instead = "Leave out `CC` to use Zig".to_string();
        if system.is_linux() {
            let example = system.rust.replace("-unknown", "");
            instead += &format!(", or name another one, such as `CC={example}-gcc`");
        } else if system.is_android() {
            instead += ", or name the one by Google, such as `CC=aarch64-linux-android29-clang`";
        }
        if found != wanted {
            return Err(format!(
                "`{compiler}` makes programs for {found}, and not for {wanted}. {instead}"
            ));
        }
        if system.is_linux() && !has("__GLIBC__") {
            return Err(format!(
                "`{compiler}` makes programs for {wanted}, but without the C library glibc. {instead}"
            ));
        }
        Ok(())
    }

    /// Zig is another language, but `zig cc` is also Clang, with the headers and libraries of many systems.
    pub fn is_zig(&self) -> bool {
        let name = Path::new(&self.program).file_stem();
        name == Some("zig".as_ref()) && self.args.first().is_some_and(|arg| arg == "cc")
    }

    /// Whether programs and libraries for this system are files as on Linux.
    pub fn is_like_linux(&self) -> bool {
        match self.system {
            Some(system) => system.is_like_linux(),
            None => cfg!(target_os = "linux"),
        }
    }

    /// Whether it is for browsers.
    pub fn is_for_web(&self) -> bool {
        self.system.is_some_and(System::is_web)
    }

    pub fn is_for_windows(&self) -> bool {
        self.system.is_some_and(System::is_windows)
    }

    /// The options for the C of the program, or for that of somebody else.
    fn options(&self, own: bool) -> Vec<&'static str> {
        let options = if own { OPTIONS } else { OPTIONS_FOR_OTHERS };
        let bare = (!self.has_system).then_some(OPTIONS_WITHOUT_SYSTEM);
        let mut options = [options, bare.unwrap_or_default()].concat();
        if self.is_for_web() {
            // An error always ends all of such a program, and there is no debugger that could read its lines.
            options.retain(|option| !["-fexceptions", "-g1"].contains(option));
        } else if self.is_for_windows() {
            options.retain(|option| *option != "-g1");
        }
        if self.form == Form::Godot {
            options.extend(OPTIONS_FOR_GODOT);
        } else if self.system.is_some_and(System::is_android) {
            options.push("-fPIC");
        }
        options
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        if let Some(android) = &self.android {
            command.env("ZIG_LIBC", &android.for_zig);
        }
        command
    }

    fn compile(&self, file: &CFile, speed: Speed, folder: &Path) -> Result<PathBuf, String> {
        let object = folder.join(format!("{}.o", file.name));
        let mut command = self.command();
        command
            .arg(speed.option(file))
            .args(self.options(true))
            // The folder is another one each time, and should not show in the program.
            .arg(format!("-fdebug-prefix-map={}=cns", folder.display()));
        // A debugger looks for the source from here. The rest has none.
        if let (false, Ok(here)) = (file.is_own, env::current_dir()) {
            command.arg(format!("-fdebug-prefix-map={}=cns", here.display()));
        }
        if file.name == BARE.0 {
            command.args(OPTIONS_FOR_BARE);
        }
        command
            .arg("-c")
            .arg(folder.join(format!("{}.c", file.name)));
        command.arg("-o").arg(&object);
        self.run(command)?;
        Ok(object)
    }

    /// Compiles a C file that somebody has written. What the compiler says about it is shown.
    fn compile_other(&self, file: &Path, object: &Path) -> Result<PathBuf, String> {
        let mut command = self.command();
        command.args(self.options(false)).arg("-c").arg(file);
        command.arg("-o").arg(object);
        let said = self.run(command)?.stderr;
        eprint!("{}", String::from_utf8_lossy(&said));
        Ok(object.to_path_buf())
    }

    /// What it says about itself.
    fn version(&self) -> Result<Vec<u8>, String> {
        let mut version = self.command();
        if self.is_zig() {
            // It also knows `zig cc --version`. But with a target for macOS, that empties the file `a.o` in the current
            // folder, or makes one.
            version = Command::new(&self.program);
            version.arg("version");
        } else {
            version.arg("--version");
        }
        Ok(self.run(version)?.stdout)
    }

    fn link(
        &self,
        objects: &[PathBuf],
        folder: &Path,
        libraries: &Libraries,
        out: &Path,
    ) -> Result<(), String> {
        let mut command = self.command();
        command.args(objects).arg(folder.join("cns_runtime.o"));
        if !self.has_system {
            command.args(LINK_WITHOUT_SYSTEM).arg("-T");
            command.arg(folder.join(PLACES.0));
        }
        // HTTP and databases take up much more than everything else. Without them, a program does
        // not have to contain that.
        if self.is_for_web() {
            command.args(LINK_FOR_WEB);
        } else if self.is_like_linux() {
            command.arg("-Wl,--gc-sections");
            let is_android = self.system.is_some_and(System::is_android);
            if is_android {
                command.arg(PAGES_OF_ANDROID);
            }
            let (args, functions) = match self.form {
                Form::Program if is_android => (LINK_FOR_ANDROID, None),
                Form::Program => (&[][..], None),
                Form::App => (LINK_FOR_APP, Some(FUNCTIONS_OF_APP)),
                Form::Godot => (LINK_FOR_GODOT, Some(FUNCTIONS_FOR_GODOT)),
            };
            command.args(args);
            if let Some((name, functions)) = functions {
                let path = folder.join(name);
                let written = fs::write(&path, functions);
                written.map_err(|error| format!("cannot write to {}: {error}", path.shown()))?;
                command.arg(format!("-Wl,--version-script={}", path.display()));
            }
            if self.form == Form::App {
                command.arg(systems::sdl()?.join(systems::SDL)).arg("-llog");
            }
        } else if self.is_for_windows() {
            command.args(LINK_FOR_WINDOWS);
            match self.form {
                Form::Program => {}
                Form::App => {
                    command.arg(LINK_FOR_WINDOW).arg(folder.join(RESOURCES));
                }
                Form::Godot => {
                    command.arg("-shared");
                }
            }
            let (name, time) = TIME_IN_FILES;
            if env::var_os(name).is_none() {
                command.env(name, time);
            }
        } else {
            if self.form == Form::Godot {
                // Without a name, it would get its path on this computer.
                let name = out.file_name().unwrap_or_default().display();
                command.arg("-shared");
                command.arg(format!("-Wl,-install_name,@rpath/{name}"));
                // Zig cannot do this. A library looks into itself first there, so no other one can take the place of its functions.
                if !self.is_zig() {
                    command.arg("-Wl,-exported_symbol,_cns_godot");
                }
            }
            command.args(["-Wl,-dead_strip", "-Wl,-dead_strip_dylibs"]);
            for (name, functions) in FRAMEWORKS {
                if self.is_zig() {
                    let place = folder.join(format!("{name}.framework"));
                    let written = fs::create_dir(&place).and_then(|()| {
                        let file = place.join(format!("{name}.tbd"));
                        fs::write(file, functions)
                    });
                    written
                        .map_err(|error| format!("cannot write to {}: {error}", place.shown()))?;
                    command.arg(format!("-F{}", folder.display()));
                }
                command.args(["-framework", name]);
            }
        }
        if !libraries.others.is_empty() {
            command.arg("-L").arg(folder);
            // What they need themselves only has to be there when the program starts. That can be a newer Linux.
            command.arg("-Wl,--allow-shlib-undefined");
        }
        command.args(&libraries.args).arg("-o").arg(out);
        if self.has_system {
            command.arg("-lm");
        }
        if let Some(android) = &self.android {
            let parts = android.folder.join("lib");
            // Without the first one, Zig would look for a C library that becomes a part of the program.
            command.arg("-dynamic");
            command.arg(format!("-L{}", parts.display()));
            command.args(PARTS_OF_ANDROID.map(|part| parts.join(part)));
        } else if self.is_zig() && !self.is_for_web() {
            // This is what ends the calls of a task after an error. Others add it by themselves.
            command.arg("-lunwind");
        }
        let output = self.run(command)?;
        let said = String::from_utf8_lossy(&output.stderr);
        // The linker for WebAssembly knows the types of all functions. For it, this is only a warning, but such a call would stop the
        // program.
        match self.is_for_web() && said.contains(OTHER_TYPES) {
            true => Err(said.into_owned()),
            false => Ok(()),
        }
    }

    fn run(&self, mut command: Command) -> Result<Output, String> {
        let compiler = &self.program;
        let output = command.output().map_err(|error| match (error.kind(), self.system) {
            (ErrorKind::NotFound, Some(system)) if !self.is_zig() => format!(
                "there is no `{compiler}`, which `CC` names as the C compiler for {}. Leave out `CC` to \
                 use Zig",
                system.name
            ),
            (ErrorKind::NotFound, Some(system)) => {
                let who = match system {
                    system if system.is_web() => "programs for a browser",
                    system if systems::is_own(system) => "native programs",
                    _ => "programs for another system",
                };
                let other = match system.is_web() || system.is_windows() {
                    true => String::new(),
                    false => format!(
                        ". If you have another compiler for {}, name it in the variable CC",
                        system.name
                    ),
                };
                format!(
                    "{who} need Zig as their C compiler, and there is no `{compiler}`. It is one download from \
                     https://ziglang.org/download, and `cns` was tried with version {ZIG}{other}"
                )
            }
            (ErrorKind::NotFound, None) => format!(
                "native programs need a C compiler, and there is no `{compiler}`. Install one, \
                 as with `sudo dnf install gcc` or `sudo apt install gcc`, or name one in the \
                 variable CC"
            ),
            _ => format!("cannot start `{compiler}`: {error}"),
        })?;
        if output.status.success() {
            return Ok(output);
        }
        let said = String::from_utf8_lossy(&output.stderr);
        let said = format!("`{compiler}` failed:\n{}", said.trim_end());
        Err(match self.other_zig() {
            Some(version) => {
                format!("{said}\nThis is Zig {version}, and `cns` was tried with {ZIG}")
            }
            None => said,
        })
    }

    /// Its version, if nobody has tried this one. Until 1.0, each can change how `zig cc` works.
    fn other_zig(&self) -> Option<String> {
        if !self.is_zig() {
            return None;
        }
        let output = Command::new(&self.program).arg("version").output().ok()?;
        let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (output.status.success() && version != ZIG).then_some(version)
    }
}

/// The object files from before. Each has a name that is made from everything it depends on, so
/// what is there is always right.
struct Cache {
    folder: PathBuf,
    /// What all of them depend on, apart from the C itself.
    common: digest::Context,
}

/// How long an object file stays that nobody uses.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// How often to look for old ones.
const TIDIED: Duration = Duration::from_secs(24 * 60 * 60);

impl Cache {
    /// Gives nothing if there is no place for it. Then programs are built without it.
    fn open(compiler: &Compiler) -> Option<Self> {
        let folder = match env::var_os("XDG_CACHE_HOME").map(PathBuf::from) {
            Some(folder) if folder.is_absolute() => folder,
            _ if cfg!(windows) => PathBuf::from(env::var_os("LOCALAPPDATA")?),
            _ => env::home_dir()?.join(".cache"),
        };
        let folder = folder.join("cns").join("native");
        fs::create_dir_all(&folder).ok()?;
        // Another version of the compiler can make something else.
        let version = compiler.version().ok()?;

        let mut common = digest::Context::new(&digest::SHA256);
        let options = compiler.options(true).join(" ");
        let words = format!("{} {}", compiler.program, compiler.args.join(" "));
        for part in [
            &version,
            words.as_bytes(),
            options.as_bytes(),
            HEADER.as_bytes(),
        ] {
            add(&mut common, part);
        }
        if compiler.form == Form::Godot {
            add(&mut common, HEADER_FOR_GODOT.as_bytes());
        }
        let cache = Cache { folder, common };
        // It is no problem if this does not work.
        let _ = cache.tidy();
        Some(cache)
    }

    fn path(&self, file: &CFile, speed: Speed) -> PathBuf {
        let mut all = self.common.clone();
        add(&mut all, speed.option(file).as_bytes());
        // The names of source files are relative to this.
        let here = env::current_dir().ok().filter(|_| file.is_own);
        let here = here.unwrap_or_default();
        add(&mut all, here.as_os_str().as_encoded_bytes());
        add(&mut all, file.code.as_bytes());
        self.folder.join(hex(all.finish().as_ref()) + ".o")
    }

    /// The same for a C file that somebody has written. It can include others, so what counts is what the
    /// compiler gets after that.
    fn path_of_other(&self, file: &Path, compiler: &Compiler) -> Result<PathBuf, String> {
        let mut command = compiler.command();
        let options = compiler.options(false);
        command.args(&options).arg("-E").arg(file);
        let mut all = self.common.clone();
        add(&mut all, options.join(" ").as_bytes());
        add(&mut all, &compiler.run(command)?.stdout);
        Ok(self.folder.join(hex(all.finish().as_ref()) + ".o"))
    }

    /// Where to keep the program that is known by this path.
    fn program(&self, name: &Path) -> io::Result<PathBuf> {
        let name = whole(name).unwrap_or(name.to_path_buf());
        let bytes = digest::digest(&digest::SHA256, name.as_os_str().as_encoded_bytes());
        let path = self.folder.join(hex(bytes.as_ref()) + ".run");
        if !cfg!(windows) {
            return Ok(path);
        }
        // There, its libraries have to be next to it, and two programs can have different ones with the same name.
        fs::create_dir_all(&path)?;
        let name = name.file_stem().unwrap_or_default();
        Ok(path.join(name).with_added_extension("exe"))
    }

    fn find(&self, path: &Path) -> bool {
        // This also notes that somebody uses it. If that is not allowed, it still can be used.
        let opened = fs::File::options().append(true).open(path);
        if let Ok(opened) = opened {
            let _ = opened.set_modified(SystemTime::now());
        }
        path.is_file()
    }

    /// If this does not work, it is compiled again the next time.
    fn keep(&self, path: &Path, object: &Path) {
        // Nobody may ever find half of it. Others can do the same at the same time.
        let part = path.with_extension(format!("{}.part", std::process::id()));
        let kept = fs::copy(object, &part).and_then(|_| fs::rename(&part, path));
        if kept.is_err() {
            let _ = fs::remove_file(&part);
        }
    }

    /// Removes what nobody has used for a long time.
    fn tidy(&self) -> io::Result<()> {
        let last = self.folder.join("tidied");
        let age = |path: &Path| {
            let modified = fs::metadata(path)?.modified()?;
            Ok::<_, io::Error>(modified.elapsed().unwrap_or_default())
        };
        if age(&last).is_ok_and(|age| age < TIDIED) {
            return Ok(());
        }
        fs::write(&last, "")?;
        for entry in fs::read_dir(&self.folder)? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let (start, end) = name.split_once('.').unwrap_or_default();
            let is_ours = start.len() == 64
                && start.bytes().all(|byte| byte.is_ascii_hexdigit())
                && (["o", "run", "from"].contains(&end) || end.ends_with(".part"));
            if is_ours && age(&path)? > KEPT {
                match path.is_dir() {
                    true => fs::remove_dir_all(path)?,
                    false => fs::remove_file(path)?,
                }
            }
        }
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Adds something such that it is clear where it ends.
fn add(to: &mut digest::Context, part: &[u8]) {
    to.update(&(part.len() as u64).to_le_bytes());
    to.update(part);
}
