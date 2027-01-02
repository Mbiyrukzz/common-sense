//! `cns lsp`, with a test that plays the editor.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[allow(dead_code)]
mod common;

use common::{Random, cns, folder};

/// Nothing here takes that long, unless something is wrong.
const PATIENCE: Duration = Duration::from_secs(60);

struct Editor {
    child: Child,
    input: Option<ChildStdin>,
    messages: Receiver<Value>,
    folder: PathBuf,
    /// What it shows for each file.
    shown: BTreeMap<String, Vec<Value>>,
    /// How often that has changed.
    changes: usize,
    last_id: u64,
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Editor {
    fn start(folder: &Path) -> Editor {
        let mut editor = Editor::only_start(folder);
        let result = editor.ask(
            "initialize",
            json!({ "processId": null, "capabilities": {}, "initializationOptions": { "runTest": true } }),
        );
        assert_eq!(result["result"]["serverInfo"]["name"], "cns");
        editor.say("initialized", json!({}));
        editor
    }

    /// Without a word about who it is.
    fn only_start(folder: &Path) -> Editor {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
        // An editor starts it anywhere.
        command.arg("lsp").current_dir(std::env::temp_dir());
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (send, messages) = channel();
        std::thread::spawn(move || {
            loop {
                let mut line = String::new();
                if output.read_line(&mut line).unwrap() == 0 {
                    return;
                }
                let length = line.trim_end().strip_prefix("Content-Length: ").unwrap();
                let mut text = vec![0; length.parse::<usize>().unwrap() + 2];
                output.read_exact(&mut text).unwrap();
                assert!(text.starts_with(b"\r\n"));
                let message: Value = serde_json::from_slice(&text[2..]).unwrap();
                assert_eq!(message["jsonrpc"], "2.0");
                if send.send(message).is_err() {
                    return;
                }
            }
        });
        Editor {
            input: child.stdin.take(),
            child,
            messages,
            folder: folder.canonicalize().unwrap(),
            shown: BTreeMap::new(),
            changes: 0,
            last_id: 0,
        }
    }

    fn send(&mut self, message: Value) {
        let text = message.to_string();
        let mut input = self.input.as_ref().unwrap();
        write!(input, "Content-Length: {}\r\n\r\n{text}", text.len()).unwrap();
    }

    fn say(&mut self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.last_id += 1;
        let id = self.last_id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message = self.next(PATIENCE).expect("an answer");
            if message["id"] == id {
                return message;
            }
        }
    }

    /// The next message. Remembers it if it is about mistakes.
    fn next(&mut self, patience: Duration) -> Option<Value> {
        let message = self.messages.recv_timeout(patience).ok()?;
        if message["method"] == "textDocument/publishDiagnostics" {
            let params = &message["params"];
            let uri = params["uri"].as_str().unwrap().to_string();
            let mistakes = params["diagnostics"].as_array().unwrap().clone();
            self.changes += 1;
            match mistakes.is_empty() {
                true => self.shown.remove(&uri),
                false => self.shown.insert(uri, mistakes),
            };
        }
        Some(message)
    }

