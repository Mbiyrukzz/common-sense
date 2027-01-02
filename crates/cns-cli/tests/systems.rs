//! `cns build --native --for`: what Zig is told, and what can be missing. These tests need no Zig, as a script takes its
//! place that calls the C compiler of this computer. So all programs here are really for this one.
//!
//! `tests/systems/run.sh` has the real Zig, and runs programs for all systems, also in a browser.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
mod common;
#[path = "common/dll.rs"]
mod dll;

use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use cns_library::{SYSTEMS, System, WEB};
use flate2::Compression;
use flate2::write::GzEncoder;

/// All but browsers, as these run no program for this computer.
fn computers() -> impl Iterator<Item = &'static System> {
    SYSTEMS.iter().filter(|system| !system.is_web())
}

/// The system of this computer, and another one.
fn systems() -> (&'static System, &'static System) {
    let (this, others): (Vec<_>, Vec<_>) = computers().partition(|system| system.is_here());
    (this[0], others[0])
}

/// `cns` as somebody has unpacked it, and a project next to it.
struct Unpacked {
    dir: PathBuf,
    /// The variable `PATH`. Its first folder has nothing else than Zig, if there is one.
    path: String,
}

const HELLO: &str = "fn main() { print(\"hello\") }";

const CALLS: &str = "extern \"c\" {\n    fn abs(n: Int32) -> Int32\n}\n\nextern \"m\" {\n    fn hypot(a: Float, b: Float) -> Float\n}\n\n\
                     extern \"twice.c\" {\n    fn twice(n: Int32) -> Int32\n}\n\n\
                     fn main() { print(\"${unsafe { twice(abs(-4)) }} ${unsafe { hypot(3.0, 4.0) }}\") }\n";

const NUMBER: &str = "extern \"number\" {\n    fn number() -> Int32\n}\n\n\
                      fn main() { print(\"${unsafe { number() }}\") }\n";

const BARE: &str = "[package]\nname = \"bare\"\nsystem = \"none\"\nmemory = \"16 MiB\"\n";

impl Unpacked {
    fn new(name: &str) -> Self {
        let sdl =
            "extern \"SDL3\" {\n    fn SDL_Quit()\n}\n\nfn main() { unsafe { SDL_Quit() } }\n";
        let files = [
            ("hello.cns", HELLO),
            ("calls.cns", CALLS),
            ("twice.c", "int twice(int n) { return 2 * n; }\n"),
            ("window.cns", sdl),
            ("number.cns", NUMBER),
            ("bare/common.toml", BARE),
            ("bare/src/main.cns", HELLO),
            ("cns/systems/README", ""),
            ("bin/README", ""),
        ];
        let dir = common::folder(name, &files);
        // The same file with another name takes up nothing.
        let cns = Path::new(env!("CARGO_BIN_EXE_cns"));
        std::fs::hard_link(cns, dir.join("cns/cns")).unwrap();
        let path = std::env::var("PATH").unwrap();
        let path = format!("{}:{path}", dir.join("bin").display());
        Unpacked { dir, path }
    }

    /// The exit code, stdout and stderr of `cns`. `CC` is only there if it is given.
    fn cns(&self, args: &[&str], cc: Option<&str>) -> (i32, String, String) {
        self.start(&self.dir.join("cns/cns"), args, cc)
    }

    fn command(&self, cns: &Path, cc: Option<&str>) -> Command {
        let mut command = Command::new(cns);
        command.current_dir(&self.dir);
        command.env("PATH", &self.path).env_remove("CC");
        command.env("XDG_CACHE_HOME", self.dir.join("cache"));
        command.env("XDG_CONFIG_HOME", self.dir.join("settings"));
        if let Some(cc) = cc {
            command.env("CC", cc);
        }
        command
    }

    fn start(&self, cns: &Path, args: &[&str], cc: Option<&str>) -> (i32, String, String) {
        let output = self.command(cns, cc).args(args).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        let (out, err) = (text(output.stdout), text(output.stderr));
        (output.status.code().unwrap(), out, err)
    }

    /// The library that `cns` has inside.
    fn library(&self) -> Vec<u8> {
        let (code, _, err) = self.cns(&["build", "--c", "c", "hello.cns"], None);
        assert_eq!((code, err.as_str()), (0, ""));
        std::fs::read(self.dir.join("c/cns_runtime.o")).unwrap()
    }

    fn file(&self, system: &System) -> PathBuf {
        self.dir.join("cns/systems").join(system.file())
    }

    /// Puts this in the place of the library for a system.
    fn put(&self, system: &System, library: &[u8], end: &str) {
        let file = std::fs::File::create(self.file(system)).unwrap();
        let mut packed = GzEncoder::new(file, Compression::fast());
        packed.write_all(library).unwrap();
        packed.write_all(end.as_bytes()).unwrap();
        packed.finish().unwrap();
    }

    /// Libraries that fit, for all systems, and what Android needs besides.
    fn put_all(&self) {
        let parts = self.dir.join("cns/systems/android/lib");
        std::fs::create_dir_all(&parts).unwrap();
        std::fs::write(parts.join("libc.so"), "by Google").unwrap();
        let library = self.library();
        SYSTEMS
            .iter()
            .for_each(|system| self.put(system, &library, &system.end(&made_from())));
    }

    fn script(&self, name: &str, script: &str) {
        let path = self.dir.join("bin").join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A Zig that writes down what it was told, and leaves out what GCC does not know. Like the real one for macOS, it
    /// empties a file if one asks for its version in the wrong way. For Android, it needs a file that says where all is.
    fn put_zig(&self) {
        let log = self.dir.join("said");
        let script = r#"[ "$1" != version ] || exec echo 0.17.1
echo "$*" >> LOG
case "$*" in
    *--version*) : > a.o ;;
    *-android.*) grep -q '^crt_dir=/.*/cns/systems/android/lib$' "$ZIG_LIBC" || exit 1 ;;
    *-windows.*) [ "$SOURCE_DATE_EPOCH" = 0 ] || case "$*" in *" -c "*) ;; *) exit 1 ;; esac ;;
esac
shift
for arg; do
    shift
    case $arg in
        -mcpu=*|-lunwind|-target|*-linux-gnu.*|*-macos.*|*-linux-android.*|*-windows.*) ;;
        -dynamic|*/systems/android/lib*) ;;
        -Wl,-dead_strip*|-F*|-framework|CoreFoundation|Security) ;;
        *) set -- "$@" "$arg" ;;
    esac
