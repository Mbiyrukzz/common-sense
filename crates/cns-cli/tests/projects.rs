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
fn a_new_project_works_at_once() {
    let dir = project("new", &[("full/notes.txt", "mine"), ("file", "mine")]);
    let (code, text) = cns(&dir, &["new", "my-api"]);
    let made = "wrote my-api/common.toml\nwrote my-api/src/main.cns\nwrote my-api/.gitignore\n\
                To start it: cd my-api && cns run\n";
    assert_eq!((code, text.as_str()), (0, made));
    let api = dir.join("my-api");
    assert_eq!(cns(&api, &["run"]), (0, "Hello, world!\n".to_string()));
    assert_eq!(cns(&api, &["check"]), (0, "no errors\n".to_string()));
    let passed = "main: it greets by name ... ok\n1 test passed\n";
    assert_eq!(cns(&api, &["test"]), (0, passed.to_string()));
    assert_eq!(cns(&api, &["fmt", "--check"]).0, 0);
    // What is built there is not for Git.
    assert_eq!(
        cns(&api, &["build"]),
        (0, "wrote my-api.csbc\n".to_string())
    );
    let ignored = std::fs::read_to_string(api.join(".gitignore")).unwrap();
    assert_eq!(ignored, "/my-api\n/my-api.exe\n/my-api.csbc\n");

    // The folder can be there, also with an empty repository, and it can be this one.
    std::fs::create_dir_all(dir.join("deep/api2/.git")).unwrap();
    let (code, text) = cns(&dir.join("deep/api2"), &["new", "."]);
    assert!(
        code == 0 && text.ends_with("To start it: cns run\n"),
        "{text}"
    );
    let manifest = std::fs::read_to_string(dir.join("deep/api2/common.toml")).unwrap();
    assert!(manifest.contains("name = \"api2\""), "{manifest}");
    assert_eq!(cns(&dir, &["new", "far/away/api3"]).0, 0);
    assert_eq!(cns(&dir.join("far/away/api3"), &["run"]).0, 0);

    // What is there stays as it is.
    for (folder, why) in [
        ("my-api", "my-api is there already, and is not empty"),
        ("full", "full is there already, and is not empty"),
        ("file", "file is there already, and is no folder"),
        ("My_Api", "such as `my-api`"),
        (
            "2fast",
            "cannot be called `2fast`; its name consists of a to z, digits and `-`\n",
        ),
    ] {
        let (code, text) = cns(&dir, &["new", folder]);
        assert!(code == 2 && text.contains(why), "{folder}: {text}");
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("full/notes.txt")).unwrap(),
        "mine"
    );
    assert_eq!(std::fs::read_to_string(dir.join("file")).unwrap(), "mine");
    assert!(!dir.join("My_Api").exists() && !dir.join("2fast").exists());
    let (code, text) = cns(&dir, &["new"]);
    assert!(code == 2 && text.contains("name a folder"), "{text}");
}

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
        for at in ["common.toml:2:8", "common.toml:3:1", "common.toml:5:8"] {
            assert!(text.contains(at), "{at}: {text}");
        }
    }
}

