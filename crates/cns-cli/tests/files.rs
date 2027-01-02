//! Runs programs that use files, on the disk and in simulated runs, and as native programs.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

/// A folder of its own for a test, with these files in it.
fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("files")
        .join(name);
    // Left over from the last time.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    dir
}

/// Where object files of native programs are kept. Nothing is there at the start.
static CACHE: LazyLock<PathBuf> = LazyLock::new(|| folder("cache", &[]));

/// The exit code, stdout and stderr of `cns` in `dir`.
fn cns(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    command.env("XDG_CACHE_HOME", &*CACHE);
    let output = command.args(args).current_dir(dir).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    let (out, err) = (text(output.stdout), text(output.stderr));
    (output.status.code().unwrap(), out, err)
}

/// The same for a native program that is made from a file in `dir`.
fn native(dir: &Path, options: &[&str], program: &str) -> (i32, String, String) {
    // Not in `dir`, as some tests look at everything that is there.
    let name = format!("{}-{program}.native", dir.file_name().unwrap().display());
    let made = dir.with_file_name(name);
    let args = [&["build", "--native", program], options];
    let built = cns(
        dir,
        &[&args.concat()[..], &["-o", made.to_str().unwrap()]].concat(),
    );
    assert_eq!(built.0, 0, "{}", built.2);
    let output = Command::new(&made).current_dir(dir).output().unwrap();
    std::fs::remove_file(made).unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    let (out, err) = (text(output.stdout), text(output.stderr));
    (output.status.code().unwrap(), out, err)
}

/// The names of the files in `dir`, and what is in them. If it is no text, these are its bytes.
fn content(dir: &Path) -> Vec<(String, String)> {
    let entries = std::fs::read_dir(dir).unwrap();
    let mut files: Vec<(String, String)> = entries
        .map(|entry| entry.unwrap())
        .map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            let text = String::from_utf8(std::fs::read(entry.path()).unwrap());
            (
                name,
                text.unwrap_or_else(|no| format!("{:?}", no.as_bytes())),
            )
        })
        .collect();
    files.sort();
    files
}

const CHANGE: &str = r#"
fn change() -> Result<Int, FileError> {
    print(File.read("old.txt")?)
    File.write("new.txt", "new")?
    File.append("log.txt", "two\n")?
    File.write("old.txt", "changed")?
    print(File.remove("gone.txt")?)
    File.write("short.txt", "x")?
    File.remove("short.txt")?
    print(File.read("old.txt")?)
    print(File.read("log.txt")?)
    print(File.list(".")?.join(" "))
    return File.append("missing/log.txt", "")
}

fn main() {
    match change() {
        Ok(size) => print(size)
        Err(error) => print(error)
    }
}
"#;

const CHANGED: &str = "old\ntrue\nchanged\none\ntwo\n\n\
                       log.txt main.cns new.txt old.txt\nthere is no such file or folder\n";

#[test]
fn programs_change_files_on_the_disk() {
    let files = [
        ("main.cns", CHANGE),
        ("old.txt", "old"),
        ("log.txt", "one\n"),
        ("gone.txt", ""),
    ];
    let expected = [
        ("log.txt", "one\ntwo\n"),
        ("main.cns", CHANGE),
        ("new.txt", "new"),
        ("old.txt", "changed"),
    ];
    let expected = expected.map(|(name, text)| (name.to_string(), text.to_string()));
    for is_native in [false, true] {
        let dir = folder(if is_native { "disk_native" } else { "disk" }, &files);
        let (code, out, err) = match is_native {
            true => native(&dir, &[], "main.cns"),
            false => cns(&dir, &["run", "main.cns"]),
        };
        assert_eq!((code, out.as_str(), err.as_str()), (0, CHANGED, ""));
        assert_eq!(content(&dir), expected);
    }
}

/// These programs do everything that there is for files. As conformance tests they only run with
/// a simulated disk.
#[test]
fn native_programs_use_files_like_others() {
    for name in ["files.cns", "files_bytes.cns"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance");
        let source = std::fs::read_to_string(path.join(name)).unwrap();
        let expected = source
            .lines()
            .filter_map(|line| line.split_once("// expect: "));
        let expected: String = expected.map(|(_, text)| format!("{text}\n")).collect();
        let files = [(name, source.as_str())];
        let (here, there) = (folder("same", &files), folder("same_native", &files));
        let result = cns(&here, &["run", name]);
        assert_eq!(result, (0, expected, String::new()));
        assert_eq!(native(&there, &[], name), result);
        assert_eq!(content(&there), content(&here));
    }
}