done
exec cc "$@"
"#;
        self.script("zig", &script.replace("LOG", log.to_str().unwrap()));
    }

    /// One that cannot compile anything, and writes what this command prints instead of each file.
    fn put_writer(&self, prints: &str) {
        let log = self.dir.join("said").display().to_string();
        let writes = format!("[ \"$1\" != -o ] || {prints} > \"$2\"");
        let says = "[ \"$1\" != version ] || exec echo 0.17.1";
        let all = format!("while [ $# -gt 1 ]; do {writes}; shift; done");
        self.script("zig", &format!("{says}\necho \"$*\" >> {log}\n{all}\n"));
    }

    /// Runs a program such as `cc` in the folder of the project.
    fn tool(&self, program: &str, args: &[&str]) {
        let mut command = Command::new(program);
        let status = command.args(args).current_dir(&self.dir).status().unwrap();
        assert!(status.success(), "{program} {args:?}");
    }

    /// Makes a library from this C, for this computer.
    fn make(&self, library: &str, code: &str, args: &[&str]) {
        std::fs::write(self.dir.join("library.c"), code).unwrap();
        let usual = ["-shared", "-fPIC", "library.c", "-o", library];
        self.tool("cc", &[&usual, args].concat());
    }

    /// What Zig was told since the last time.
    fn said(&self) -> Vec<String> {
        let path = self.dir.join("said");
        let said = std::fs::read_to_string(&path).unwrap_or_default();
        let _ = std::fs::remove_file(path);
        said.lines().map(str::to_string).collect()
    }

    /// `cns build` should end with an error that starts like this.
    fn fails(&self, args: &[&str], cc: Option<&str>, says: &str) {
        let (code, out, err) = self.cns(&[&["build"], args].concat(), cc);
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}: {err}");
        let says = format!("error: {says}");
        assert!(
            err.starts_with(&says),
            "{args:?} should say `{says}`:\n{err}"
        );
    }

    /// The source should have an error that starts like this, and gives this help.
    fn rejects(&self, args: &[&str], says: &str, help: &str) {
        let (code, out, err) = self.cns(&[&["build", "--native"], args].concat(), None);
        assert_eq!((code, out.as_str()), (1, ""), "{args:?}: {err}");
        let says = format!("[E0702] Error: {says}\n");
        assert!(
            err.starts_with(&says),
            "{args:?} should say `{says}`:\n{err}"
        );
        for part in [help, ".cns:1:8"] {
            assert!(err.contains(part), "{args:?} should have `{part}`:\n{err}");
        }
    }

    fn run(&self, program: &str) -> String {
        self.run_with(program, "")
    }

    /// Runs it where these folders with libraries are known.
    fn run_with(&self, program: &str, folders: &str) -> String {
        let mut command = Command::new(self.dir.join(program));
        command.env("LD_LIBRARY_PATH", folders);
        let output = command.current_dir(&self.dir).output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{program}: {err}");
        String::from_utf8(output.stdout).unwrap()
    }
}

fn made_from() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    cns_library::made_from(&root).unwrap()
}

fn wrote(name: &str) -> (i32, String, String) {
    (0, format!("wrote {name}\n"), String::new())
}

#[test]
fn zig_makes_programs_for_each_system() {
    let unpacked = Unpacked::new("zig");
    unpacked.put_all();
    unpacked.put_zig();
    let compiled = |said: &[String]| said.iter().filter(|line| line.contains(" -c ")).count();
    let other = unpacked.dir.join("a.o");
    std::fs::write(&other, "of somebody").unwrap();
    for system in computers() {
        let name = match system.is_windows() {
            true => "hello.exe",
            false => "hello",
        };
        let args = ["build", "--native", "--for", system.name, "hello.cns"];
        assert_eq!(unpacked.cns(&args, None), wrote(name));
        assert_eq!(unpacked.run(name), "hello\n");
        let said = unpacked.said();
        let start = format!("cc -mcpu=baseline -target {} ", system.zig);
        assert!(said.iter().all(|line| line.starts_with(&start)), "{said:?}");
        let link = said.last().unwrap();
        let options = match system.name {
            "macos-arm64" => &[" -Wl,-dead_strip ", " -framework Security "][..],
            "android-arm64" => &[
                " -pie ",
                " -Wl,-z,max-page-size=16384 ",
                "/lib/libunwind.a ",
            ],
            // Without `-s`, there would be another file with what a debugger wants to know.
            "windows-x86_64" => &[" -Wl,--gc-sections ", " -s ", " -lunwind"],
            _ => &[" -Wl,--gc-sections ", " -lunwind"],
        };
        for option in options {
            assert!(link.contains(option), "{link}");
        }
        // Nothing that was compiled for one system is taken for another.
        assert_eq!(compiled(&said), 4, "{said:?}");
        assert_eq!(unpacked.cns(&args, None), wrote(name));
        assert_eq!(compiled(&unpacked.said()), 0);
    }
    assert_eq!(std::fs::read_to_string(other).unwrap(), "of somebody");
    // One that somebody names can be somewhere else, and gets the same.
    let zig = format!("{}/bin/zig cc", unpacked.dir.display());
    let args = ["build", "--native", "--for", SYSTEMS[0].name, "hello.cns"];
    assert_eq!(unpacked.cns(&args, Some(&zig)), wrote("hello"));
    let start = format!("cc -mcpu=baseline -target {} ", SYSTEMS[0].zig);
    assert!(unpacked.said().iter().all(|line| line.starts_with(&start)));
}

#[test]
fn another_compiler_can_do_it() {
    let unpacked = Unpacked::new("another");
    unpacked.put_all();
    let (this, _) = systems();
    let args = ["build", "--native", "--for", this.name, "hello.cns"];
    assert_eq!(unpacked.cns(&args, Some("cc")), wrote("hello"));
    assert_eq!(unpacked.run("hello"), "hello\n");
    // The folder is next to `cns` itself, and not next to a link to it.
    let link = unpacked.dir.join("bin/cns");
    symlink("../cns/cns", &link).unwrap();
    std::fs::remove_file(unpacked.dir.join("hello")).unwrap();
    assert_eq!(unpacked.start(&link, &args, Some("cc")), wrote("hello"));
    assert_eq!(unpacked.run("hello"), "hello\n");
}

#[test]
fn programs_for_another_system_call_c() {
    let unpacked = Unpacked::new("calls");
    unpacked.put_all();
    unpacked.put_zig();
    let (this, other) = systems();
    for system in [this, other] {
        let args = ["build", "--native", "--for", system.name, "calls.cns"];
        assert_eq!(unpacked.cns(&args, None), wrote("calls"));
        assert_eq!(unpacked.run("calls"), "8 5.0\n");
    }
    // This computer may have it, but only for itself.
    let says = |name: &str, system: &System| {
        let system = system.name;
        format!("it is not known where the library `{name}` for {system} is")
    };
    let help = |name: &str| {
        format!(
            "Help: take it from a computer with {name}, and name the folder that has it, as in \
             `--libraries sdl/{name}`"
        )
    };
    let args = ["--for", other.name, "window.cns"];
    unpacked.rejects(&args, &says("SDL3", other), &help(other.name));
    // This is a part of the C library, so every computer has it. In the emulator for ARM, it is the one of the other
    // processor.
    let calls = "extern \"resolv\" {\n    fn ns_get16(at: Bytes) -> UInt32\n}\n\n\
                 fn main() { print(\"${unsafe { ns_get16(\"ab\".to_bytes()) }}\") }\n";
    std::fs::write(unpacked.dir.join("resolv.cns"), calls).unwrap();
    let args = ["--for", other.name, "resolv.cns"];
    unpacked.rejects(&args, &says("resolv", other), &help(other.name));
    if cfg!(target_arch = "x86_64") {
        let args = ["--for", this.name, "resolv.cns"];
        let help = "Help: this computer has one: `--libraries /";
        unpacked.rejects(&args, &says("resolv", this), help);
    }
}

