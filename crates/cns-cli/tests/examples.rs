//! The larger programs in `examples`: their own tests pass, they do what they should, and their tests find mistakes.

#[allow(dead_code)]
mod common;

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
                found.push((place.to_string(), std::fs::read_to_string(&path).unwrap()));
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
    folder(copy, &files)
}

#[test]
fn their_tests_pass() {
    std::thread::scope(|scope| {
        for name in ["site", "caves", "rooms"] {
            scope.spawn(move || {
                let (code, out, err) = cns(&example(name), &["test"]);
                assert_eq!((code, err.as_str()), (0, ""), "{name}: {out}");
                assert!(out.ends_with("all 7 tests passed\n"), "{name}: {out}");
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