    fn uri(&self, file: &str) -> String {
        let path = self.folder.join(file).display().to_string();
        let path = path.replace(' ', "%20");
        if !cfg!(windows) {
            return format!("file://{path}");
        }
        // Such as `file:///C%3A/games/a.cns` for `\\?\C:\games\a.cns`.
        let path = path.trim_start_matches(r"\\?\").replace('\\', "/");
        format!("file:///{}", path.replace(':', "%3A"))
    }

    fn open(&mut self, file: &str, text: &str) {
        let uri = self.uri(file);
        let document = json!({ "uri": uri, "languageId": "cns", "version": 1, "text": text });
        self.say("textDocument/didOpen", json!({ "textDocument": document }));
    }

    fn change(&mut self, file: &str, text: &str) {
        let document = json!({ "uri": self.uri(file), "version": 2 });
        let changes = json!([{ "text": text }]);
        self.say(
            "textDocument/didChange",
            json!({ "textDocument": document, "contentChanges": changes }),
        );
    }

    fn close(&mut self, file: &str) {
        let document = json!({ "uri": self.uri(file) });
        self.say("textDocument/didClose", json!({ "textDocument": document }));
    }

    /// What it shows: the file, the line and column as people count them, the code, and what is wrong.
    fn mistakes(&self) -> BTreeSet<String> {
        let folder = self.uri("");
        let all = self.shown.iter().flat_map(|(uri, mistakes)| {
            let file = uri.strip_prefix(&folder).unwrap_or(uri);
            mistakes.iter().map(move |mistake| {
                let start = &mistake["range"]["start"];
                let count = |what: &str| start[what].as_u64().unwrap() + 1;
                let message = mistake["message"].as_str().unwrap();
                format!(
                    "{file}:{}:{} [{}] {}",
                    count("line"),
                    count("character"),
                    mistake["code"].as_str().unwrap_or("-"),
                    message.lines().next().unwrap()
                )
            })
        });
        all.collect()
    }

    /// Waits until it shows this. It can show something else before.
    #[track_caller]
    fn shows(&mut self, wanted: &BTreeSet<String>) {
        let end = Instant::now() + PATIENCE;
        while self.mistakes() != *wanted {
            let left = end.saturating_duration_since(Instant::now());
            if self.next(left).is_none() {
                panic!("wanted {wanted:#?}, but it shows {:#?}", self.mistakes());
            }
        }
    }

    #[track_caller]
    fn shows_all(&mut self, wanted: &[&str]) {
        self.shows(&wanted.iter().map(|text| text.to_string()).collect());
    }

    /// Ends it in the way it should be, and gives the exit code.
    fn end(mut self) -> Option<i32> {
        let result = self.ask("shutdown", Value::Null);
        assert_eq!(result["result"], Value::Null);
        self.say("exit", Value::Null);
        self.child.wait().unwrap().code()
    }
}

/// The mistakes that `cns check` finds, in the same form.
fn checked(dir: &Path, args: &[&str]) -> BTreeSet<String> {
    let args = [&["check"], args].concat();
    let (code, _, err) = cns(dir, &args);
    let mut found = BTreeSet::new();
    let mut last = None;
    for line in err.lines() {
        if let Some((code, message)) = line.split_once(" Error: ") {
            last = Some(format!("{code} {message}"));
        } else if let Some((_, rest)) = line.split_once("╭─[ ")
            && let Some(mistake) = last.take()
        {
            let place = rest.strip_suffix(" ]").unwrap();
            found.insert(format!("{place} {mistake}"));
        }
    }
    assert_eq!(code == 0, found.is_empty(), "{err}");
    found
}

const MANIFEST: (&str, &str) = ("common.toml", "[package]\nname = \"shop\"\n");
const PRICES: &str = "pub fn price(count: Int) -> Int { return count * 3 }\n";
const SHOP: &str = "import prices\n\nfn main() { print(prices.price(2)) }\n";
const UNUSED: &str = "import prices\n\nfn half() -> Int { return prices.price(4) / 2 }\n";

#[test]
fn mistakes_come_and_go() {
    let dir = folder(
        "come and go",
        &[
            MANIFEST,
            ("src/main.cns", SHOP),
            ("src/prices.cns", PRICES),
            ("src/deep/unused.cns", UNUSED),
        ],
    );
    let mut editor = Editor::start(&dir);
    editor.open("src/prices.cns", PRICES);
    // Nothing is saved here. Files that are not open have mistakes too, also if nobody imports them.
    let other = PRICES.replace("count: Int", "count: Int, day: Int");
    editor.change("src/prices.cns", &other);
    let wanted = editor_wants(&dir, "src/prices.cns", &other);
    editor.shows_all(&[
        "src/deep/unused.cns:3:34 [E0315] `price` takes 2 arguments, not 1",
        "src/main.cns:3:26 [E0315] `price` takes 2 arguments, not 1",
    ]);
    editor.shows(&wanted);
    // All that `cns check` says is there, and the place that explains it can be opened.
    let mistake = editor.shown[&editor.uri("src/main.cns")][0].clone();
    assert_eq!(
        (&mistake["severity"], &mistake["source"]),
        (&json!(1), &json!("cns"))
    );
    let note = &mistake["relatedInformation"][0];
    assert_eq!(
        note["location"]["uri"],
        editor.uri("src/prices.cns"),
        "{mistake}"
    );

    // Closing it without saving takes it back.
    editor.close("src/prices.cns");
    editor.open("src/main.cns", SHOP);
    editor.shows_all(&[]);
    // The same as in a file with a mistake in its grammar.
    editor.change("src/main.cns", "fn main() {\n    print(1\n}\n");
    editor.shows(&editor_wants(
        &dir,
        "src/main.cns",
        "fn main() {\n    print(1\n}\n",
    ));
    editor.change("src/main.cns", SHOP);
    editor.shows_all(&[]);
    // If nothing of a project is open, nothing of it is shown.
    editor.change("src/main.cns", "fn main() { a }");
    editor.shows_all(&["src/main.cns:1:13 [E0311] unknown variable `a`"]);
    editor.close("src/main.cns");
    editor.shows_all(&[]);
    assert_eq!(editor.end(), Some(0));
}

/// Queries are checked against the tables that are in the editor, in whatever file they are.
#[test]
fn queries_are_checked() {
    let tables = "import std/sql\n\npub fn all() -> List<Sql> {\n    return [sql\"create table items (name text) strict\"]\n}\n";
    let main = "import std/sql\nimport tables\n
fn count(db: sql.Database) -> Result<Option<Int>, sql.Error> {
    return db.first(sql\"select count from items\")
}

fn main() {
    match sql.open(\"shop.db\", tables.all()) { Ok(db) => { let _ = count(db) }, Err(error) => print(error) }
}
";
    let files = [MANIFEST, ("src/main.cns", main), ("src/tables.cns", tables)];
    let dir = folder("queries", &files);
    let mut editor = Editor::start(&dir);
    editor.open("src/main.cns", main);
    let wrong = "src/main.cns:5:32 [E0801] this query does not work: there is no column `count`";
    editor.shows_all(&[wrong]);
    let range = &editor.shown[&editor.uri("src/main.cns")][0]["range"];
    assert_eq!(range["end"], json!({ "line": 4, "character": 36 }));
    editor.open("src/tables.cns", tables);
    editor.change(
        "src/tables.cns",
        &tables.replace("text)", "text, count int not null)"),
    );
    editor.shows_all(&[]);
    editor.change(
        "src/tables.cns",
        &tables.replace("text)", "text, count int)"),
    );
    editor.shows_all(&["src/main.cns:5:21 [E0802] this can be null, but it has to be an Int"]);
    // While typing, a step is often wrong or without an end.
    editor.change("src/tables.cns", &tables.replace("text)", "text, count"));
    editor.shows_all(&["src/tables.cns:4:13 [E0804] step 1 does not work: it is not complete"]);
    let endless = tables.replace("    return", "    while true { }\n    return");
    editor.change("src/tables.cns", &endless);
    editor.shows_all(&[]);
    editor.change("src/tables.cns", tables);
    editor.shows_all(&[wrong]);
    let endless = "\", sql\"insert into items with recursive c(n) as \
        (select 1 union all select n + 1 from c) select hex(zeroblob(500000)) from c order by 1\"]";
    editor.change("src/tables.cns", &tables.replace("\"]", endless));
    editor.shows_all(&[]);
    editor.change("src/tables.cns", tables);
    editor.shows_all(&[wrong]);
    assert_eq!(editor.end(), Some(0));
    assert!(!dir.join("shop.db").exists());
}

/// What `cns check` says when this file is saved. The project stays as it is.
fn editor_wants(dir: &Path, file: &str, text: &str) -> BTreeSet<String> {
    let before = std::fs::read_to_string(dir.join(file)).unwrap();
    std::fs::write(dir.join(file), text).unwrap();
    let wanted = checked(dir, &[]);
    std::fs::write(dir.join(file), before).unwrap();
    wanted
}

/// `common.toml`, packages, and files that come and go without the editor.
#[test]
fn it_notices_what_happens_elsewhere() {
    let own = "[package]\nname = \"shop\"\n\n[dependencies]\nmoney = { path = \"../money\" }\n";
    let main = "import money\nimport late\n\nfn main() { print(money.half(late.n())) }\n";
    let half = "pub fn half(n: Int) -> Int { return n / 2 }\n";
    let dir = folder(
        "elsewhere",
        &[
            ("shop/common.toml", own),
            ("shop/src/main.cns", main),
            ("money/common.toml", "[package]\nname = \"money\"\n"),
            ("money/src/lib.cns", half),
            (
                "alone.cns",
                "import helper\n\nfn main() { print(helper.n()) }\n",
            ),
            ("helper.cns", "pub fn n() -> Int { return 1 }\n"),
        ],
    );
    let mut editor = Editor::start(&dir);
    let registered = editor.next(PATIENCE).unwrap();
    assert_eq!(registered["method"], "client/registerCapability");
    editor.send(json!({ "jsonrpc": "2.0", "id": registered["id"], "result": null }));
    let happens = |editor: &mut Editor, file: &str, kind: u8| {
        let change = json!({ "uri": editor.uri(file), "type": kind });
        editor.say(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [change] }),
        );
    };

    editor.open("shop/src/main.cns", main);
    editor.shows_all(&["shop/src/main.cns:2:8 [E0209] cannot import `late`"]);
    std::fs::write(
        dir.join("shop/src/late.cns"),
        "pub fn n() -> Int { return 3 }\n",
    )
    .unwrap();
    happens(&mut editor, "shop/src/late.cns", 1);
    editor.shows_all(&[]);

    // A mistake in another package, in the editor and then on the disk.
    let wrong = half.replace("n / 2", "m / 2");
    let unknown = "money/src/lib.cns:1:37 [E0311] unknown variable `m`";
    editor.open("money/src/lib.cns", &wrong);
    editor.shows_all(&[unknown]);
    editor.close("money/src/lib.cns");
    editor.shows_all(&[]);
    std::fs::write(dir.join("money/src/lib.cns"), &wrong).unwrap();
    happens(&mut editor, "money/src/lib.cns", 2);
    editor.shows_all(&[unknown]);
    std::fs::write(dir.join("money/src/lib.cns"), half).unwrap();
    happens(&mut editor, "money/src/lib.cns", 2);
    editor.shows_all(&[]);

    std::fs::write(
        dir.join("shop/common.toml"),
        own.replace("../money", "../mony"),
    )
    .unwrap();
    happens(&mut editor, "shop/common.toml", 2);
    editor.shows_all(&["shop/common.toml:5:18 [E0601] cannot find the package `money`"]);
    std::fs::write(dir.join("shop/common.toml"), own).unwrap();
    happens(&mut editor, "shop/common.toml", 2);
    editor.shows_all(&[]);

    // A file outside of a project finds those next to it.
    editor.open(
        "alone.cns",
        "import helper\n\nfn main() { print(helper.m()) }\n",
    );
    let mistake = checked_after(
        &dir,
        "alone.cns",
        "import helper\n\nfn main() { print(helper.m()) }\n",
    );
    assert_eq!(mistake.len(), 1);
    editor.shows(&mistake);
    editor.close("alone.cns");
    editor.shows_all(&[]);
    // A folder that is gone is no reason to end.
    std::fs::write(dir.join("shop/src/bytes.cns"), [0xff, 0xfe]).unwrap();
    happens(&mut editor, "shop/src/bytes.cns", 1);
    editor.shows_all(&["shop/src/main.cns:1:1 [-] src/bytes.cns is not valid UTF-8 text"]);
    std::fs::remove_dir_all(dir.join("shop")).unwrap();
    happens(&mut editor, "shop/src/bytes.cns", 3);
    let gone = editor.uri("shop/src/main.cns");
    let end = Instant::now() + PATIENCE;
    while !editor.shown[&gone][0].to_string().contains("cannot open") {
        editor
            .next(end.saturating_duration_since(Instant::now()))
            .expect("it says so");
    }
    assert_eq!(editor.end(), Some(0));
}

fn checked_after(dir: &Path, file: &str, text: &str) -> BTreeSet<String> {
    std::fs::write(dir.join(file), text).unwrap();
    checked(dir, &[file])
}

/// Somebody types anything, and in the end, it shows the same as `cns check`.
#[test]
fn random_changes_show_what_check_says() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/stock");
    let names =
        ["shop", "buying", "main", "customer", "shop_test"].map(|name| format!("src/{name}.cns"));
    let texts = names
        .each_ref()
        .map(|name| std::fs::read_to_string(example.join(name)).unwrap());
    let manifest = std::fs::read_to_string(example.join("common.toml")).unwrap();
    let mut files = vec![("common.toml", manifest.as_str())];
    files.extend(
        names
            .iter()
            .map(String::as_str)
            .zip(texts.iter().map(String::as_str)),
    );
    // What the editor has is only saved in the second one.
    let [edited, saved] = ["edited", "saved"].map(|name| folder(name, &files));
    let words = [
        "(", ")", "{", "}", "\"", "${", "//", "fn", "let", "é😀", ".", "\n", "sql\"", "match", "0",
        "x", "Int", "<", "?", ",",
    ];
    let mut editor = Editor::start(&edited);
    let mut now = texts.clone();
    let mut random = Random(0xed17);
    let mut wrong = 0;
    for (name, text) in names.iter().zip(&texts) {
        editor.open(name, text);
    }
    for round in 0..60 {
        for _ in 0..=random.below(4) {
            let file = random.below(names.len());
            let mut text: Vec<char> = now[file].chars().collect();
            let at = random.below(text.len() + 1);
            let near = (at + random.below(12)).min(text.len());
            match random.below(6) {
                0 => text.truncate(at),
                1 => drop(text.drain(at..near)),
                2 => drop(text.splice(at..near, [])),
                3 | 4 => {
                    let word = random.pick(&words);
                    drop(text.splice(at..at, word.chars()));
                }
                _ => text = texts[file].chars().collect(),
            }
            now[file] = text.into_iter().collect();
            editor.change(&names[file], &now[file]);
        }
        // Most mistakes hide others, so all of them would soon be of the same kind.
        if round % 3 == 0 {
            let kept = random.below(names.len());
            for file in (0..names.len()).filter(|&file| file != kept) {
                now[file].clone_from(&texts[file]);
                editor.change(&names[file], &now[file]);
            }
        }
        for (name, text) in names.iter().zip(&now) {
            std::fs::write(saved.join(name), text).unwrap();
        }
        let wanted = checked(&saved, &[]);
        wrong += usize::from(!wanted.is_empty());
        // `cns check` counts characters, and the protocol counts some of them as two.
        let column = |line: &str, column: usize| {
            let before = line.chars().take(column - 1);
            before.map(char::len_utf16).sum::<usize>() + 1
        };
        let wanted = wanted.iter().map(|mistake| {
            let (place, rest) = mistake.split_once(' ').unwrap();
            let parts: Vec<&str> = place.split(':').collect();
            let [line, at] = [parts[1], parts[2]].map(|n| n.parse::<usize>().unwrap());
            let file = names.iter().position(|name| name == parts[0]);
            let text = &now[file.unwrap_or_else(|| panic!("{mistake}"))];
            let at = column(text.split('\n').nth(line - 1).unwrap(), at);
            format!("{}:{line}:{at} {rest}", parts[0])
        });
        editor.shows(&wanted.collect());
    }
    assert!((20..60).contains(&wrong), "{wrong} of 60 had mistakes");
    assert_eq!(editor.end(), Some(0));
}