#[test]
fn libraries_come_from_a_folder() {
    let unpacked = Unpacked::new("folder");
    unpacked.put_all();
    unpacked.put_zig();
    let (this, _) = systems();
    let libs = unpacked.dir.join("libs");
    std::fs::create_dir(&libs).unwrap();
    std::fs::create_dir(unpacked.dir.join("there")).unwrap();
    let start = [
        "build",
        "--native",
        "--for",
        this.name,
        "--libraries",
        "libs",
    ];
    let gives = |folders: &str, wanted: &str| {
        for cc in [None, Some("cc")] {
            let args = [&start[..], &["number.cns"]].concat();
            assert_eq!(unpacked.cns(&args, cc), wrote("number"));
            assert_eq!(unpacked.run_with("number", folders), wanted);
        }
    };

    // Each of these is better than those before it. This one becomes a part of the program.
    std::fs::write(unpacked.dir.join("one.c"), "int number(void) { return 1; }").unwrap();
    unpacked.tool("cc", &["-c", "one.c", "-o", "one.o"]);
    unpacked.tool("ar", &["rc", "libs/libnumber.a", "one.o"]);
    gives("", "1\n");
    // The library does not say its own name, so the program has to know the one of the file.
    unpacked.make("libs/libnumber.so.9", "int number(void) { return 9; }", &[]);
    gives("libs", "9\n");
    // This one does. It also needs another one, which is only where the program runs.
    unpacked.make("there/libdeep.so.1", "int deep(void) { return 7; }", &[]);
    let code = "int deep(void); int number(void) { return 3 + deep(); }";
    let args = ["-Wl,-soname,libnumber.so.10", "-Lthere", "-l:libdeep.so.1"];
    unpacked.make("libs/libnumber.so.10.2", code, &args);
    symlink("libnumber.so.10.2", libs.join("libnumber.so.10")).unwrap();
    gives("libs:there", "10\n");

    // These are no libraries. The first one can come with the package for developers.
    std::fs::write(libs.join("libnumber.so"), "INPUT(libnumber.so.9)\n").unwrap();
    std::fs::write(libs.join("libnumber.so.99.py"), "print(99)\n").unwrap();
    gives("libs:there", "10\n");
    // This is what the linker of this computer would take.
    std::fs::remove_file(libs.join("libnumber.so")).unwrap();
    symlink("libnumber.so.9", libs.join("libnumber.so")).unwrap();
    gives("libs", "9\n");

    // The folder can have everything of another computer. The C library still is the one of the compiler.
    for file in ["libc.so.6", "libc.so", "libm.so.6", "libm.so"] {
        std::fs::write(libs.join(file), "from another computer").unwrap();
    }
    unpacked.said();
    for cc in [None, Some("cc")] {
        let args = [&start[..], &["calls.cns"]].concat();
        assert_eq!(unpacked.cns(&args, cc), wrote("calls"));
        assert_eq!(unpacked.run("calls"), "8 5.0\n");
        let args = [&start[..], &["number.cns"]].concat();
        assert_eq!(unpacked.cns(&args, cc), wrote("number"));
    }

    // A function that is not there is still an error.
    let wrong = NUMBER.replace("number()", "numbr()");
    std::fs::write(unpacked.dir.join("wrong.cns"), wrong).unwrap();
    let args = [&start[..], &["wrong.cns"]].concat();
    let (code, _, err) = unpacked.cns(&args, None);
    let says = "[E0702] Error: `numbr` is not in number\n";
    assert!(code == 1 && err.starts_with(says), "{err}");
}

#[test]
fn a_library_can_be_the_wrong_one() {
    let unpacked = Unpacked::new("wrong_library");
    unpacked.put_all();
    unpacked.put_zig();
    let (this, other) = systems();
    let (this, wanted) = (this.name, other.name);
    let libs = unpacked.dir.join("libs");
    std::fs::create_dir(&libs).unwrap();
    let rejects = |says: &str, help: &str| {
        let args = ["--for", wanted, "--libraries", "libs", "number.cns"];
        unpacked.rejects(&args, says, help);
    };

    let help = "Help: its name can also have a version in it, as in `libnumber.so.1`, and it has to be for ";
    rejects(
        "there is no library `number` in libs",
        &format!("{help}{wanted}"),
    );

    let file = libs.join("libnumber.so");
    std::fs::write(&file, "INPUT(libnumber.so.9)\n").unwrap();
    let says = format!("`libs/libnumber.so` is not a library for {wanted}");
    rejects(
        &says,
        "Help: it may be a text that only says where the library is; copy that too",
    );

    // Whoever copies a link does not always copy what it leads to.
    std::fs::remove_file(&file).unwrap();
    symlink("libnumber.so.9", &file).unwrap();
    symlink("libnumber.so.9.1", libs.join("libnumber.so.9")).unwrap();
    let says = "`libs/libnumber.so` is a link to `libs/libnumber.so.9.1`, which is not there";
    rejects(says, "Help: copy that file too, or instead of the link");

    unpacked.make(
        "libs/libnumber.so.9.1",
        "int number(void) { return 9; }",
        &[],
    );
    let help = format!("Help: take it from a computer with {wanted}, where it has the same name");
    let says = format!("`libs/libnumber.so` is for {this}, and not for {wanted}");
    rejects(&says, &help);

    // What this one says would help less.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let says = format!("`libs/libnumber.so.9.1` is for {this}, and not for {wanted}");
    rejects(&says, &help);
    std::fs::remove_file(libs.join("libnumber.so.9.1")).unwrap();
    std::fs::remove_file(libs.join("libnumber.so.9")).unwrap();
    rejects(
        "cannot read `libs/libnumber.so`: Is a directory (os error 21)",
        "",
    );
    assert!(!unpacked.dir.join("number").exists());
}

/// The libraries of a Mac have other names, and say their own.
#[test]
fn libraries_for_macos_have_other_names() {
    let unpacked = Unpacked::new("macos");
    unpacked.put_all();
    // Nothing here could link these.
    unpacked.put_writer("echo");
    let libs = unpacked.dir.join("libs");
    std::fs::create_dir(&libs).unwrap();
    let put = |name: &str, processor: u32| {
        let start = [0xfeed_facf_u32, processor, 0, 6, 0, 0, 0, 0];
        let start: Vec<u8> = start.into_iter().flat_map(u32::to_le_bytes).collect();
        std::fs::write(libs.join(name), start).unwrap();
    };
    let args = ["--for", "macos-arm64", "--libraries", "libs", "number.cns"];
    let builds = || {
        let args = [&["build", "--native"][..], &args].concat();
        assert_eq!(unpacked.cns(&args, None), wrote("number"));
        unpacked.said().pop().unwrap()
    };

    std::fs::write(libs.join("libnumber.so"), "").unwrap();
    let help = "Help: its name can also have a version in it, as in `libnumber.1.dylib`, and it has to be for macos-arm64";
    unpacked.rejects(&args, "there is no library `number` in libs", help);
    let (arm, intel) = (0x100_000c, 0x100_0007);
    put("libnumber.10.dylib", intel);
    let says =
        "`libs/libnumber.10.dylib` is for a Mac with a processor by Intel, and not for macos-arm64";
    unpacked.rejects(
        &args,
        says,
        "Help: take it from a computer with macos-arm64",
    );
    for name in [
        "libnumber.9.dylib",
        "libnumber.9.1.dylib",
        "libnumber.dylib",
    ] {
        put(name, arm);
        let link = builds();
        assert!(link.contains(&format!(" libs/{name} ")), "{link}");
    }
    // Zig brings these two, and macOS has the others somewhere else.
    let args = ["build", "--native", "--for", "macos-arm64", "calls.cns"];
    assert_eq!(unpacked.cns(&args, None), wrote("calls"));
    assert!(unpacked.said().pop().unwrap().contains(" -lc -lm "));
    std::fs::write(unpacked.dir.join("old.cns"), "extern \"rt\" {\n    fn abs(n: Int32) -> Int32\n}\n\nfn main() { print(\"${unsafe { abs(1) }}\") }\n").unwrap();
    let says = "it is not known where the library `rt` for macos-arm64 is";
    unpacked.rejects(
        &["--for", "macos-arm64", "old.cns"],
        says,
        "Help: take it from a computer with macos-arm64",
    );
}

