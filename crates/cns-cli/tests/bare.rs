//! Programs without a system do the same as all others. They run in QEMU here, and what they write to the serial port
//! is their output. Without QEMU, only what does not need it is tried.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;
#[path = "common/programs.rs"]
mod programs;
#[allow(dead_code)]
#[path = "common/tasks.rs"]
mod tasks;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::Random;
use native::{CACHE, in_parallel, outcome, scratch, text};

/// The `common.toml` of a program without a system.
fn manifest(memory: &str) -> String {
    format!("[package]\nname = \"tiny\"\nsystem = \"none\"\nmemory = \"{memory}\"\n")
}

/// Makes a project, whose files are these and `common.toml`.
fn project(name: &str, memory: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = scratch(name);
    std::fs::create_dir(dir.join("src")).unwrap();
    std::fs::write(dir.join("common.toml"), manifest(memory)).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join("src").join(name), text).unwrap();
    }
    dir
}

fn has_qemu() -> bool {
    let version = Command::new("qemu-system-x86_64").arg("--version").output();
    let has_qemu = cfg!(target_arch = "x86_64") && version.is_ok();
    if !has_qemu {
        println!("there is no QEMU for this, so nothing was tried");
    }
    has_qemu
}

/// The exit code of `cns` in this folder, and all that it writes. Errors come at the end.
fn cns(dir: &Path, args: &[&str]) -> (i32, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    command.args(args).current_dir(dir);
    command.env("XDG_CACHE_HOME", &*CACHE);
    let (code, out, err) = outcome(&command.output().unwrap());
    let all = out + &err;
    // The report about too many calls is cut off after the first one.
    let end = all.find("[R0003]").and_then(|at| {
        let first = all[at..].match_indices('\n').nth(1)?;
        Some(at + first.0)
    });
    let end = end.unwrap_or(all.len());
    (code.unwrap(), all[..end].trim_end().to_string())
}

/// Runs a project in the VM, and then without a system.
fn both(dir: &Path) -> ((i32, String), (i32, String)) {
    (cns(dir, &["run"]), cns(dir, &["run", "--native"]))
}

fn check(dir: &Path) -> Result<(), String> {
    let (wanted, found) = both(dir);
    match wanted == found {
        true => Ok(()),
        false => Err(format!(
            "in the VM:\n{wanted:?}\nwithout a system:\n{found:?}"
        )),
    }
}

/// All test programs and examples that need no options and no other package.
fn all_programs() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut programs = Vec::new();
    for folder in ["tests/conformance", "tests/speed", "examples"] {
        for entry in std::fs::read_dir(root.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            let is_program = match path.is_dir() {
                true => path.join("main.cns").is_file(),
                false => path.extension().is_some_and(|extension| extension == "cns"),
            };
            // Whatever has an error is the same everywhere.
            let name = path.file_name().unwrap().to_string_lossy();
            if is_program && !name.starts_with("error_") {
                programs.push(path);
            }
        }
    }
    programs.sort();
    programs
}

#[test]
fn every_program_does_the_same() {
    if !has_qemu() {
        return;
    }
    let programs = all_programs();
    let (same, needing) = (AtomicUsize::new(0), AtomicUsize::new(0));
    in_parallel(programs.len(), |i| {
        let program = &programs[i];
        let dir = project(&format!("programs/{i}"), "256 MiB", &[]);
        let files: Vec<PathBuf> = match program.is_dir() {
            true => {
                let entries = std::fs::read_dir(program).unwrap();
                entries.map(|entry| entry.unwrap().path()).collect()
            }
            false => vec![program.clone()],
        };
        for file in &files {
            if !file.is_file() {
                return Ok(());
            }
            let name = match program.is_dir() {
                true => file.file_name().unwrap().to_string_lossy().into_owned(),
                false => "main.cns".to_string(),
            };
            std::fs::copy(file, dir.join("src").join(name)).unwrap();
        }
        let main = std::fs::read_to_string(dir.join("src/main.cns")).unwrap();
        let is_other =
            |line: &str| line.starts_with("// options: ") || line.starts_with("extern \"");
        if main.lines().any(is_other) {
            return Ok(());
        }
        let (wanted, found) = both(&dir);
        if wanted.1.contains("[E0603]") {
            needing.fetch_add(1, Ordering::Relaxed);
        } else {
            same.fetch_add(1, Ordering::Relaxed);
        }
        match wanted == found {
            true => Ok(()),
            // There is less memory for calls than there may be calls.
            false if wanted.1.contains("[R0003]") && found.1.contains("[R0010]") => Ok(()),
            false => Err(format!(
                "{}, in the VM:\n{wanted:?}\nwithout a system:\n{found:?}",
                program.display()
            )),
        }
    });
    let (same, needing) = (same.into_inner(), needing.into_inner());
    println!("{same} programs do the same, and {needing} need a system");
    assert!(same >= 140 && needing >= 5, "{same} and {needing}");
}