#[test]
fn simulated_runs_leave_the_disk_alone() {
    let files = [
        ("main.cns", CHANGE),
        ("old.txt", "old"),
        ("log.txt", "one\n"),
        ("gone.txt", ""),
    ];
    let dir = folder("simulated", &files);
    let before = content(&dir);
    for options in [
        &["--now", "2026-01-01T00:00:00Z"][..],
        &["--seed", "3"],
        &["--seed", "3", "--now", "2026-01-01T00:00:00Z"],
    ] {
        let (code, out, err) = cns(&dir, &[&["run", "main.cns"], options].concat());
        assert_eq!((code, out.as_str()), (0, CHANGED), "{options:?}: {err}");
        let (first, rest) = err.split_once('\n').unwrap();
        assert!(first.contains("nothing on the disk has changed"), "{err}");
        let shown: Vec<&str> = rest.lines().map(str::trim).collect();
        assert_eq!(
            shown,
            ["gone.txt (removed)", "log.txt", "new.txt", "old.txt"]
        );
        assert_eq!(content(&dir), before);
    }
    // Nothing is said if there is nothing to say.
    let main = "fn main() { let _ = File.read(\"old.txt\") }";
    std::fs::write(dir.join("read.cns"), main).unwrap();
    let (code, _, err) = cns(&dir, &["run", "read.cns", "--seed", "1"]);
    assert_eq!((code, err.as_str()), (0, ""));
    // Not every one of many files.
    let main = "fn main() { for i in 0..14 { let _ = File.write(\"many-${i}\", \"\") } }";
    std::fs::write(dir.join("many.cns"), main).unwrap();
    let (_, _, err) = cns(&dir, &["run", "many.cns", "--seed", "1"]);
    assert!(err.ends_with("\n  ... 4 more ...\n"), "{err}");
    assert_eq!(err.lines().count(), 12, "{err}");
}

/// Both tasks read the number before one of them writes it.
const FOLDERS: &str = r#"
fn change() -> Result<Int, FileError> {
    print(File.make_folder("new/a/b")?)
    print(File.make_folder("new/a")?)
    print(File.make_folder("old/c/")?)
    File.write("new/a/b/text.txt", "text")?
    print(File.list("new/a")?.join(" "))
    print(File.list(".")?.join(" "))
    print(File.make_folder("old/text.txt/d")?)
    return Ok(0)
}

fn main() -> Result<Int, FileError> {
    print(change()?)
    return Ok(0)
}
"#;

/// Folders are made with all that are missing on the way. A simulated run only says which.
#[test]
fn folders() {
    let start = || {
        let dir = folder("folders", &[("main.cns", FOLDERS)]);
        std::fs::create_dir(dir.join("old")).unwrap();
        std::fs::write(dir.join("old/text.txt"), "").unwrap();
        dir
    };
    let out = "true\nfalse\ntrue\nb\nmain.cns new old\n";
    let err = "error: there is a file in the way\n";
    for run in [
        |dir: &Path| cns(dir, &["run", "main.cns"]),
        |dir: &Path| native(dir, &[], "main.cns"),
    ] {
        let dir = start();
        assert_eq!(run(&dir), (1, out.to_string(), err.to_string()));
        assert!(dir.join("old/c").is_dir());
        let text = std::fs::read_to_string(dir.join("new/a/b/text.txt"));
        assert_eq!(text.unwrap(), "text");
    }

    let dir = start();
    let options = ["run", "main.cns", "--now", "2026-01-01T00:00:00Z"];
    let (code, simulated, said) = cns(&dir, &options);
    assert_eq!((code, simulated.as_str()), (1, out), "{said}");
    let list = said.strip_prefix(err).unwrap();
    let wanted = "\
        \x20 new (new folder)\n\
        \x20 new/a (new folder)\n\
        \x20 new/a/b (new folder)\n\
        \x20 new/a/b/text.txt\n\
        \x20 old/c (new folder)\n";
    assert!(list.ends_with(wanted), "{list}");
    assert!(!dir.join("new").exists() && !dir.join("old/c").exists());
}