/// Windows looks for a library next to the program, by the name that is in there. The files can have others, and capital letters.
#[test]
fn libraries_for_windows_go_with_the_program() {
    let unpacked = Unpacked::new("windows");
    unpacked.put_all();
    // Nothing here could link these.
    unpacked.put_writer("echo");
    let libs = unpacked.dir.join("libs");
    std::fs::create_dir(&libs).unwrap();
    std::fs::create_dir(unpacked.dir.join("out")).unwrap();
    let put = |file: &str, processor: u16, name: &str, needs: &[&str]| {
        std::fs::write(libs.join(file), dll::library(processor, name, needs)).unwrap();
    };
    let without = ["--for", "windows-x86_64", "number.cns"];
    let says = "it is not known where the library `number` for windows-x86_64 is";
    let help = "Help: whoever makes this library may have one for Windows too, mostly in a folder with the name `x64`";
    let where_to = format!("{help}; name that, as in `--libraries sdl/x64`");
    unpacked.rejects(&without, says, &where_to);

    let args = [&without[..], &["--libraries", "libs"]].concat();
    std::fs::write(libs.join("libnumber.so"), "").unwrap();
    let names = "Help: its name can also have a version in it, as in `libnumber-1.dll`; if it has another one there, a copy can be \
                 called `number.dll`";
    unpacked.rejects(&args, "there is no library `number` in libs", names);
    let (intel, arm) = (0x8664, 0xaa64);
    put("libnumber-10.dll", arm, "libnumber-10.dll", &[]);
    let says = "`libs/libnumber-10.dll` is for Windows with a processor for ARM, and not for windows-x86_64";
    unpacked.rejects(&args, says, help);

    put(
        "Number.dll",
        intel,
        "number-7.dll",
        &["KERNEL32.dll", "deep.dll", "missing.dll"],
    );
    put("DEEP.dll", intel, "deep.dll", &["number-7.dll"]);
    let builds = |out: &str| {
        let args = [&["build", "--native"], &args[..], &["-o", out]].concat();
        let (code, said, err) = unpacked.cns(&args, None);
        assert_eq!((code, err.as_str()), (0, ""));
        let link = unpacked.said().pop().unwrap();
        assert!(link.contains(" libs/Number.dll "), "{link}");
        said
    };
    let all = "wrote out/a.exe\nwrote out/number-7.dll\nwrote out/deep.dll\n";
    for _ in 0..2 {
        assert_eq!(builds("out/a.exe"), all);
    }
    for (file, name) in [("Number.dll", "number-7.dll"), ("DEEP.dll", "deep.dll")] {
        let read = |path: PathBuf| std::fs::read(path).unwrap();
        assert_eq!(
            read(libs.join(file)),
            read(unpacked.dir.join("out").join(name))
        );
    }
    // A program next to the libraries needs no copy of what has its own name there.
    std::fs::rename(libs.join("DEEP.dll"), libs.join("deep.dll")).unwrap();
    assert_eq!(
        builds("libs/a.exe"),
        "wrote libs/a.exe\nwrote libs/number-7.dll\n"
    );

    // Every Windows has these, and no other system.
    let calls = "extern \"kernel32\" {\n    fn GetTickCount() -> UInt32\n}\n\nfn main() { print(\"${unsafe { GetTickCount() }}\") }\n";
    std::fs::write(unpacked.dir.join("ticks.cns"), calls).unwrap();
    let args = ["build", "--native", "--for", "windows-x86_64", "ticks.cns"];
    assert_eq!(unpacked.cns(&args, None), wrote("ticks.exe"));
    assert!(unpacked.said().pop().unwrap().contains(" -lkernel32 "));
    let says = "it is not known where the library `kernel32` for linux-arm64 is";
    let help = "Help: take it from a computer with linux-arm64";
    unpacked.rejects(&["--for", "linux-arm64", "ticks.cns"], says, help);

    // No other compiler was tried.
    let hello = ["--native", "--for", "windows-x86_64", "hello.cns"];
    let says = "a program for Windows needs Zig, and `CC` names `cc`; leave out `CC`\n";
    unpacked.fails(&hello, Some("cc"), says);
}

/// The start of a library for Linux or Android, and the note that only Android has.
fn elf(processor: u8, note: &str) -> Vec<u8> {
    let mut file = vec![0; 64 + 56];
    file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    // A library, its processor, where its only part is described, and in how many bytes.
    for (at, byte) in [(16, 3), (18, processor), (32, 64), (54, 56), (56, 1)] {
        file[at] = byte;
    }
    // A note, where it is, and its size.
    for (at, byte) in [(64, 4), (72, 120), (96, note.len() as u8)] {
        file[at] = byte;
    }
    file.extend(note.as_bytes());
    file
}

/// These are files as on Linux, but no computer has them for itself.
#[test]
fn libraries_for_android_come_from_their_makers() {
    let unpacked = Unpacked::new("android");
    unpacked.put_all();
    // Nothing here could link these.
    unpacked.put_writer("echo");
    let libs = unpacked.dir.join("libs");
    std::fs::create_dir(&libs).unwrap();
    let put = |file: &[u8]| std::fs::write(libs.join("libnumber.so"), file).unwrap();
    let google = "\x08\0\0\0\x04\0\0\0\x01\0\0\0Android\0\x1d\0\0\0";
    let help = "Help: whoever makes this library may have one for Android too, in a folder with the name `arm64-v8a`";

    let without = ["--for", "android-arm64", "number.cns"];
    let says = "it is not known where the library `number` for android-arm64 is";
    let where_to = format!("{help}; name that, as in `--libraries sdl/arm64-v8a`");
    unpacked.rejects(&without, says, &where_to);
    let args = [
        "--for",
        "android-arm64",
        "--libraries",
        "libs",
        "number.cns",
    ];
    unpacked.rejects(&args, "there is no library `number` in libs", help);
    for (file, found) in [
        (elf(183, ""), "linux-arm64"),
        (elf(62, google), "Android with a processor by Intel or AMD"),
    ] {
        put(&file);
        let says = format!("`libs/libnumber.so` is for {found}, and not for android-arm64");
        unpacked.rejects(&args, &says, help);
    }
    put(&elf(183, google));
    let args = [&["build", "--native"][..], &args].concat();
    assert_eq!(unpacked.cns(&args, None), wrote("number"));

    // The last one writes into the log of the phone. What only Linux has is no part of Android.
    let calls = "extern \"LIBRARY\" {\n    fn abs(n: Int32) -> Int32\n}\n\nfn main() { print(\"${unsafe { abs(1) }}\") }\n";
    for name in ["c", "m", "dl", "log"] {
        std::fs::write(
            unpacked.dir.join("of_c.cns"),
            calls.replace("LIBRARY", name),
        )
        .unwrap();
        let args = ["build", "--native", "--for", "android-arm64", "of_c.cns"];
        assert_eq!(unpacked.cns(&args, None), wrote("of_c"));
        let link = unpacked.said().pop().unwrap();
        assert!(link.contains(&format!(" -l{name} ")), "{link}");
    }
    std::fs::write(
        unpacked.dir.join("of_c.cns"),
        calls.replace("LIBRARY", "rt"),
    )
    .unwrap();
    let says = "it is not known where the library `rt` for android-arm64 is";
    unpacked.rejects(&["--for", "android-arm64", "of_c.cns"], says, help);
}

