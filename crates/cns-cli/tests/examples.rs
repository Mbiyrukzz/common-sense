//! The larger programs in `examples`: their own tests pass, they do what they should, and their tests find mistakes.

#[allow(dead_code)]
mod common;
#[path = "common/pictures.rs"]
mod pictures;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::{cns, folder};

fn example(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    root.join(name)
}

/// All files of an example, with where they are in its folder.
fn files(name: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let start = example(name);
    let mut folders = vec![start.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let is_source = |end| path.extension().is_some_and(|extension| extension == end);
            if path.is_dir() {
                folders.push(path);
            } else if ["cns", "toml", "md"].into_iter().any(is_source) {
                let place = path.strip_prefix(&start).unwrap().to_str().unwrap();
                // Windows has the other one between folders.
                let place = place.replace('\\', "/");
                found.push((place, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    found
}

/// A copy of an example with other files, or with other text in them.
fn changed(name: &str, copy: &str, change: impl Fn(&str, String) -> String) -> PathBuf {
    let files = files(name).into_iter();
    let files: Vec<_> = files
        .map(|(place, text)| (change(&place, text), place))
        .collect();
    let files: Vec<_> = files
        .iter()
        .map(|(text, place)| (place.as_str(), text.as_str()))
        .collect();
    let dir = folder(copy, &files);
    // Only an app has one.
    let icon = example(name).join("icon.png");
    if icon.exists() {
        std::fs::copy(icon, dir.join("icon.png")).unwrap();
    }
    dir
}

#[test]
fn their_tests_pass() {
    std::thread::scope(|scope| {
        for (name, tests) in [
            ("site", 7),
            ("caves", 7),
            ("rooms", 7),
            ("blocks", 11),
            ("tiny", 7),
        ] {
            scope.spawn(move || {
                let (code, out, err) = cns(&example(name), &["test"]);
                assert_eq!((code, err.as_str()), (0, ""), "{name}: {out}");
                let says = format!("all {tests} tests passed\n");
                assert!(out.ends_with(&says), "{name}: {out}");
                let (code, out, err) = cns(&example(name), &["fmt", "--check"]);
                assert_eq!((code, err.as_str()), (0, ""), "{name}: {out}");
            });
        }
    });
}

#[test]
fn a_site() {
    let dir = changed("site", "site", |_, text| text);
    let run = || cns(&dir, &["run", "--", "pages", "out"]);
    assert_eq!(run(), (0, "made 4 pages\n".to_string(), String::new()));
    let read = |name: &str| std::fs::read_to_string(dir.join("out").join(name)).unwrap();
    for (page, part) in [
        (
            "index.html",
            "see <a href=\"buying.html\">how we buy</a>.</p>",
        ),
        ("index.html", "<strong>people <em>in</em> a hurry</strong>"),
        (
            "buying.html",
            "<pre><code>price &lt; 10 &amp;&amp; is_fair</code></pre>",
        ),
        (
            "buying.html",
            "<tr><td>2026</td><td>7</td><td>4 t</td></tr></table>",
        ),
        (
            "brewing.html",
            "<p>A * alone, or an open [bracket, is only a text.</p>",
        ),
        ("all.html", "<p>#tea: Brewing, How we buy</p>"),
    ] {
        assert!(read(page).contains(part), "{page}: {}", read(page));
    }

    // It is the same with the folder that is there now, and it says how to use it.
    assert_eq!(run().0, 0);
    let (code, out, _) = cns(&dir, &["run"]);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("pages out"), "{out}");
    let (code, out, err) = cns(&dir, &["run", "--", "nothing", "out"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert_eq!(err, "error: nothing: there is no such file or folder\n");

    let wrong = |text: &str| {
        std::fs::write(dir.join("pages/wrong.md"), text).unwrap();
        let (code, out, err) = run();
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        err
    };
    let start = "title: a\ndate: 2026-12-24\n\n";
    assert_eq!(
        wrong(&format!("{start}[a](nothing.html)")),
        "error: wrong: there is no page `nothing.html`\n"
    );
    assert_eq!(
        wrong(&format!("{start}a\n\n```\nb")),
        "error: pages/wrong.md:6: this code has no end\n"
    );
    assert_eq!(
        wrong("title: a\ndate: today"),
        "error: pages/wrong.md:2: a date is such as 2026-12-24\n"
    );
}

#[test]
fn a_game() {
    let (code, out, err) = cns(&example("caves"), &["run"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let last = out.lines().last().unwrap();
    assert!(last.starts_with("you are out after "), "{last}");
    // Whoever plays it again sees the same.
    assert_eq!(cns(&example("caves"), &["run"]).1, out);
}

/// Somebody plays it, with a line for each few steps.
#[test]
fn a_game_that_somebody_plays() {
    let play = |typed: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
        command.args(["run", "--", "play"]);
        let pipes = command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = pipes.current_dir(example("caves")).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(typed.as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    let (code, start) = play("");
    assert_eq!(code, Some(0));
    let (code, moved) = play("dddd\nss\n");
    assert_eq!(code, Some(0));
    assert!(moved.starts_with(start.lines().next().unwrap()), "{moved}");
    assert!(moved.lines().count() > start.lines().count(), "{moved}");
    let (code, out, _) = cns(&example("caves"), &["run", "--", "fly"]);
    assert_eq!(code, 2, "{out}");
}

/// Their tests notice if two people get the same room, and if somebody can cancel what belongs to others.
#[test]
fn rooms_with_a_mistake() {
    let too_early = [
        (
            "    let change = db.begin()?\n    let found",
            "    let found",
        ),
        (
            "change.first(sql\"select id from rooms",
            "db.first(sql\"select id from rooms",
        ),
        ("change.first(bookings_where", "db.first(bookings_where"),
        (
            "    let id: Option<Int> = change.first",
            "    let change = db.begin()?\n    let id: Option<Int> = change.first",
        ),
    ];
    let of_others = [(" and (person = ${person.id} or ${person.is_admin})", "")];
    for (name, changes, test) in [
        ("too-early", &too_early[..], "of three who want it"),
        ("of-others", &of_others, "only one's own bookings"),
    ] {
        let dir = changed("rooms", name, |place, mut text| {
            if place == "src/store.cns" {
                for (from, to) in changes {
                    assert_eq!(text.matches(from).count(), 1, "{from}");
                    text = text.replace(from, to);
                }
            }
            text
        });
        let (code, out, err) = cns(&dir, &["test", test]);
        assert!(
            code == 3 && out.contains("[R0021] Stopped: "),
            "{name}: {out}{err}"
        );
    }
}

/// SDL draws a game without a window, and each cell has the colour that the rules say.
#[test]
fn a_game_in_pictures() {
    let dir = changed("blocks", "blocks", |_, text| text);
    std::fs::create_dir(dir.join("one")).unwrap();
    std::fs::create_dir(dir.join("other")).unwrap();
    let run = |folder: &str| cns(&dir, &["run", "--native", "--", "pictures", folder]);
    let (code, out, err) = run("one");
    if err.contains("there is no library `SDL3`") {
        println!("not tested, as SDL 3 is not on this computer");
        return;
    }
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    pictures::check(&out, &dir.join("one"));

    // Whoever draws it again gets the same files.
    assert_eq!(run("other").1, out);
    for number in 1..=4 {
        let read =
            |folder: &str| std::fs::read(dir.join(format!("{folder}/{number}.bmp"))).unwrap();
        assert!(read("one") == read("other"), "{number}.bmp");
    }
    let (code, _, err) = run("nowhere");
    assert_eq!(code, 1);
    assert!(err.starts_with("error: "), "{err}");
}

/// A thousand games find mistakes in the rules.
#[test]
fn blocks_with_a_mistake() {
    for (name, from, to) in [
        ("rows", "self.rows += full", "self.rows += 1"),
        ("walls", "place.x >= WIDTH ||", "place.x > WIDTH ||"),
        ("bag", "self.bag.len() == 0", "self.bag.len() < 2"),
        (
            "turns",
            "for aside in [0, -1, 1, -2, 2]",
            "for aside in [0, -1, 1]",
        ),
        (
            "end",
            "if self.is_over { return }\n        self.wait",
            "self.wait",
        ),
    ] {
        let dir = changed("blocks", &format!("blocks-{name}"), |place, text| {
            if place != "src/rules.cns" {
                return text;
            }
            assert_eq!(text.matches(from).count(), 1, "{from}");
            text.replace(from, to)
        });
        let (code, out, err) = cns(&dir, &["test"]);
        assert!(
            code == 3 && out.contains("] Stopped: "),
            "{name}: {out}{err}"
        );
    }
}

/// The driver for the keyboard is right in a thousand orders, and mistakes in it are found.
#[test]
fn tiny_with_a_mistake() {
    let (code, out, err) = cns(&example("tiny"), &["test", "--seeds", "1000"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let look = "(unsafe { bare.read_port(STATUS) } & 1) == 1";
    let first = "let key = code & ~LET_GO";
    let (while_there, look_after) = (
        format!("while {look} {{"),
        format!("more = {look}\n            {first}"),
    );
    for (name, changes) in [
        // An interrupt can come for a key that the last round has already read.
        (
            "too-soon",
            &[
                (
                    while_there.as_str(),
                    "var more = true\n        while more {",
                ),
                (first, &look_after),
            ][..],
        ),
        ("shift", &[("shift = code < LET_GO", "shift = true")]),
        ("let-go", &[("} else if code < LET_GO {", "} else {")]),
        (
            "wrong-line",
            &[(
                "bare.wait_for(bare.Line.Keyboard)",
                "bare.wait_for(bare.Line.Mouse)",
            )],
        ),
    ] {
        let dir = changed("tiny", &format!("tiny-{name}"), |place, mut text| {
            if place == "src/keyboard.cns" {
                for (from, to) in changes {
                    assert_eq!(text.matches(from).count(), 1, "{from}");
                    text = text.replace(from, to);
                }
            }
            text
        });
        let (code, out, err) = cns(&dir, &["test"]);
        assert!(
            code == 3 && out.contains("] Stopped: "),
            "{name}: {out}{err}"
        );
    }
}