#[test]
fn random_programs_do_the_same() {
    if !has_qemu() {
        return;
    }
    let (same, stopped) = (AtomicUsize::new(0), AtomicUsize::new(0));
    in_parallel(24, |i| {
        let source = match i % 2 {
            0 => programs::random_program(1000 + i as u64),
            _ => tasks::Writer::program(Random(1000 + i as u64), true),
        };
        let dir = project(&format!("random/{i}"), "64 MiB", &[("main.cns", &source)]);
        let budget = cns(&dir, &["run", "--budget", "1000000"]);
        if budget.0 == 1 || budget.1.contains("[R0006]") {
            return Ok(());
        }
        same.fetch_add(1, Ordering::Relaxed);
        stopped.fetch_add(usize::from(budget.0 != 0), Ordering::Relaxed);
        check(&dir)
    });
    let (same, stopped) = (same.into_inner(), stopped.into_inner());
    println!("{same} programs do the same, and {stopped} of these are stopped");
    assert!(same >= 12, "only {same} programs compile");
}

const MEMORY: &str = r#"
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static uint64_t state;

static uint64_t next(uint64_t below) {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    return state % below;
}

enum { PLACE = 300, BLOCKS = 200 };

/* Every size and place of a small block, compared with a loop that cannot be wrong. */
int64_t copies(int64_t seed) {
    state = seed;
    static uint8_t bytes[4096], wanted[4096];
    for (int round = 0; round < 40000; round++) {
        for (int i = 0; i < PLACE; i++) bytes[i] = wanted[i] = next(256);
        size_t size = round % 100 ? next(130) : next(PLACE);
        size_t from = next(PLACE - size + 1), to = next(PLACE - size + 1);
        int value = next(256);
        switch (round % 3) {
        case 0:
            for (size_t i = 0; i < size; i++) wanted[to + i] = value;
            if (memset(bytes + to, value, size) != bytes + to) return round;
            break;
        case 1: {
            uint8_t before[PLACE];
            for (size_t i = 0; i < size; i++) before[i] = wanted[from + i];
            for (size_t i = 0; i < size; i++) wanted[to + i] = before[i];
            if (memmove(bytes + to, bytes + from, size) != bytes + to) return round;
            break;
        }
        case 2: {
            size_t same = 0;
            while (same < size && bytes[from + same] == bytes[to + same]) same++;
            int found = memcmp(bytes + from, bytes + to, size);
            int is = same == size ? 0 : bytes[from + same] - bytes[to + same];
            if ((found < 0) != (is < 0) || (found > 0) != (is > 0)) return round;
            size_t at = 0;
            while (at < size && bytes[from + at] != value) at++;
            void *there = memchr(bytes + from, value, size);
            if (there != (at < size ? bytes + from + at : 0)) return round;
        }
        }
        for (int i = 0; i < PLACE; i++)
            if (bytes[i] != wanted[i]) return round;
    }
    /* Large ones, in both directions. */
    static uint8_t large[1 << 16];
    for (int round = 0; round < 60; round++) {
        for (size_t i = 0; i < sizeof(large); i++) large[i] = i * 7 + round;
        size_t size = 1000 + next(40000), from = next(20000), to = round % 3 ? from + next(200) : next(20000);
        memmove(large + to, large + from, size);
        for (size_t i = 0; i < size; i++)
            if (large[to + i] != (uint8_t)((from + i) * 7 + round)) return -round;
        size_t behind = to + size;
        if (large[behind] != (uint8_t)(behind * 7 + round)) return -round;
    }
    return 0;
}