/// Nobody has to have what Google makes, and then the other systems still work.
#[test]
fn what_android_needs_can_be_missing() {
    let unpacked = Unpacked::new("no_android");
    unpacked.put_all();
    unpacked.put_zig();
    let android = unpacked.dir.join("cns/systems/android");
    std::fs::remove_dir_all(&android).unwrap();
    let archive = concat!("cns-", env!("CARGO_PKG_VERSION"), "-systems.tar.gz");
    let says = format!(
        "programs for Android need headers and more by Google, which are not there: {}. It is in {archive}, which is where \
         `cns` comes from. To unpack that: `tar -xzf {archive} -C \"{}\" --strip-components 1`. If you have built `cns` \
         yourself, run `release/android.py`\n",
        android.display(),
        unpacked.dir.join("cns").display()
    );
    let args = ["--native", "--for", "android-arm64", "hello.cns"];
    unpacked.fails(&args, None, &says);
    let (this, _) = systems();
    let args = ["build", "--native", "--for", this.name, "hello.cns"];
    assert_eq!(unpacked.cns(&args, None), wrote("hello"));

    // The compiler by Google has all that itself.
    let args = ["--native", "--for", "android-arm64", "hello.cns"];
    let says = format!(
        "`cc` makes programs for {}, and not for android-arm64. Leave out `CC` to use Zig, or name the one by Google, such as \
         `CC=aarch64-linux-android29-clang`\n",
        this.name
    );
    unpacked.fails(&args, Some("cc"), &says);
    let names =
        "echo '#define __aarch64__ 1'; echo '#define __linux__ 1'; echo '#define __ANDROID__ 1'";
    let script = "case \"$*\" in *-dM*) NAMES; exit ;; esac\necho \"$*\" >> said\nexec cc \"$@\"\n";
    unpacked.script("google", &script.replace("NAMES", names));
    unpacked.said();
    let args = ["build", "--native", "--for", "android-arm64", "hello.cns"];
    assert_eq!(unpacked.cns(&args, Some("google")), wrote("hello"));
    assert_eq!(unpacked.run("hello"), "hello\n");
    let said = unpacked.said();
    let compiled: Vec<_> = said.iter().filter(|line| line.contains(" -c ")).collect();
    assert_eq!(compiled.len(), 4, "{said:?}");
    let is_movable = |line: &&String| line.contains(" -fPIC ");
    assert!(compiled.iter().all(is_movable), "{said:?}");
    let link = said.last().unwrap();
    assert!(
        link.contains(" -pie ") && !link.contains("-dynamic"),
        "{link}"
    );
}

/// The files in an app by their names, as the list at its end has them.
fn files_in(app: &[u8]) -> Vec<String> {
    let two = |at: usize| usize::from(u16::from_le_bytes([app[at], app[at + 1]]));
    let end = app.len() - 22;
    let mut at = two(end + 16) + (two(end + 18) << 16);
    let mut names = Vec::new();
    while app[at..].starts_with(b"PK\x01\x02") {
        let name = &app[at + 46..at + 46 + two(at + 28)];
        names.push(String::from_utf8(name.to_vec()).unwrap());
        at += 46 + name.len();
    }
    assert_eq!((at, names.len()), (end, two(end + 10)));
    names
}

#[test]
fn an_app_has_the_program_in_it() {
    let unpacked = Unpacked::new("app");
    unpacked.put_all();
    unpacked.put_writer("echo the program");
    let project = unpacked.dir.join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir(project.join("libs")).unwrap();
    let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/blocks/icon.png");
    std::fs::copy(icon, project.join("icon.png")).unwrap();
    let google = "\x08\0\0\0\x04\0\0\0\x01\0\0\0Android\0\x1d\0\0\0";
    std::fs::write(project.join("libs/libnumber.so"), elf(183, google)).unwrap();
    let toml = "[package]\nname = \"shapes\"\n";
    let about = "\n[app]\ntitle = \"Shapes\"\nid = \"org.example.shapes\"\nicon = \"icon.png\"\n";
    let window = "extern \"SDL3\" {\n    fn SDL_Quit()\n}\n\n";
    let calls = NUMBER.replace("{ print", "{ unsafe { SDL_Quit() }\n    print");
    let write = |about: &str| {
        std::fs::write(project.join("common.toml"), format!("{toml}{about}")).unwrap();
    };
    std::fs::write(project.join("src/main.cns"), format!("{window}{calls}")).unwrap();
    let cns = |args: &[&str]| {
        let mut command = unpacked.command(&unpacked.dir.join("cns/cns"), None);
        command.args([
            "build",
            "--native",
            "--for",
            "android-arm64",
            "--libraries",
            "libs",
        ]);
        let output = command.args(args).current_dir(&project).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            output.status.code(),
            text(output.stdout),
            text(output.stderr),
        )
    };

    // SDL is only in an app.
    write("");
    let (code, _, err) = cns(&[]);
    assert_eq!(code, Some(1), "{err}");
    let help = "it is in every app, and only there; `[app]` in `common.toml` makes one out of this program";
    assert!(err.contains(help), "{err}");

    // It has to be there before anything is compiled.
    write(about);
    let sdl = unpacked.dir.join("cns/systems/android/sdl");
    let (code, _, err) = cns(&[]);
    let says = format!(
        "error: an app for Android needs SDL, which is not there: {}. ",
        sdl.display()
    );
    assert_eq!(code, Some(2), "{err}");
    assert!(
        err.starts_with(&says) && err.contains("release/sdl.py"),
        "{err}"
    );
    let key = unpacked.dir.join("settings/cns/android.pem");
    assert!(unpacked.said().is_empty() && !key.exists());

    std::fs::create_dir(&sdl).unwrap();
    std::fs::write(sdl.join("libSDL3.so"), "SDL").unwrap();
    std::fs::write(sdl.join("classes.dex"), "Java").unwrap();
    let (code, out, err) = cns(&[]);
    assert_eq!((code, err.as_str()), (Some(0), ""));
    let says = format!(
        "made a key for your apps: {}\nKeep a copy of it. ",
        key.display()
    );
    assert!(
        out.starts_with(&says) && out.ends_with(".\nwrote shapes.apk\n"),
        "{out}"
    );
    let wanted = [
        "AndroidManifest.xml",
        "classes.dex",
        "resources.arsc",
        "res/icon.png",
        "res/banner.png",
        "lib/arm64-v8a/libmain.so",
        "lib/arm64-v8a/libSDL3.so",
        "lib/arm64-v8a/libnumber.so",
    ];
    let app = std::fs::read(project.join("shapes.apk")).unwrap();
    assert_eq!(files_in(&app), wanted);
    assert!(app.windows(12).any(|part| part == b"the program\n"));

    // The program is a library, which has SDL and the other one next to it.
    let said = unpacked.said();
    let link = said.last().unwrap();
    for part in [
        " -shared -Wl,-soname,libmain.so ",
        "/app.map ",
        "/systems/android/sdl/libSDL3.so -llog",
        " -Wl,-z,max-page-size=16384 ",
        " -l:libnumber.so ",
    ] {
        assert!(link.contains(part), "{part}: {link}");
    }
    assert!(
        !link.contains(" -pie") && !link.contains("-rpath"),
        "{link}"
    );
    let compiled: Vec<_> = said.iter().filter(|line| line.contains(" -c ")).collect();
    assert!(
        compiled.iter().any(|line| line.contains("cns_app.c")),
        "{said:?}"
    );
    assert!(
        compiled.iter().all(|line| line.contains(" -fPIC ")),
        "{said:?}"
    );

    // The next one has the same key, and nobody has to be told.
    let (kept, was) = (
        std::fs::read(&key).unwrap(),
        std::fs::metadata(&key).unwrap(),
    );
    let found = cns(&["-o", "other.apk"]);
    assert_eq!(
        found,
        (Some(0), "wrote other.apk\n".to_string(), String::new())
    );
    assert_eq!(std::fs::read(&key).unwrap(), kept);
    assert_eq!(was.permissions().mode() & 0o777, 0o600);

    // A key that cannot be read is not replaced, as others have apps that it has signed. Nobody has to wait to hear of that.
    std::fs::write(&key, "?").unwrap();
    unpacked.said();
    let (code, _, err) = cns(&[]);
    assert_eq!(code, Some(2));
    assert!(err.contains("is no key that signs apps"), "{err}");
    assert_eq!(std::fs::read(&key).unwrap(), b"?");
    assert!(unpacked.said().is_empty());

    // Somebody hears of a new key, even if there is no place for the app.
    std::fs::remove_file(&key).unwrap();
    let (code, out, err) = cns(&["-o", "nowhere/shapes.apk"]);
    assert_eq!(code, Some(2));
    assert!(
        err.starts_with("error: cannot write nowhere/shapes.apk: "),
        "{err}"
    );
    assert!(out.starts_with(&says) && !out.contains("wrote"), "{out}");
    let (code, _, err) = cns(&["-o", "src"]);
    let says = "error: src is a folder; name another file with -o\n";
    assert_eq!((code, err.as_str()), (Some(2), says));
}