/// The program is an app for all commands, so a mistake there is found before anybody builds it.
#[test]
fn an_app_has_an_icon() {
    let toml = "[package]\nname = \"blocks\"\n\n[app]\ntitle = \"Blocks\"\nid = \"org.example.blocks\"\nicon = \"art/icon.png\"\n";
    let main = ("src/main.cns", "fn main() { print(1) }");
    let dir = project("icon", &[("common.toml", toml), main, ("art/README", "")]);
    let fails = |label: &str| {
        let (code, text) = cns(&dir, &["check"]);
        assert_eq!(code, 1, "{text}");
        let says = "[E0601] Error: art/icon.png cannot be the icon of an app\n";
        assert!(text.starts_with(says), "{text}");
        for part in [
            "common.toml:7:8",
            label,
            "a square picture, from 256 to 1024",
        ] {
            assert!(text.contains(part), "there is no `{part}`: {text}");
        }
        assert!(text.ends_with("\n1 error\n"), "{text}");
    };
    let icon = dir.join("art/icon.png");
    fails("there is no such file");
    std::fs::write(&icon, "a text").unwrap();
    fails("this is no PNG file");
    std::fs::write(&icon, "a text that has more than 24 characters").unwrap();
    fails("this is no PNG file");
    let png = |width: u32, height: u32| {
        let mut start = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        start.extend(width.to_be_bytes());
        start.extend(height.to_be_bytes());
        std::fs::write(&icon, start).unwrap();
    };
    for (width, height, label) in [
        (512, 513, "it is 512 dots wide and 513 high"),
        (255, 255, "it is 255 dots wide"),
        (1025, 1025, "it is 1025 dots wide"),
        (u32::MAX, u32::MAX, "it is 4294967295 dots wide"),
    ] {
        png(width, height);
        fails(label);
    }
    for width in [256, 1024] {
        png(width, width);
        assert_eq!(cns(&dir, &["check"]), (0, "no errors\n".to_string()));
    }
    // From somewhere else, its path is another one. A package that a program uses is no app, whatever it says.
    std::fs::remove_file(&icon).unwrap();
    let (_, text) = cns(&dir.join("src"), &["run"]);
    assert!(
        text.contains("../art/icon.png cannot be the icon of an app"),
        "{text}"
    );
    let user = needs("user", "blocks = { path = \"../icon\" }");
    let files = [
        ("common.toml", &*user),
        (
            "src/main.cns",
            "import blocks\nfn main() { print(blocks.one()) }",
        ),
    ];
    std::fs::write(
        dir.join("src/lib.cns"),
        "pub fn one() -> Int { return 1 }\n",
    )
    .unwrap();
    let user = project("icon_user", &files);
    assert_eq!(cns(&user, &["run"]), (0, "1\n".to_string()));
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

const MONEY: (&str, &str) = ("money/common.toml", "[package]\nname = \"money\"\n");

/// A `common.toml` with these lines under `[dependencies]`.
fn needs(name: &str, dependencies: &str) -> String {
    format!("[package]\nname = \"{name}\"\n[dependencies]\n{dependencies}\n")
}

#[test]
fn packages_from_other_folders() {
    let app = needs(
        "app",
        "money = { path = \"../money\" }\ntax = { path = \"../tax\" }",
    );
    let tax = needs("tax", "cash = { path = \"../tax/../money/\" }");
    let main =
        "import money\nimport tax\nfn main() { print(tax.add(money.Money { cents: 5 }).cents)
                print(money.divide(1, 0)) }";
    let money = "pub struct Money { cents: Int }
                 pub fn divide(a: Int, b: Int) -> Int { return a / b }";
    let add = "import cash\npub fn add(m: cash.Money) -> cash.Money {
               return cash.Money { cents: m.cents + 1 } }";
    let dir = project(
        "packages",
        &[
            ("app/common.toml", &app),
            ("app/src/main.cns", main),
            MONEY,
            ("money/src/lib.cns", money),
            ("tax/common.toml", &tax),
            ("tax/src/lib.cns", add),
            // Only the project itself is checked completely.
            ("tax/src/unused.cns", "not code"),
        ],
    );
    let app = dir.join("app");
    let (code, text) = cns(&app, &["run"]);
    assert_eq!(code, 3);
    assert!(text.starts_with("6\n"), "{text}");
    assert!(
        text.contains("in divide (../money/src/lib.cns:2:"),
        "{text}"
    );
    let (_, text) = cns(&app.join("src"), &["run"]);
    assert!(
        text.contains("in divide (../../money/src/lib.cns:2:"),
        "{text}"
    );
    let (_, text) = cns(&dir, &["run", "app/src/main.cns"]);
    assert!(text.starts_with("6\n"), "{text}");
    assert_eq!(cns(&app, &["check"]), (0, "no errors\n".to_string()));

    // What was built needs none of the folders.
    let built = cns(&app, &["build", "-o", "../app.csbc"]);
    assert_eq!(built.0, 0, "{}", built.1);
    std::fs::rename(dir.join("money"), dir.join("gone")).unwrap();
    assert!(cns(&dir, &["run", "app.csbc"]).1.starts_with("6\n"));
    let (code, text) = cns(&app, &["check"]);
    assert_eq!(code, 1);
    assert_eq!(text.matches("[E0601]").count(), 2, "{text}");
    assert!(text.contains("there is no ../money/common.toml"), "{text}");
    assert!(text.contains("../tax/common.toml:4:17"), "{text}");
}

