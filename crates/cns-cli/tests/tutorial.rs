//! Follows `docs/tutorial.md` as a reader does: makes each change, runs each command, and compares what comes out with what
//! stands there. What is left at the end is `examples/signup`.
//!
//! A comment in front of each block of code says what it is for. Readers do not see it.
//!
//! | Comment | The block |
//! |---|---|
//! | `file <path>` | is the whole file |
//! | `same <path>` | is what is in the file already |
//! | `replace <path>` and a line | takes the place of the function, struct or enum that starts like this |
//! | `after <path>` and a line | comes after that one |
//! | `line <path>` and a line | comes right behind the first line with this in it |
//! | `end <path>` | comes at the end of the file |
//! | `run` | has commands, and what they print |
//! | `try <path>`, a text, `=>` and another | the same, while the file has the other text |
//! | `serve` | starts the service, for the commands with `curl` that follow |
//! | `read` | is only to read |
//!
//! It shows paths and ends the service as on Linux.

#![cfg(unix)]

#[allow(dead_code)]
mod common;

use std::io::{BufRead, BufReader, PipeReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use common::{cns, folder};

struct Block {
    /// What the comment says: its first line, and the rest.
    does: String,
    with: String,
    code: String,
    /// Where it is, for messages.
    line: usize,
}

fn blocks(text: &str) -> Vec<Block> {
    let mut found = Vec::new();
    let mut comment: Option<(String, String)> = None;
    let mut lines = text.lines().enumerate();
    while let Some((at, line)) = lines.next() {
        if let Some(start) = line.strip_prefix("<!-- ") {
            comment = Some(match start.strip_suffix(" -->") {
                Some(does) => (does.to_string(), String::new()),
                None => {
                    let rest = lines.by_ref().map(|(_, line)| line);
                    let rest: Vec<_> = rest.take_while(|line| *line != "-->").collect();
                    (start.to_string(), rest.join("\n"))
                }
            });
        } else if line.starts_with("```") {
            let code = lines.by_ref().map(|(_, line)| line);
            let code: Vec<_> = code.take_while(|line| *line != "```").collect();
            let (does, with) = comment
                .take()
                .unwrap_or_else(|| panic!("line {}: nothing says what this is for", at + 1));
            found.push(Block {
                does,
                with,
                code: code.join("\n") + "\n",
                line: at + 1,
            });
        }
    }
    found
}

/// Where the function, struct or enum is whose first line starts like this.
fn item(text: &str, start: &str) -> std::ops::Range<usize> {
    let from = text.find(&format!("\n{start}")).unwrap() + 1;
    let first = text[from..].lines().next().unwrap();
    if first.ends_with('}') {
        return from..from + first.len() + 1;
    }
    let indent = first.len() - first.trim_start().len();
    let end = format!("\n{}}}\n", &first[..indent]);
    from..from + text[from..].find(&end).unwrap() + end.len()
}

/// The words of a command, some of them in quotes.
fn words(command: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut quote = None;
    for c in command.chars() {
        match quote {
            Some(end) if c == end => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ' ' => words.push(String::new()),
            _ => words.last_mut().unwrap().push(c),
        }
    }
    words
}

/// The service while it runs.
struct Service {
    child: Child,
    out: BufReader<PipeReader>,
    asked: usize,
}

struct Reader {
    dir: PathBuf,
    /// In place of 8080, which something else can have.
    port: String,
    service: Option<Service>,
}

impl Reader {
    fn change(&self, path: &str, change: impl FnOnce(String) -> String) {
        let path = self.dir.join(path);
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, change(old)).unwrap();
        let (code, out, err) = cns(&self.dir, &["fmt", "--check"]);
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
    }

    /// Starts `cns`, and gives all that it shows, in the order in which it does.
    fn start(&self, args: &[String]) -> (Child, BufReader<PipeReader>) {
        let (shown, both) = std::io::pipe().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
        command.args(args).current_dir(&self.dir);
        // The next time, the C compiler has less to do.
        let place = Path::new(env!("CARGO_TARGET_TMPDIR")).join(env!("CARGO_CRATE_NAME"));
        command.env("XDG_CACHE_HOME", place.join("cache"));
        command.stdout(both.try_clone().unwrap()).stderr(both);
        (command.spawn().unwrap(), BufReader::new(shown))
    }

    fn run(&mut self, command: &str) -> String {
        let words = words(command);
        if words[0] == "curl" {
            return self.curl(&words[1..]);
        }
        assert_eq!(words[0], "cns", "{command}");
        let (mut child, mut shown) = self.start(&words[1..]);
        let mut text = String::new();
        shown.read_to_string(&mut text).unwrap();
        child.wait().unwrap();
        if words[1] == "new" {
            self.dir.push(&words[2]);
        }
        text
    }

    fn curl(&mut self, words: &[String]) -> String {
        let service = self.service.as_mut().expect("the service does not run");
        service.asked += 1;
        let path = words[0].strip_prefix("localhost:8080").unwrap();
        let (method, body) = match &words[1..] {
            [] => ("GET", ""),
            [option, body] if option == "-d" => ("POST", body.as_str()),
            others => panic!("{others:?}"),
        };
        let mut stream = TcpStream::connect(format!("127.0.0.1:{}", self.port)).unwrap();
        let length = body.len();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n{body}"
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer.split_once("\r\n\r\n").unwrap().1.to_string()
    }

    fn serve(&mut self) -> String {
        self.stop();
        // Only here, the port matters. Those in the tests are not real.
        let main = self.dir.join("src/main.cns");
        let source = std::fs::read_to_string(&main).unwrap();
        assert!(source.contains("8080"));
        std::fs::write(&main, source.replace("8080", &self.port)).unwrap();
        let (child, mut out) = self.start(&["run".to_string()]);
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        // It has read its source by now.
        std::fs::write(&main, source).unwrap();
        self.service = Some(Service {
            child,
            out,
            asked: 0,
        });
        line.replace(&self.port, "8080")
    }

    /// As with Ctrl-C.
    fn stop(&mut self) {
        let Some(mut service) = self.service.take() else {
            return;
        };
        let id = service.child.id().to_string();
        let sent = Command::new("kill").args(["-INT", &id]).status().unwrap();
        assert!(sent.success());
        let mut rest = String::new();
        service.out.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, format!("answered {} requests\n", service.asked));
        assert!(service.child.wait().unwrap().success());
    }

    /// Runs the commands of a block, and says where something else comes out.
    fn run_all(&mut self, block: &Block) -> Result<(), String> {
        for part in format!("\n{}", block.code).split("\n$ ").skip(1) {
            let (command, expected) = part.split_once('\n').unwrap_or((part, ""));
            let shown = match block.does.as_str() {
                "serve" => self.serve(),
                _ => self.run(command),
            };
            let lines = |text: &str| {
                let lines: Vec<_> = text.lines().map(str::trim_end).collect();
                lines.join("\n").trim_end().to_string()
            };
            if lines(&shown) != lines(expected) {
                let line = block.line;
                return Err(format!("line {line}: `{command}` shows\n{shown}"));
            }
        }
        Ok(())
    }
}