/// The linker gets the icon and the name of an app for Windows as a file, and SDL goes next to the program.
#[test]
fn an_app_for_windows_has_an_icon_and_no_console() {
    let unpacked = Unpacked::new("window");
    unpacked.put_all();
    // This keeps what the linker gets, and the C.
    let kept = unpacked.dir.join("kept");
    std::fs::create_dir(&kept).unwrap();
    let keep = format!(
        "for file; do case $file in */app.res|*.c) cp \"$file\" {} ;; esac; done",
        kept.display()
    );
    unpacked.put_writer("echo the program");
    let zig = unpacked.dir.join("bin/zig");
    let script = std::fs::read_to_string(&zig).unwrap();
    unpacked.script(
        "zig",
        &script.replacen("while", &format!("{keep}\nwhile"), 1),
    );
    let project = unpacked.dir.join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/blocks/icon.png");
    std::fs::copy(icon, project.join("icon.png")).unwrap();
    let source = "extern \"SDL3\" {\n    fn SDL_Quit()\n}\n\nfn main() { unsafe { SDL_Quit() } }\n";
    std::fs::write(project.join("src/main.cns"), source).unwrap();
    let about = "\n[app]\ntitle = \"Schöne\"\nid = \"org.example.shapes\"\nicon = \"icon.png\"\n";
    let write = |about: &str| {
        let toml = format!("[package]\nname = \"shapes\"\n{about}");
        std::fs::write(project.join("common.toml"), toml).unwrap();
    };
    let cns = |args: &[&str]| {
        let mut command = unpacked.command(&unpacked.dir.join("cns/cns"), None);
        command.args(["build", "--native", "--for"]).args(args);
        let output = command.current_dir(&project).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            output.status.code().unwrap(),
            text(output.stdout),
            text(output.stderr),
        )
    };

    // Nobody has to name a folder with SDL, but it has to be there.
    write(about);
    let sdl = unpacked.dir.join("cns/systems/windows/sdl");
    let (code, _, err) = cns(&["windows-x86_64"]);
    let says = format!(
        "[E0702] Error: SDL for Windows is not there: {}/SDL3.dll. ",
        sdl.display()
    );
    assert_eq!(code, 1, "{err}");
    assert!(
        err.starts_with(&says) && err.contains("release/sdl.py"),
        "{err}"
    );
    std::fs::create_dir_all(&sdl).unwrap();
    let ours = dll::library(0x8664, "SDL3.dll", &["KERNEL32.dll"]);
    std::fs::write(sdl.join("SDL3.dll"), &ours).unwrap();
    unpacked.said();
    let (wrote, sdl_too) = ("wrote shapes.exe\n", "wrote shapes.exe\nwrote SDL3.dll\n");
    let found = cns(&["windows-x86_64"]);
    assert_eq!(found, (0, sdl_too.to_string(), String::new()));
    let read = |path: PathBuf| std::fs::read(path).unwrap();
    assert_eq!(read(project.join("SDL3.dll")), ours);
    let said = unpacked.said();
    let link = said.last().unwrap();
    assert!(link.contains(" -Wl,--subsystem,windows "), "{link}");
    assert!(link.contains("/app.res ") && link.contains("/cns_window.o "));

    // The `main` of the program is called by another one.
    let text = |name: &str| String::from_utf8(read(kept.join(name))).unwrap();
    let window = text("cns_window.c");
    let title = r#"#define CNS_APP L"\x0053\x0063\x0068\x00f6\x006e\x0065""#;
    assert!(window.starts_with(title), "{window}");
    let renamed = std::fs::read_dir(&kept).unwrap().filter(|entry| {
        let code = read(entry.as_ref().unwrap().path());
        code.starts_with(b"#define main cns_main_of_app\n")
    });
    assert_eq!(renamed.count(), 1);
    let name: Vec<u8> = "Schöne".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let resources = read(kept.join("app.res"));
    assert!(resources.windows(name.len()).any(|part| part == name));

    // One that somebody names comes first, and another system needs its own.
    std::fs::create_dir(project.join("libs")).unwrap();
    let other = dll::library(0x8664, "SDL3.dll", &[]);
    std::fs::write(project.join("libs/SDL3.dll"), &other).unwrap();
    let found = cns(&["windows-x86_64", "--libraries", "libs"]);
    assert_eq!(found, (0, sdl_too.to_string(), String::new()));
    assert_eq!(read(project.join("SDL3.dll")), other);
    let (code, _, err) = cns(&["linux-x86_64"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("it is not known where the library `SDL3`"));

    // Without `[app]`, and for other systems, there is nothing like that.
    write("");
    unpacked.said();
    assert_eq!(cns(&["windows-x86_64"]).1, sdl_too);
    let without = unpacked.said();
    std::fs::write(project.join("src/main.cns"), HELLO).unwrap();
    assert_eq!(cns(&["windows-x86_64"]).1, wrote);
    write(about);
    assert_eq!(cns(&["linux-x86_64"]).1, "wrote shapes\n");
    for link in [without.last(), unpacked.said().last()] {
        let link = link.unwrap();
        assert!(!link.contains("subsystem") && !link.contains("app.res"));
    }

    // A picture that is damaged after its start is only found now, and before anything is compiled.
    let icon = read(project.join("icon.png"));
    std::fs::write(project.join("icon.png"), &icon[..40]).unwrap();
    let (code, _, err) = cns(&["windows-x86_64"]);
    assert_eq!(code, 2);
    assert!(err.starts_with("error: cannot read icon.png: "), "{err}");
    assert!(unpacked.said().is_empty());
}