#[test]
fn a_library_can_be_checked() {
    let lib = "import deep/er\npub fn f() -> Int { return er.f() }";
    let dir = project(
        "library",
        &[
            MANIFEST,
            ("src/lib.cns", lib),
            ("src/deep/er.cns", "pub fn f() -> Int { return 1 }"),
        ],
    );
    assert_eq!(cns(&dir, &["check"]), (0, "no errors\n".to_string()));
    for command in ["run", "build", "disasm"] {
        let (code, text) = cns(&dir, &[command]);
        assert_eq!(code, 2);
        assert!(text.contains("this project is a library"), "{text}");
    }

    // Mistakes of every kind are found, in files that nothing imports as well.
    let moved = "import main\nfn f(x: take List<Int>) { let a = x\nlet b = x }";
    std::fs::write(dir.join("src/moved.cns"), moved).unwrap();
    let (code, text) = cns(&dir, &["check"]);
    assert!(code == 1 && text.contains("[E0209]"), "{text}");
    std::fs::write(dir.join("src/moved.cns"), moved.replace("import main", "")).unwrap();
    let (code, text) = cns(&dir, &["check"]);
    assert!(code == 1 && text.contains("[E0501]"), "{text}");
}

#[test]
fn mistakes_in_dependencies_are_shown() {
    let main = ("src/main.cns", "import money\nfn main() { }");
    let cases = [
        // What is there already keeps its meaning.
        (
            "money = { path = \"money\" }",
            ("src/money.cns", ""),
            "there is also src/money.cns",
        ),
        (
            "money = { path = \"money\" }",
            ("src/money/a.cns", ""),
            "there is also src/money",
        ),
        (
            "money = { path = \"mony\" }",
            MONEY,
            "there is no mony/common.toml",
        ),
        (
            "money = \"1.0\"",
            MONEY,
            "write `money = { path = \"../money\" }`",
        ),
        ("my-money = { path = \"money\" }", MONEY, "write `my_money`"),
        (
            "money = { path = \".\" }",
            MONEY,
            "a package cannot use itself",
        ),
        (
            "money = { path = \"money\" }",
            MONEY,
            "there is no money/src/lib.cns",
        ),
        (
            "cash = { path = \"money\" }",
            ("money/src/lib.cns", ""),
            "there is no src/money.cns",
        ),
        ("mone = { path = \"money\" }", MONEY, "did you mean `mone`?"),
    ];
    for (i, (dependency, file, expected)) in cases.into_iter().enumerate() {
        let app = needs("app", dependency);
        let files = [MONEY, file, ("common.toml", &app), main];
        let dir = project(&format!("dependencies{i}"), &files);
        let (code, text) = cns(&dir, &["check"]);
        assert_eq!(code, 1, "{dependency}: {text}");
        assert!(text.contains(expected), "{dependency}: {text}");
        assert!(text.ends_with("\n1 error\n"), "{dependency}: {text}");
    }

    // A circle that the project itself is not part of.
    let app = needs("app", "a = { path = \"a\" }");
    let a = needs("a", "b = { path = \"../b\" }");
    let b = needs("b", "a = { path = \"../a\" }");
    let files = [
        ("common.toml", &*app),
        ("a/common.toml", &a),
        ("b/common.toml", &b),
        main,
    ];
    let (code, text) = cns(&project("circle", &files), &["check"]);
    assert_eq!(code, 1);
    assert!(
        text.contains("in a circle") && text.ends_with("\n1 error\n"),
        "{text}"
    );
    assert!(text.contains("a/../b/common.toml:4:"), "{text}");
}