/* Blocks of all sizes, whose bytes nobody else may change. */
int64_t blocks(int64_t seed, int64_t rounds) {
    state = seed;
    static uint8_t *block[BLOCKS];
    static size_t size[BLOCKS];
    for (int64_t round = 0; round < rounds; round++) {
        int i = next(BLOCKS);
        uint8_t mark = i * 31 + 1;
        for (size_t at = 0; at < size[i]; at += size[i] > 5000 ? 97 : 1)
            if (block[i][at] != mark) return round + 1;
        size_t wanted = next(20) ? next(3000) : next(12) ? next(30000) : next(600000);
        if (round >= rounds - 5000) wanted = 0;
        switch (wanted ? next(4) : 0) {
        case 0:
            free(block[i]);
            block[i] = 0;
            size[i] = 0;
            continue;
        case 1: {
            uint8_t *larger = realloc(block[i], wanted);
            if (!larger) return -round - 1;
            for (size_t at = 0; at < (size[i] < wanted ? size[i] : wanted); at += 61)
                if (larger[at] != mark) return round + 1;
            block[i] = larger;
            break;
        }
        case 2: {
            free(block[i]);
            void *aligned;
            size_t align = 16 << next(7);
            if (posix_memalign(&aligned, align, wanted)) return -round - 1;
            if ((uintptr_t)aligned % align) return round + 1;
            block[i] = aligned;
            break;
        }
        default:
            free(block[i]);
            block[i] = calloc(wanted, 1);
            if (!block[i]) return -round - 1;
            for (size_t at = 0; at < wanted; at += 13)
                if (block[i][at]) return round + 1;
        }
        if ((uintptr_t)block[i] % 16) return round + 1;
        size[i] = wanted;
        memset(block[i], mark, wanted);
    }
    for (int i = 0; i < BLOCKS; i++) free(block[i]);
    return 0;
}
"#;

/// The functions for memory in `cns_bare.c`, which every other program uses too. What a program gives back is there for
/// all others: the lists after that need nearly all of it.
#[test]
fn memory_is_right() {
    if !has_qemu() {
        return;
    }
    let main = r#"
extern "memory.c" {
    fn copies(seed: Int) -> Int
    fn blocks(seed: Int, rounds: Int) -> Int
}

fn sum(count: Int) -> Int {
    var all: List<Int> = []
    for i in 0..count { all.push(i) }
    var sum = 0
    for n in all { sum += n }
    return sum
}

fn small(count: Int) -> Int {
    var all: List<String> = []
    for i in 0..count { all.push("number ${i}") }
    return all.len()
}

fn work(id: Int) -> Int {
    return sum(id % 100) + small(id % 10)
}

fn main() {
    print(unsafe { copies(12345) })
    for seed in 1..4 { print(unsafe { blocks(seed, 60000) }) }
    // All tasks at once need more than there is, but not one after the other.
    var all = 0
    for round in 0..20 {
        scope {
            var tasks: List<Task<Int>> = []
            for id in 0..200 { tasks.push(spawn work(id)) }
            for n in tasks.wait_all() { all += n }
        }
    }
    print(all)
    for i in 0..10 {
        print(sum(1000000))
        print(small(150000))
    }
    print(sum(3000000))
}
"#;
    let files = [("main.cns", main), ("memory.c", MEMORY)];
    let dir = project("memory", "16 MiB", &files);
    let (code, out) = cns(&dir, &["run", "--native"]);
    let (before, report) = out.split_once("[R0010]").unwrap_or((&out, ""));
    let lines: Vec<&str> = before.lines().collect();
    assert_eq!(lines[..4], ["0"; 4], "{out}");
    let repeated = &lines[5..];
    assert_eq!(repeated.len(), 20, "{out}");
    for pair in repeated.chunks(2) {
        assert_eq!(pair, ["499999500000", "150000"]);
    }
    assert!(report.contains("in sum (src/main.cns:9:25)"), "{out}");
    assert_eq!(code, 3);
}