#[test]
fn what_can_be_missing_or_wrong() {
    let unpacked = Unpacked::new("wrong");
    let (this, other) = systems();
    let hello = ["--native", "--for", other.name, "hello.cns"];

    let args = ["--native", "--for", "linux-riscv64", "hello.cns"];
    let says = "programs cannot be made for `linux-riscv64`, only for one of these: linux-x86_64, linux-arm64, macos-arm64, android-arm64, windows-x86_64, web";
    unpacked.fails(&args, None, says);
    let args = ["--for", other.name, "hello.cns"];
    unpacked.fails(&args, None, "--for is for --native");
    let args = ["--c", "made", "--for", other.name, "hello.cns"];
    unpacked.fails(&args, None, "--for is for --native");
    let args = ["run", "--native", "--for", other.name, "hello.cns"];
    let says = "error: unknown option `--for`\n";
    assert_eq!(unpacked.cns(&args, None).2, says);
    let says = "--libraries is for --for; those of this computer are found without it\n";
    unpacked.fails(&["--native", "--libraries", "bin", "hello.cns"], None, says);
    unpacked.fails(&["--libraries", "bin", "hello.cns"], None, says);
    for (folder, why) in [
        ("no/folder", "No such file or directory"),
        ("hello.cns", "Not a directory"),
    ] {
        let args = [&hello[..], &["--libraries", folder]].concat();
        let says = format!("cannot look into {folder}, which --libraries names: {why}");
        unpacked.fails(&args, None, &says);
    }

    // The library.
    let file = unpacked.file(other);
    let archive = concat!("cns-", env!("CARGO_PKG_VERSION"), "-systems.tar.gz");
    let again = format!(
        "It is in {archive}, which is where `cns` comes from. To unpack that: \
         `tar -xzf {archive} -C \"{}\" --strip-components 1`. If you have built `cns` yourself, run `release/system.sh {}`\n",
        unpacked.dir.join("cns").display(),
        other.name
    );
    let missing = format!(
        "programs for {} need a library that is not there: {}. {again}",
        other.name,
        file.display()
    );
    unpacked.fails(&hello, None, &missing);
    let library = unpacked.library();
    let does_not_fit = format!(
        "{} is from another version of `cns`, or for another system. {again}",
        file.display()
    );
    let ends = [
        String::new(),
        other.end(&"0".repeat(32)),
        this.end(&made_from()),
        other.end(&made_from()) + "\n",
    ];
    for end in ends {
        unpacked.put(other, &library, &end);
        unpacked.fails(&hello, None, &does_not_fit);
    }
    unpacked.put_all();
    let packed = std::fs::read(&file).unwrap();
    let damaged = format!("{} is damaged: ", file.display());
    let mut changed = packed.clone();
    changed[packed.len() / 2] ^= 1;
    for bytes in [&packed[..packed.len() / 2], &changed, b"no library", b""] {
        std::fs::write(&file, bytes).unwrap();
        unpacked.fails(&hello, None, &damaged);
    }
    std::fs::write(&file, packed).unwrap();

    // The compiler.
    let says = format!(
        "`cc` makes programs for {}, and not for {}. Leave out `CC` to use Zig, or name another one, such as `CC={}-gcc`\n",
        this.name,
        other.name,
        other.rust.replace("-unknown", "")
    );
    unpacked.fails(&hello, Some("cc"), &says);
    unpacked.script("other", "echo '#define __riscv 1'\n");
    let says = "`other` makes programs for another system, and not for ";
    unpacked.fails(&hello, Some("other"), says);
    let processor = if other.name.ends_with("arm64") {
        "__aarch64__"
    } else {
        "__x86_64__"
    };
    let names = format!("echo '#define {processor} 1'\necho '#define __linux__ 1'\n");
    unpacked.script("musl", &names);
    let says = format!(
        "`musl` makes programs for {}, but without the C library glibc. ",
        other.name
    );
    unpacked.fails(&hello, Some("musl"), &says);
    unpacked.script(
        "zig",
        "[ \"$1\" != version ] || exec echo 0.99.0\necho no >&2\nexit 1\n",
    );
    let says = "`zig` failed:\nno\nThis is Zig 0.99.0, and `cns` was tried with 0.17.1\n";
    unpacked.fails(&hello, None, says);
    assert!(!unpacked.dir.join("hello").exists());

    // The program.
    let bare = unpacked.dir.join("bare");
    let mut command = Command::new(unpacked.dir.join("cns/cns"));
    command.args(["build", "--native", "--for", this.name]);
    let output = command.current_dir(bare).output().unwrap();
    let says = "error: a program without a system is not for one, so leave out --for\n";
    assert_eq!(String::from_utf8(output.stderr).unwrap(), says);
}

