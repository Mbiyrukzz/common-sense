//! `cns build --native --for`: what Zig is told, and what can be missing. These tests need no Zig, as a script takes its
//! place that calls the C compiler of this computer. So all programs here are really for this one.
//!
//! `tests/systems/run.sh` has the real Zig, and runs programs for all systems.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
mod common;

use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use cns_library::{SYSTEMS, System};
use flate2::Compression;
use flate2::write::GzEncoder;

/// The system of this computer, and another one.
fn systems() -> (&'static System, &'static System) {
    let is_this = |system: &&System| system.rust.starts_with(std::env::consts::ARCH);
    let (this, others): (Vec<_>, Vec<_>) = SYSTEMS.iter().partition(is_this);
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

    fn start(&self, cns: &Path, args: &[&str], cc: Option<&str>) -> (i32, String, String) {
        let mut command = Command::new(cns);
        command.args(args).current_dir(&self.dir);
        command.env("PATH", &self.path).env_remove("CC");
        command.env("XDG_CACHE_HOME", self.dir.join("cache"));
        if let Some(cc) = cc {
            command.env("CC", cc);
        }
        let output = command.output().unwrap();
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

    /// Libraries that fit, for all systems.
    fn put_all(&self) {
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

    /// A Zig that writes down what it was told, and leaves out what GCC does not know.
    fn put_zig(&self) {
        let log = self.dir.join("said");
        let script = r#"echo "$*" >> LOG
shift
for arg; do
    shift
    case $arg in -mcpu=*|-lunwind|-target|*-linux-gnu.*) ;; *) set -- "$@" "$arg" ;; esac
done
exec cc "$@"
"#;
        self.script("zig", &script.replace("LOG", log.to_str().unwrap()));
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

    fn run(&self, program: &str) -> String {
        let output = Command::new(self.dir.join(program)).output().unwrap();
        assert!(output.status.success());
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
    for system in &SYSTEMS {
        let args = ["build", "--native", "--for", system.name, "hello.cns"];
        assert_eq!(unpacked.cns(&args, None), wrote("hello"));
        assert_eq!(unpacked.run("hello"), "hello\n");
        let said = unpacked.said();
        let start = format!("cc -mcpu=baseline -target {} ", system.zig);
        assert!(said.iter().all(|line| line.starts_with(&start)), "{said:?}");
        let link = said.last().unwrap();
        assert!(link.contains(" -Wl,--gc-sections "), "{link}");
        // Nothing that was compiled for one system is taken for another.
        assert_eq!(compiled(&said), 4, "{said:?}");
        assert_eq!(unpacked.cns(&args, None), wrote("hello"));
        assert_eq!(compiled(&unpacked.said()), 0);
    }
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
    let args = ["build", "--native", "--for", other.name, "window.cns"];
    let (code, _, err) = unpacked.cns(&args, None);
    assert_eq!(code, 1);
    let wanted = format!(
        "[E0702] Error: there is no library `SDL3` for {}",
        other.name
    );
    assert!(err.starts_with(&wanted), "{err}");
    assert!(err.contains("window.cns:1:8"), "{err}");
}

#[test]
fn what_can_be_missing_or_wrong() {
    let unpacked = Unpacked::new("wrong");
    let (this, other) = systems();
    let hello = ["--native", "--for", other.name, "hello.cns"];

    let args = ["--native", "--for", "linux-riscv64", "hello.cns"];
    let says = "programs can be made for linux-x86_64 and linux-arm64, and not for `linux-riscv64`";
    unpacked.fails(&args, None, says);
    let args = ["--for", other.name, "hello.cns"];
    unpacked.fails(&args, None, "--for is for --native");
    let args = ["--c", "made", "--for", other.name, "hello.cns"];
    unpacked.fails(&args, None, "--for is for --native");
    let args = ["run", "--native", "--for", other.name, "hello.cns"];
    let says = "error: unknown option `--for`\n";
    assert_eq!(unpacked.cns(&args, None).2, says);

    // The library.
    let file = unpacked.file(other);
    let again = format!(
        "It comes with the download of `cns`, in the folder `systems`. If you have built `cns` yourself, run \
         `release/system.sh {}`\n",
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
    assert!(!unpacked.dir.join("hello").exists());
}