/// What only happens without a system.
#[test]
fn errors_of_the_processor() {
    if !has_qemu() {
        return;
    }
    let source = |what: &str| {
        format!(
            "import std/raw\n\nextern \"wrong.c\" {{\n    fn unknown()\n    fn read(at: UInt64) -> Int\n}}\n\n\
             fn at(address: UInt64) -> Int {{\n    let place: Pointer<Int> = raw.at(address)\n    \
             return unsafe {{ place.read(0) }}\n}}\n\n\
             fn deep(n: Int) -> Int {{ return if n == 0 {{ 0 }} else {{ 1 + deep(n - 1) }} }}\n\n\
             fn main() -> Result<Int, String> {{\n    print(\"start\")\n    {what}\n    return Ok(0)\n}}\n"
        )
    };
    let c = "void unknown(void) { __asm__(\"ud2\"); }\n\
             long read(unsigned long at) { return *(volatile long *)at; }\n";
    let main = "  in main (src/main.cns:17:";
    let cases = [
        ("return Ok(0)", 0, "".to_string()),
        ("return Ok(126)", 126, "".to_string()),
        // QEMU has no more than that.
        ("return Ok(255)", 126, "".to_string()),
        ("return Err(\"no\")", 1, "error: no".to_string()),
        (
            "print(at(0x5000000000))",
            3,
            format!(
                "[R0037] Stopped: there is no memory at the address 0x5000000000\n  \
                 in at (src/main.cns:10:21)\n{main}11)"
            ),
        ),
        (
            // Nothing is at the start, so that this is found.
            "print(at(8))",
            3,
            format!(
                "[R0037] Stopped: there is no memory at the address 0x8\n  \
                 in at (src/main.cns:10:21)\n{main}11)"
            ),
        ),
        (
            "print(at(0x8000000000000000))",
            3,
            format!(
                "[R0037] Stopped: the processor does not allow this, or there can be no such address\n  \
                 in at (src/main.cns:10:21)\n{main}11)"
            ),
        ),
        (
            "unsafe { unknown() }",
            3,
            format!(
                "[R0037] Stopped: the processor does not know this instruction\n  \
                 in unknown (src/main.cns:4:8)\n{main}14)"
            ),
        ),
        (
            "print(unsafe { read(0x5000000000) })",
            3,
            format!(
                "[R0037] Stopped: there is no memory at the address 0x5000000000\n  \
                 in read (src/main.cns:5:8)\n{main}20)"
            ),
        ),
    ];
    in_parallel(cases.len() + 1, |i| {
        let what = cases.get(i).map_or("print(deep(10000000))", |case| case.0);
        let files = [("main.cns", &*source(what)), ("wrong.c", c)];
        let dir = project(&format!("wrong/{i}"), "4 MiB", &files);
        let (code, out) = cns(&dir, &["run", "--native"]);
        let Some((_, wanted_code, wanted)) = cases.get(i) else {
            // The memory is used up before there are too many calls.
            let is_shown = out.starts_with("start\n[R0010]") && out.contains(" more calls ...");
            let is_right = is_shown && out.ends_with(&format!("{main}11)"));
            return is_right.then_some(()).ok_or(out);
        };
        let wanted = format!("start\n{wanted}").trim_end().to_string();
        match (code, &out) == (*wanted_code, &wanted) {
            true => Ok(()),
            false => Err(format!(
                "{what} ends with {code}:\n{out}\nnot {wanted_code}:\n{wanted}"
            )),
        }
    });
}

/// Time goes on, and the processor rests until then.
#[test]
fn the_clock() {
    if !has_qemu() {
        return;
    }
    let source = "fn main() {\n    print(Time.now().to_unix())\n    let start = Time.now()\n    \
                  scope {\n        for i in 1..6 { spawn later(i) }\n    }\n    \
                  let took = Time.now() - start\n    \
                  print(took >= Duration.milliseconds(500) && took < Duration.milliseconds(700))\n}\n\n\
                  fn later(i: Int) {\n    sleep(Duration.milliseconds(i * 100))\n    print(i)\n}\n";
    let dir = project("clock", "1 MiB", &[("main.cns", source)]);
    let (code, out) = cns(&dir, &["run", "--native"]);
    let mut lines = out.lines();
    let shown: u64 = lines.next().unwrap().parse().unwrap();
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    assert!(shown.abs_diff(now) <= 5, "{shown} is not {now}");
    assert_eq!(lines.collect::<Vec<_>>(), ["1", "2", "3", "4", "5", "true"]);
    assert_eq!(code, 0);
}