#[test]
fn types_from_two_copies_of_a_package_are_told_apart() {
    let app = needs("app", "a = { path = \"a\" }\nb = { path = \"b\" }");
    let user = needs("user", "util = { path = \"util\" }");
    let code = "import util\npub fn make() -> List<util.T> { return [] }
                pub fn use_it(all: List<util.T>) { }";
    let main = "import a\nimport b\nfn main() { a.use_it(b.make()) }";
    let util = "pub struct T { x: Int }";
    let mut files = vec![("common.toml", &*app), ("src/main.cns", main)];
    files.extend([("a/common.toml", &*user), ("b/common.toml", &user)]);
    files.extend([("a/src/lib.cns", code), ("b/src/lib.cns", code)]);
    files.extend([
        ("a/util/common.toml", MONEY.1),
        ("b/util/common.toml", MONEY.1),
    ]);
    files.extend([("a/util/src/lib.cns", util), ("b/util/src/lib.cns", util)]);
    let (code, text) = cns(&project("copies", &files), &["check"]);
    assert_eq!(code, 1);
    for part in [
        "a/util/src/lib.cns:1:12",
        "b/util/src/lib.cns:1:12",
        "with the same name",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn a_long_chain_of_packages_is_no_problem() {
    let count = 1_000;
    let mut files = Vec::new();
    for i in 0..count {
        let next = format!("p{} = {{ path = \"../p{}\" }}", i + 1, i + 1);
        files.push((format!("p{i}/common.toml"), needs("p", &next)));
        let text = format!(
            "import p{}\npub fn f() -> Int {{ return p{}.f() }}",
            i + 1,
            i + 1
        );
        files.push((format!("p{i}/src/lib.cns"), text));
    }
    files.push((format!("p{count}/common.toml"), needs("p", "")));
    let last = "pub fn f() -> Int { return 7 }".to_string();
    files.push((format!("p{count}/src/lib.cns"), last));
    let main = "import p1\nfn main() { print(p1.f()) }".to_string();
    files.push(("p0/src/main.cns".to_string(), main));
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
    let dir = project("chain", &files);
    assert_eq!(cns(&dir.join("p0"), &["run"]), (0, "7\n".to_string()));
}

/// The compiler writes functions for rows, with types that no other file can see.
#[test]
fn rows_that_other_files_use() {
    let store = r#"import std/sql

pub enum Color: sql.Row { Red, Green as "dark green" }

pub struct Item: sql.Row { name: String, color: Option<Color> }

pub fn new() -> Result<sql.Database, sql.Error> {
    return sql.memory([
        sql"create table items (name text not null, color text) strict",
        sql"insert into items values ('tea', 'dark green'), ('milk', null)",
    ])
}
"#;
    let main = r#"import std/sql
import store

fn main() {
    match show() { Ok(text) => print(text), Err(error) => print(error) }
}

fn show() -> Result<String, sql.Error> {
    let db = store.new()?
    let all: List<store.Item> = db.all(sql"select name, color from items order by name")?
    let color: Option<store.Color> = db.first(sql"select color from items where color = ${store.Color.Green}")?
    let is_green = match color { Some(color) => color == store.Color.Green, None => false }
    return Ok("${all[0].name} ${all[1].name} ${is_green}")
}
"#;
    let files = [MANIFEST, ("src/main.cns", main), ("src/store.cns", store)];
    let dir = project("rows", &files);
    assert_eq!(cns(&dir, &["check"]), (0, "no errors\n".to_string()));
    assert_eq!(cns(&dir, &["run"]), (0, "milk tea true\n".to_string()));
}