#[test]
fn seeds_find_tasks_that_change_the_same_file() {
    let main = r#"
fn number() -> Int {
    return match File.read("count.txt") {
        Ok(text) => match text.parse_int() { Some(n) => n, None => -1 }
        Err(_) => -1
    }
}

fn add() { let _ = File.write("count.txt", to_string(number() + 1)) }

fn main() {
    scope { for _ in 0..2 { spawn add() } }
    assert(number() == 7)
}
"#;
    let dir = folder("count", &[("main.cns", main), ("count.txt", "5")]);
    let (code, _, err) = cns(&dir, &["run", "main.cns", "--seeds", "1000"]);
    assert_eq!(code, 3, "{err}");
    assert!(err.starts_with("[R0021]"), "{err}");
    let seed = err.split("--seed ").nth(1).unwrap().trim();
    // If seeds saw what others wrote, most would be wrong for that reason, starting
    // with the second one.
    let wrong = (1..=20).filter(|seed| {
        let seed = seed.to_string();
        cns(&dir, &["run", "main.cns", "--seed", &seed]).0 != 0
    });
    let wrong: Vec<i32> = wrong.collect();
    assert_eq!(wrong[0].to_string(), seed);
    assert!(wrong.len() < 20, "{wrong:?}");
    assert_eq!(content(&dir)[0].1, "5");
    // First come, first served works out.
    let (code, _, err) = cns(&dir, &["run", "main.cns"]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(content(&dir)[0].1, "7");
}

#[test]
fn large_files_cannot_use_more_memory_than_allowed() {
    let main = r#"
fn main() {
    for name in ["small", "large"] {
        match File.read(name) {
            Ok(text) => print(text.len())
            Err(error) => print(error)
        }
    }
}
"#;
    let dir = folder("large", &[("main.cns", main)]);
    // Zeros that take up no space on the disk.
    for (name, size) in [("small", 3 << 20), ("large", (64 << 20) + 1)] {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        file.set_len(size).unwrap();
    }
    let expected = "3145728\nthe file is larger than a String can be, which is 64 MiB\n";
    for (code, out, _) in [
        cns(&dir, &["run", "main.cns"]),
        native(&dir, &[], "main.cns"),
    ] {
        assert_eq!((code, out.as_str()), (0, expected));
    }
    let limited = ["run", "main.cns", "--memory", "2"];
    for (code, out, err) in [
        cns(&dir, &limited),
        cns(&dir, &[&limited[..], &["--seed", "1"]].concat()),
        native(&dir, &["--memory", "2"], "main.cns"),
    ] {
        assert_eq!((code, out.as_str()), (3, ""));
        assert!(err.starts_with("[R0010]"), "{err}");
    }
    // Wherever it gets too large, even in the middle of a character, the reason is the
    // same. In one of these, that is where it happens.
    let main = "fn main() { match File.read(\"text\") { Ok(_) => print(1), Err(e) => print(e) } }";
    std::fs::write(dir.join("text.cns"), main).unwrap();
    for start in ["", "a"] {
        std::fs::write(dir.join("text"), start.to_string() + &"ü".repeat(1 << 20)).unwrap();
        for (code, _, err) in [
            cns(&dir, &["run", "text.cns", "--memory", "1"]),
            native(&dir, &["--memory", "1"], "text.cns"),
        ] {
            assert!(
                code == 3 && err.starts_with("[R0010]"),
                "{start}: {code} {err}"
            );
        }
    }
    if cfg!(windows) {
        return;
    }
    // What is in the way is not a file, and reading it would never end.
    let main =
        "fn main() { match File.read(\"/dev/zero\") { Ok(_) => print(1), Err(e) => print(e) } }";
    std::fs::write(dir.join("zero.cns"), main).unwrap();
    for (code, out, _) in [
        cns(&dir, &["run", "zero.cns"]),
        native(&dir, &[], "zero.cns"),
    ] {
        assert_eq!((code, out.as_str()), (0, "this is not a normal file\n"));
    }
}

#[test]
#[cfg(unix)]
fn programs_can_tell_what_went_wrong() {
    use std::os::unix::fs::PermissionsExt;

    let main = r#"
fn kind(error: FileError) -> String {
    return match error {
        NotFound => "not found"
        NotAllowed => "not allowed"
        NotText => "not text"
        Failed(why) => "failed: ${why}"
    }
}

fn main() {
    for path in ["none", "locked", "bytes", "folder"] {
        match File.read(path) {
            Ok(text) => print("${path}: ${text}")
            Err(error) => print("${path}: ${kind(error)}")
        }
    }
    match File.append("locked", "x") { Ok(_) => print("added"), Err(e) => print(kind(e)) }
    match File.list("folder") { Ok(_) => print("listed"), Err(e) => print(kind(e)) }
}
"#;
    let dir = folder("wrong", &[("main.cns", main), ("locked", "open")]);
    std::fs::write(dir.join("bytes"), [b'a', 0xff]).unwrap();
    std::fs::create_dir(dir.join("folder")).unwrap();
    // A name that is not text.
    let name = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&[0xff]);
    std::fs::write(dir.join("folder").join(name), "").unwrap();
    let locked = std::fs::Permissions::from_mode(0o000);
    std::fs::set_permissions(dir.join("locked"), locked).unwrap();
    // Nothing is locked for an administrator.
    let (read, added) = match std::fs::read(dir.join("locked")) {
        Ok(_) => ("open", "added"),
        Err(_) => ("not allowed", "not allowed"),
    };
    let expected = format!(
        "none: not found\nlocked: {read}\nbytes: not text\nfolder: failed: this is a folder\n\
         {added}\nnot text\n"
    );
    for (code, out, err) in [
        cns(&dir, &["run", "main.cns", "--seed", "1"]),
        cns(&dir, &["run", "main.cns"]),
        native(&dir, &[], "main.cns"),
    ] {
        assert_eq!((code, out.as_str()), (0, expected.as_str()), "{err}");
    }
}