/// What the compiler says about a program that needs a system. The tests of a project do not run without one.
#[test]
fn what_needs_a_system() {
    let source = "import std/http\nimport std/sql\nimport report\n\nfn main() {\n    report.save(\"x\")\n    \
                  match Env.get(\"HOME\") {\n        Some(home) => print(home),\n        None => print(\"none\")\n    }\n    \
                  match ask() {\n        Some(line) => print(line),\n        None => print(\"none\")\n    }\n}\n\n\
                  fn ask() -> Option<String> { return Input.line() }\n\n\
                  test \"files\" { report.save(\"y\") }\n";
    let report = "pub fn save(text: String) {\n    match File.write(\"a\", text) {\n        \
                  Ok(n) => print(n),\n        Err(e) => print(e)\n    }\n}\n";
    let dir = project(
        "needs",
        "1 MiB",
        &[("main.cns", source), ("report.cns", report)],
    );
    for args in [
        &["check"][..],
        &["run"],
        &["run", "--native"],
        &["build", "--native"],
        &["test"],
    ] {
        let (code, out) = cns(&dir, args);
        assert_eq!(code, 1, "{args:?}: {out}");
        for wanted in [
            "[E0603] Error: a program without a system cannot use files",
            "`main > report.save > File.write`, and common.toml says `system = \"none\"`",
            "[E0603] Error: a program without a system cannot read environment variables or arguments",
            "`main > Env.get`",
            "[E0603] Error: a program without a system cannot read what somebody types",
            "`main > ask > Input.line`",
            "3 errors",
        ] {
            assert!(out.contains(wanted), "{args:?}: {out}\nhas no {wanted}");
        }
    }
    let only_tests = source.replace("    report.save(\"x\")\n", "    print(1)\n");
    let only_tests = only_tests.replace("Env.get(\"HOME\")", "find()");
    let only_tests = only_tests.replace("Input.line()", "Some(\"\")");
    let only_tests = only_tests + "\nfn find() -> Option<String> { return None }\n";
    std::fs::write(dir.join("src/main.cns"), only_tests).unwrap();
    assert_eq!(cns(&dir, &["check"]), (0, "no errors".to_string()));
    let (code, out) = cns(&dir, &["test"]);
    assert!(code == 0 && out.contains("1 test passed"), "{out}");
}

#[test]
fn what_can_go_wrong_when_starting() {
    let main = "extern \"SDL3\" { fn SDL_Quit() }\n\nfn main() { unsafe { SDL_Quit() } }\n";
    let dir = project("starting", "1 MiB", &[("main.cns", main)]);
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        let (code, out) = cns(&dir, &["build", "--native"]);
        assert_eq!(code, 1);
        assert!(
            out.contains("[E0702] Error: there are no libraries without a system"),
            "{out}"
        );
    }

    std::fs::write(dir.join("src/main.cns"), "fn main() { print(1) }").unwrap();
    let wanted = "error: a program without a system gets no arguments";
    assert_eq!(
        cns(&dir, &["run", "--native", "--", "a"]),
        (2, wanted.to_string())
    );

    // The C compiler is there, but not QEMU.
    let tools = scratch("tools");
    for tool in ["cc", "as", "ld"] {
        let paths = std::env::var_os("PATH").unwrap();
        let mut paths = std::env::split_paths(&paths).map(|path| path.join(tool));
        let Some(path) = paths.find(|path| path.is_file()) else {
            return;
        };
        std::os::unix::fs::symlink(path, tools.join(tool)).unwrap();
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    command.args(["run", "--native"]).current_dir(&dir);
    command.env("PATH", &tools).env("XDG_CACHE_HOME", &*CACHE);
    let output = command.output().unwrap();
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        let report = text(&output.stderr);
        assert!(
            report.contains("and there is no `qemu-system-x86_64`. Install it"),
            "{report}"
        );
        assert_eq!(output.status.code(), Some(2));
    }
}