/// Checking takes longer than typing a letter. It must not do that for each of them.
#[test]
fn typing_fast_does_not_pile_up() {
    let many: String = (0..3_000)
        .map(|i| format!("fn f{i}(n: Int) -> Int {{ return n * {i} + g }}\n"))
        .collect();
    let dir = folder("fast", &[("a.cns", "")]);
    let mut editor = Editor::start(&dir);
    editor.open("a.cns", "fn main() { }");
    let begin = Instant::now();
    for i in 0..500 {
        editor.change("a.cns", &format!("{many}fn main() {{ print({i}) }}\n"));
    }
    editor.change("a.cns", "fn main() { a }\n");
    editor.shows_all(&["a.cns:1:13 [E0311] unknown variable `a`"]);
    // Each of them has 3,000 mistakes, and nobody could read them that fast.
    assert!(editor.changes < 20, "{} changes", editor.changes);
    assert!(
        begin.elapsed() < Duration::from_secs(30),
        "{:?}",
        begin.elapsed()
    );
    // An answer does not wait for a pause in typing.
    let document = json!({ "textDocument": { "uri": editor.uri("a.cns") }, "options": {} });
    let begin = Instant::now();
    assert_eq!(
        editor.ask("textDocument/formatting", document)["result"],
        json!([])
    );
    assert!(begin.elapsed() < Duration::from_secs(5));
    assert_eq!(editor.end(), Some(0));
}

