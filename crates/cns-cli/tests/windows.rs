//! What is different about `cns` itself on Windows.

#![cfg(windows)]

#[allow(dead_code)]
mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use common::{cns, folder};

/// `cns run --native` with a place of its own for what it keeps.
fn native(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    command.args(["run", "--native"]).args(args);
    command
        .current_dir(dir)
        .env("LOCALAPPDATA", dir.join("kept"));
    command.env_remove("XDG_CACHE_HOME");
    command
}

fn said(output: &Output) -> (Option<i32>, String, String) {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    (output.status.code(), out, err)
}

fn fine(out: &str) -> (Option<i32>, String, String) {
    (Some(0), out.to_string(), String::new())
}

/// All files that `cns` keeps for the program.
fn kept(dir: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(dir.join("kept/cns/native")).unwrap();
    let all = all.map(|entry| entry.unwrap().path());
    let own = all
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>()
        .remove(0);
    let files = std::fs::read_dir(own).unwrap();
    files.map(|entry| entry.unwrap().path()).collect()
}

/// Windows does not replace a program that runs.
#[test]
fn a_program_can_change_while_it_runs() {
    let first = "fn main() {\n    print(\"first\")\n    print(match Input.line() { Some(line) => line, None => \"nothing\" })\n}\n";
    let dir = folder("changes", &[("main.cns", first)]);
    let mut running = native(&dir, &["main.cns"]);
    running.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut running = running.stderr(Stdio::piped()).spawn().unwrap();
    // It says this once it runs.
    let mut line = [0; 6];
    let out = running.stdout.as_mut().unwrap();
    std::io::Read::read_exact(out, &mut line).unwrap();
    assert_eq!(&line, b"first\n");
    let count = |end: &str| {
        let files = kept(&dir);
        let files = files.iter();
        files
            .filter(|path| path.extension().is_some_and(|own| own == end))
            .count()
    };
    for number in ["second", "third"] {
        let source = format!("fn main() {{ print(\"{number}\") }}\n");
        std::fs::write(dir.join("main.cns"), source).unwrap();
        for _ in 0..2 {
            let output = native(&dir, &["main.cns"]).output().unwrap();
            assert_eq!(said(&output), fine(&format!("{number}\n")));
        }
        assert_eq!((count("exe"), count("old")), (1, 1));
    }
    running
        .stdin
        .take()
        .unwrap()
        .write_all(b"a line\n")
        .unwrap();
    let output = running.wait_with_output().unwrap();
    assert_eq!(said(&output), fine("a line\n"));
    // Now nobody needs the old one any more.
    std::fs::write(dir.join("main.cns"), "fn main() { print(4) }\n").unwrap();
    let output = native(&dir, &["main.cns"]).output().unwrap();
    assert_eq!(said(&output), fine("4\n"));
    assert_eq!((count("exe"), count("old")), (1, 0));
}

/// It has to be next to the program, and can change without it.
#[test]
fn a_library_comes_from_a_folder() {
    let main =
        "extern \"number\" { fn number() -> Int32 }\nfn main() { print(unsafe { number() }) }\n";
    let dir = folder("library", &[("main.cns", main), ("libraries/a.txt", "")]);
    let make = |number: i32| {
        let code = format!("__declspec(dllexport) int number(void) {{ return {number}; }}\n");
        std::fs::write(dir.join("number.c"), code).unwrap();
        let args = ["cc", "-shared", "number.c", "-o", "libraries/number.dll"];
        let made = Command::new("zig").args(args).current_dir(&dir).output();
        let (code, _, err) = said(&made.unwrap());
        assert_eq!(code, Some(0), "{err}");
    };
    for number in [1, 2] {
        make(number);
        let args = ["--libraries", "libraries", "main.cns"];
        let output = native(&dir, &args).output().unwrap();
        assert_eq!(said(&output), fine(&format!("{number}\n")));
    }
    let (code, out, err) = cns(
        &dir,
        &["build", "--native", "--libraries", "libraries", "main.cns"],
    );
    let wrote = "wrote main.exe\nwrote number.dll\n";
    assert_eq!((code, out.as_str(), err.as_str()), (0, wrote, ""));
    let output = Command::new(dir.join("main.exe")).output().unwrap();
    assert_eq!(said(&output), fine("2\n"));

    let (code, _, err) = cns(&dir, &["build", "--native", "main.cns"]);
    assert_eq!(code, 1, "{err}");
    let why = "Windows has no place where all libraries are";
    assert!(err.contains(why), "{err}");
}

/// Otherwise, the program would not work on Linux.
#[test]
fn capital_letters_in_names_count() {
    let files = [
        ("main.cns", "import orders\nfn main() { orders.show() }\n"),
        ("Orders.cns", "pub fn show() { print(1) }\n"),
    ];
    let dir = folder("letters", &files);
    let (code, _, err) = cns(&dir, &["check", "main.cns"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("there is no orders.cns"), "{err}");
    assert!(err.contains("rename Orders.cns to orders.cns"), "{err}");
}

/// Git for Windows and some editors end lines with both.
#[test]
fn lines_can_end_with_two_letters() {
    let source = "fn main() {\r\n    print(\"a\")\r\n    print(1 / 0)\r\n}\r\n";
    let dir = folder("lines", &[("parts/main.cns", source)]);
    let (code, out, err) = cns(&dir, &["run", r"parts\main.cns"]);
    assert_eq!((code, out.as_str()), (3, "a\n"));
    assert!(err.contains("in main (parts/main.cns:3:"), "{err}");
}