/// The page around a program. What the C compiler makes here is the shortest program there is, together with a name.
#[test]
fn a_page_has_the_program_in_it() {
    let unpacked = Unpacked::new("page");
    unpacked.put_all();
    unpacked.put_writer(r"printf '\0asm\1\0\0\0\0\3\2hi'");
    let toml = "[package]\nname = \"shapes\"\n";
    let files = [
        ("a<b&c.cns", HELLO),
        ("project/common.toml", toml),
        ("project/src/main.cns", HELLO),
    ];
    for (name, content) in files {
        let path = unpacked.dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    for (place, args, folder, title) in [
        (".", &["hello.cns"][..], "hello-web", "hello"),
        (
            ".",
            &["hello.cns", "-o", "some/where"],
            "some/where",
            "hello",
        ),
        (".", &["a<b&c.cns"], "a<b&c-web", "a&lt;b&amp;c"),
        ("project", &[], "shapes-web", "shapes"),
    ] {
        let place = unpacked.dir.join(place);
        // The second time, the folder is already there.
        for _ in 0..2 {
            let mut command = unpacked.command(&unpacked.dir.join("cns/cns"), None);
            command.args(["build", "--native", "--for", "web"]);
            let output = command.args(args).current_dir(&place).output().unwrap();
            let err = String::from_utf8(output.stderr).unwrap();
            assert_eq!((output.status.code(), err.as_str()), (Some(0), ""));
            let wrote = String::from_utf8(output.stdout).unwrap();
            assert!(
                wrote.ends_with(&format!("{folder}/index.html\n")),
                "{wrote}"
            );
            let page = place.join(folder).join("index.html");
            let page = std::fs::read_to_string(page).unwrap();
            assert!(page.contains(&format!("<title>{title}</title>")), "{page}");
            assert!(page.contains("atob(\"AGFzbQEAAAA=\")"), "{page}");
        }
    }
    let said = unpacked.said();
    let start = "cc -mcpu=mvp -target wasm32-wasi ";
    assert!(said.iter().all(|line| line.starts_with(start)), "{said:?}");
    let link = said.last().unwrap();
    assert!(link.contains(" -mexec-model=reactor "), "{link}");
    assert!(!link.contains("-lunwind"), "{link}");
}

/// `pages.rs` has what only the real Zig says.
#[test]
fn what_a_page_cannot_have() {
    let unpacked = Unpacked::new("no_page");
    unpacked.put_writer("echo no program");
    let hello = ["--native", "--for", "web", "hello.cns"];
    let file = unpacked.file(&WEB).display().to_string();
    let says = format!("programs for web need a library that is not there: {file}. ");
    unpacked.fails(&hello, None, &says);
    unpacked.put_all();
    let says =
        "this program cannot run in a browser: it is no WebAssembly, or another version of it\n";
    unpacked.fails(&hello, None, says);
    assert!(!unpacked.dir.join("hello-web").exists());

    let with = |options: &[&'static str]| [&hello[..], options].concat();
    let says = "cannot look into web, which --libraries names: ";
    unpacked.fails(&with(&["--libraries", "web"]), None, says);
    let says = "twice.c is a file, and a page needs a folder; name another one with -o\n";
    unpacked.fails(&with(&["-o", "twice.c"]), None, says);
    let says = "a program for a browser needs Zig, and `CC` names `cc`; leave out `CC`\n";
    unpacked.fails(&hello, Some("cc"), says);

    for (what, does, target) in [
        ("files", "File.write(\"a\", \"b\")", "File.write"),
        ("the network", "http.get(\"http://localhost\")", "http.get"),
        ("databases", "sql.open(\"a.db\", [])", "sql.open"),
    ] {
        let program = format!(
            "import std/http\nimport std/sql\n\nfn save() {{ let _ = {does} }}\n\nfn main() {{ save() }}\n"
        );
        std::fs::write(unpacked.dir.join("does.cns"), program).unwrap();
        let args = ["build", "--native", "--for", "web", "does.cns"];
        let (code, out, err) = unpacked.cns(&args, None);
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        // SQLite needs files too, so there are two for that.
        let says = format!("[E0603] Error: a program in a browser cannot use {what}\n");
        assert!(err.contains(&says), "{err}");
        let help = format!(
            "Help: the way there is `main > save > {target}`; a program for a system can, which is one without `--for web`"
        );
        assert!(err.contains(&help), "{err}");
    }
}

/// A library for a page is a file in JavaScript, and `SDL3.js` comes with `cns`. `pages.rs` calls them.
#[test]
fn libraries_of_a_page() {
    let unpacked = Unpacked::new("page_libraries");
    unpacked.put_all();
    unpacked.put_writer(r"printf '\0asm\1\0\0\0'");
    let delay = "extern \"SDL3\" {\n    fn SDL_Quit()\n    fn SDL_Delay(time: UInt32)\n}\n\n\
                 fn main() {\n    unsafe {\n        SDL_Delay(1)\n        SDL_Quit()\n    }\n}\n";
    let calls = "extern \"number\" {\n    fn number() -> Int32\n    fn each(call: fn(Int32))\n}\n\n\
                 fn show(n: Int32) { print(n) }\n\nfn main() {\n    unsafe {\n        each(show)\n        print(number())\n    }\n}\n";
    for (name, content) in [
        ("delay.cns", delay),
        ("back.cns", calls),
        ("web/README", ""),
        (
            "mine/number.js",
            "function number() { return { number: function () { return 3; }, each: 1 }; }\n",
        ),
        (
            "mine/SDL3.js",
            "function SDL3() { return { SDL_Delay() {}, SDL_Quit() {} }; } // of somebody\n",
        ),
        (
            "other/number.js",
            "function number() { return { eachOf: 1 }; } // each\n",
        ),
        ("no/number.js/README", ""),
    ] {
        let path = unpacked.dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let build = |options: &[&str]| {
        let args = [&["build", "--native", "--for", "web"], options].concat();
        unpacked.cns(&args, None)
    };
    for (options, says, parts) in [
        (
            &["number.cns"][..],
            "there is no library `number` for a browser",
            &[
                "number.cns:1:8",
                "number.js is not known",
                "name its folder, as in `--libraries web`",
            ][..],
        ),
        (
            &["number.cns", "--libraries", "web"],
            "there is no library `number` for a browser",
            &["number.cns:1:8", "no number.js in web"],
        ),
        (
            &["number.cns", "--libraries", "no"],
            "cannot read `no/number.js`: ",
            &["number.cns:1:8", "a text in JavaScript"],
        ),
        (
            &["back.cns", "--libraries", "other"],
            "`each` is not in number.js",
            &[
                "back.cns:3:8",
                "not found",
                "looked for here",
                "nobody there has a function with this name",
            ],
        ),
        (
            &["delay.cns"],
            "`SDL_Delay` is not in SDL3.js",
            &[
                "delay.cns:3:8",
                "not found",
                "looked for here",
                "only has what a game needs",
            ],
        ),
        (
            &["back.cns", "--libraries", "mine"],
            "`each` gets a function, and JavaScript cannot call that",
            &["back.cns:3:8", "not in a browser"],
        ),
    ] {
        let (code, out, err) = build(options);
        assert_eq!((code, out.as_str()), (1, ""), "{options:?}: {err}");
        let says = format!("[E0702] Error: {says}");
        assert!(
            err.starts_with(&says),
            "{options:?} should say `{says}`:\n{err}"
        );
        for part in parts {
            assert!(
                err.contains(part),
                "{options:?} should have `{part}`:\n{err}"
            );
        }
    }

    // The one in the folder is used instead of the one that `cns` has. Files for other programs are left out.
    let page = |program: &str, options: &[&str]| {
        let name = format!("{program}.cns");
        let made = build(&[&[name.as_str()], options].concat());
        assert_eq!(made, wrote(&format!("{program}-web/index.html")));
        std::fs::read_to_string(unpacked.dir.join(format!("{program}-web/index.html"))).unwrap()
    };
    let own = page("delay", &["--libraries", "mine"]);
    assert!(own.contains("// of somebody\n</script>") && !own.contains("Marcel Sondaar"));
    assert!(own.contains("var LIBRARIES = {\"SDL3.js\": \"SDL3\"};"));
    let usual = page("window", &["--libraries", "web"]);
    assert!(usual.contains("Marcel Sondaar") && !usual.contains("function number"));
    let without = page("hello", &["--libraries", "mine"]);
    assert!(without.contains("var LIBRARIES = {};") && without.matches("<script>").count() == 1);
}

/// The emulator for ARM does not tell a program that another one is missing. So `tests/arm/run.sh` leaves this out.
#[test]
fn there_is_no_compiler() {
    let mut unpacked = Unpacked::new("no_compiler");
    unpacked.put_all();
    let (_, other) = systems();
    let hello = ["--native", "--for", other.name, "hello.cns"];
    let says = format!(
        "there is no `no-gcc`, which `CC` names as the C compiler for {}. Leave out `CC` to use Zig\n",
        other.name
    );
    unpacked.fails(&hello, Some("no-gcc"), &says);
    unpacked.path = unpacked.dir.join("nothing").display().to_string();
    let says = format!(
        "programs for another system need Zig as their C compiler, and there is no `zig`. It is one download from \
         https://ziglang.org/download, and `cns` was tried with version 0.17.1. If you have another compiler for {}, \
         name it in the variable CC\n",
        other.name
    );
    unpacked.fails(&hello, None, &says);
    let says = "programs for a browser need Zig as their C compiler, and there is no `zig`. It is one download from \
                https://ziglang.org/download, and `cns` was tried with version 0.17.1\n";
    let hello = ["--native", "--for", "web", "hello.cns"];
    unpacked.fails(&hello, None, says);
    assert!(!unpacked.dir.join("hello").exists());
}