#[test]
fn it_formats_and_finds_tests() {
    let ugly = "// Größe 😀\nfn half( n:Int )->Int{ return n/2 }   \n\n\n\ntest \"it's half\"{\n  assert( half(4)==2 )\n}\n\
                fn test() { }\ntest \"faults\" with faults { print(1)\nprint(2) }";
    let dir = folder(
        "format",
        &[MANIFEST, ("src/deep er/a.cns", ugly), ("b.cns", ugly)],
    );
    let mut editor = Editor::start(&dir);
    for file in ["src/deep er/a.cns", "b.cns"] {
        editor.open(file, ugly);
        let document = json!({ "textDocument": { "uri": editor.uri(file) }, "options": {} });
        let answer = editor.ask("textDocument/formatting", document.clone());
        let [edit] = &answer["result"].as_array().unwrap()[..] else {
            panic!("{answer}");
        };
        // The same as `cns fmt` makes from it.
        assert_eq!(cns(&dir, &["fmt", file]).0, 0);
        let formatted = std::fs::read_to_string(dir.join(file)).unwrap();
        assert_eq!(edit["newText"], formatted);
        let end = json!({ "line": 10, "character": 10 });
        assert_eq!(
            edit["range"],
            json!({ "start": { "line": 0, "character": 0 }, "end": end })
        );

        let answer = editor.ask("textDocument/codeLens", document.clone());
        let tests = answer["result"].as_array().unwrap();
        let [first, second] = &tests[..] else {
            panic!("{answer}");
        };
        assert_eq!(
            first["range"]["start"],
            json!({ "line": 5, "character": 0 })
        );
        assert_eq!(first["command"]["command"], "commonSense.runTest");
        for (test, name) in [(first, "it's half"), (second, "faults")] {
            let test = &test["command"]["arguments"][0];
            // This is what the extension runs.
            let folder = Path::new(test["folder"].as_str().unwrap());
            let args = [
                "test",
                test["file"].as_str().unwrap(),
                test["name"].as_str().unwrap(),
            ];
            assert_eq!(args[2], name);
            let (code, out, err) = cns(folder, &args);
            assert!(code == 0 && out.ends_with("1 test passed\n"), "{out}{err}");
        }

        editor.change(file, &formatted);
        assert_eq!(
            editor.ask("textDocument/formatting", document.clone())["result"],
            json!([])
        );
        // With a mistake, it stays, and the tests are still there.
        editor.change(file, &format!("fn main() {{ (\n{formatted}"));
        assert_eq!(
            editor.ask("textDocument/formatting", document.clone())["result"],
            Value::Null
        );
        let answer = editor.ask("textDocument/codeLens", document);
        assert_eq!(answer["result"].as_array().unwrap().len(), 2);
    }
    // What was never saved can only be formatted.
    let new = json!({ "uri": "untitled:Untitled-1", "languageId": "cns", "version": 1, "text": "fn f(){}" });
    editor.say("textDocument/didOpen", json!({ "textDocument": new }));
    let document = json!({ "textDocument": { "uri": "untitled:Untitled-1" }, "options": {} });
    let answer = editor.ask("textDocument/formatting", document.clone());
    assert_eq!(answer["result"][0]["newText"], "fn f() {}\n");
    assert_eq!(
        editor.ask("textDocument/codeLens", document)["result"],
        json!([])
    );
    assert_eq!(editor.end(), Some(0));
}

