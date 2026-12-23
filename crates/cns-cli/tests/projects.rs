//! Runs `cns` in and around a project, where it finds the files by itself.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A folder of its own for a test, with these files in it.
fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("projects")
        .join(name);
    // Left over from the last time.
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// The exit code and all output of `cns` in `dir`.
fn cns(dir: &Path, args: &[&str]) -> (i32, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    let output = command.args(args).current_dir(dir).output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    let text = String::from_utf8(text).unwrap();
    (output.status.code().unwrap(), text)
}

const MANIFEST: (&str, &str) = ("common.toml", "[package]\nname = \"my-api\"\n");

#[test]
fn a_project_is_found_from_inside_it() {
    let main = "import a/b\nfn main() { print(b.divide(6, 3))\nprint(b.divide(1, 0)) }";
    let b = "import c\npub fn divide(x: Int, y: Int) -> Int { return c.id(x) / y }";
    let c = "pub fn id(x: Int) -> Int { return x }";
    let dir = project(
        "inside",
        &[
            MANIFEST,
            ("src/main.cns", main),
            ("src/a/b.cns", b),
            ("src/c.cns", c),
        ],
    );
    let (code, text) = cns(&dir, &["run"]);
    assert_eq!(code, 3);
    assert!(text.starts_with("2\n"), "{text}");
    assert!(text.contains("in divide (src/a/b.cns:2:47)"), "{text}");
    assert!(text.contains("in main (src/main.cns:3:7)"), "{text}");

    let (_, text) = cns(&dir.join("src/a"), &["run"]);
    assert!(
        text.contains("in divide (../../src/a/b.cns:2:47)"),
        "{text}"
    );
    let (_, text) = cns(&dir.join("src/a"), &["run", "../main.cns"]);
    assert!(text.contains("in divide (../a/b.cns:2:47)"), "{text}");
    // Imports start at `src`, whichever file is named.
    let (_, text) = cns(&dir.join("src/a"), &["check", "b.cns"]);
    assert!(text.contains("E0302") && !text.contains("E0209"), "{text}");

    assert_eq!(cns(&dir, &["check"]), (0, "no errors\n".to_string()));
    let built = cns(&dir.join("src"), &["build"]);
    assert_eq!(built, (0, "wrote ../my-api.csbc\n".to_string()));
    assert!(cns(&dir, &["run", "my-api.csbc"]).1.starts_with("2\n"));
}

#[test]
fn a_file_outside_of_a_project_finds_its_neighbours() {
    let dir = project(
        "neighbours",
        &[
            ("main.cns", "import other\nfn main() { print(other.x()) }"),
            ("other.cns", "pub fn x() -> Int { return 1 }"),
        ],
    );
    assert_eq!(cns(&dir, &["run", "main.cns"]), (0, "1\n".to_string()));
    assert_eq!(cns(&dir, &["run", "./main.cns"]), (0, "1\n".to_string()));
    let from_above = cns(dir.parent().unwrap(), &["run", "neighbours/main.cns"]);
    assert_eq!(from_above, (0, "1\n".to_string()));
}

#[test]
fn mistakes_in_common_toml_are_shown() {
    let wrong = "[package]\nname = \"My Api\"\nauthor = \"me\"\n[dependencies]\nhttp = \"1.0\"";
    let main = ("src/main.cns", "fn main() { }");
    let dir = project("mistakes", &[("common.toml", wrong), main]);
    for args in [&["check"][..], &["check", "src/main.cns"]] {
        let (code, text) = cns(&dir, args);
        assert_eq!(code, 1);
        assert_eq!(text.matches("[E0601]").count(), 3, "{text}");
        for at in ["common.toml:2:8", "common.toml:3:1", "common.toml:4:2"] {
            assert!(text.contains(at), "{at}: {text}");
        }
    }
}

#[test]
fn check_covers_files_that_nothing_imports() {
    let forgotten = "import other\nfn f() -> Int { return other.gone() }";
    let dir = project(
        "forgotten",
        &[
            MANIFEST,
            ("src/main.cns", "fn main() { print(1) }"),
            ("src/deep/er/forgotten.cns", forgotten),
            ("src/other.cns", "pub fn here() { }"),
            ("elsewhere.cns", "not code"),
        ],
    );
    assert_eq!(cns(&dir, &["run"]), (0, "1\n".to_string()));
    let (code, text) = cns(&dir, &["check"]);
    assert_eq!(code, 1);
    assert!(
        text.contains("[E0311]") && text.ends_with("1 error\n"),
        "{text}"
    );
    assert!(text.contains("src/deep/er/forgotten.cns:2:30"), "{text}");
}

#[test]
fn unreadable_modules_are_reported() {
    let main = "import bad\nimport folder\nimport gone\nfn main() { }";
    let dir = project("unreadable", &[MANIFEST, ("src/main.cns", main)]);
    std::fs::write(dir.join("src/bad.cns"), [0xff, 0xfe]).unwrap();
    std::fs::create_dir(dir.join("src/folder.cns")).unwrap();
    let (code, text) = cns(&dir, &["check"]);
    assert_eq!(code, 1);
    assert_eq!(text.matches("[E0209]").count(), 3, "{text}");
    assert!(text.contains("src/bad.cns is not valid UTF-8"), "{text}");
    // Even if nothing imports it.
    std::fs::write(dir.join("src/main.cns"), "fn main() { }").unwrap();
    let (code, text) = cns(&dir, &["check"]);
    assert_eq!(code, 2);
    assert!(text.contains("src/bad.cns is not valid UTF-8"), "{text}");
}