#[test]
fn everything_in_it_is_true() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = std::fs::read_to_string(root.join("docs/tutorial.md")).unwrap();
    let dir = folder("tutorial", &[]);
    std::fs::create_dir_all(&dir).unwrap();
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let mut reader = Reader {
        dir,
        port: port.unwrap().port().to_string(),
        service: None,
    };

    let mut wrong = Vec::new();
    for block in blocks(&text) {
        let (does, path) = block.does.split_once(' ').unwrap_or((&block.does, ""));
        let (with, code) = (&block.with, &block.code);
        match does {
            "file" => reader.change(path, |_| code.clone()),
            "same" => reader.change(path, |text| {
                assert_eq!(&text, code);
                text
            }),
            "replace" => reader.change(path, |mut text| {
                text.replace_range(item(&text, with), code);
                text
            }),
            "after" => reader.change(path, |mut text| {
                text.insert_str(item(&text, with).end, &format!("\n{code}"));
                text
            }),
            "line" => reader.change(path, |mut text| {
                let line = text.find(with).unwrap();
                let end = line + text[line..].find('\n').unwrap() + 1;
                text.insert_str(end, code);
                text
            }),
            "end" => reader.change(path, |text| format!("{text}\n{code}")),
            "try" => {
                let file = reader.dir.join(path);
                let text = std::fs::read_to_string(&file).unwrap();
                let (from, to) = with.split_once("\n=>").unwrap();
                assert_eq!(text.matches(from).count(), 1, "line {}", block.line);
                let to = to.strip_prefix('\n').unwrap_or(to);
                std::fs::write(&file, text.replace(from, to)).unwrap();
                wrong.extend(reader.run_all(&block).err());
                std::fs::write(&file, text).unwrap();
            }
            "run" | "serve" => wrong.extend(reader.run_all(&block).err()),
            "read" => {}
            _ => panic!("line {}: {}", block.line, block.does),
        }
    }
    reader.stop();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    let example = root.join("examples/signup");
    for path in [
        "common.toml",
        ".gitignore",
        "src/main.cns",
        "src/events.cns",
    ] {
        let read = |dir: &Path| std::fs::read_to_string(dir.join(path)).unwrap();
        assert_eq!(read(&reader.dir), read(&example), "{path}");
    }
}