#[test]
fn it_keeps_to_the_protocol() {
    let dir = folder("protocol", &[("a.cns", "")]);
    let mut editor = Editor::only_start(&dir);
    let error = |answer: Value| answer["error"]["code"].as_i64().unwrap();
    assert_eq!(
        error(editor.ask("textDocument/formatting", json!({}))),
        -32002
    );
    // Nobody has asked for the commands, so there are no tests.
    let answer = editor.ask("initialize", json!({ "capabilities": {} }));
    let can = &answer["result"]["capabilities"];
    assert_eq!(
        (&can["textDocumentSync"]["change"], &can["codeLensProvider"]),
        (&json!(1), &Value::Null)
    );
    assert_eq!(error(editor.ask("textDocument/hover", json!({}))), -32601);
    assert_eq!(
        error(editor.ask("textDocument/formatting", json!({}))),
        -32602
    );
    // These make no sense, and get no answer.
    for (method, params) in [
        ("$/cancelRequest", json!({ "id": 1 })),
        ("textDocument/didOpen", json!({})),
        (
            "textDocument/didChange",
            json!({ "textDocument": { "uri": "file:///a.cns" }, "contentChanges": [] }),
        ),
        ("textDocument/didClose", json!([])),
        ("workspace/didChangeWatchedFiles", Value::Null),
        ("nothing", json!(3)),
    ] {
        editor.say(method, params);
    }
    // Other languages are none of its business.
    let text =
        json!({ "uri": editor.uri("a.toml"), "languageId": "toml", "version": 1, "text": "(" });
    editor.say("textDocument/didOpen", json!({ "textDocument": text }));
    assert_eq!(editor.ask("shutdown", Value::Null)["result"], Value::Null);
    assert_eq!(
        error(editor.ask("textDocument/formatting", json!({}))),
        -32600
    );
    editor.say("exit", Value::Null);
    assert_eq!(editor.child.wait().unwrap().code(), Some(0));
    assert!(editor.shown.is_empty());

    // An editor that is suddenly gone, one that leaves without a word, and one that says nonsense.
    let ends = |text: &str| {
        let mut editor = Editor::only_start(&dir);
        editor
            .input
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        editor.child.wait().unwrap().code()
    };
    assert_eq!(ends(""), Some(1));
    let exit = r#"{"jsonrpc":"2.0","method":"exit"}"#;
    assert_eq!(
        ends(&format!(
            "content-length:{}\r\nx: y\r\n\r\n{exit}",
            exit.len()
        )),
        Some(1)
    );
    for nonsense in [
        "\r\n",
        "Content-Length: 3\r\n\r\n{a}",
        "Content-Length: 99999999999\r\n\r\n",
        "Content-Length: 5\r\n\r\n{}",
    ] {
        assert_eq!(ends(nonsense), Some(2), "{nonsense}");
    }
}
