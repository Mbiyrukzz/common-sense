//! `cns lsp`: tells an editor what is wrong while somebody types, formats, and says where tests are.
//!
//! It speaks the Language Server Protocol: messages in JSON, each after a line that says how long it is.
//! The editor starts it, and ends it too.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use cns_syntax::format::{Unformatted, format};
use cns_syntax::{Diagnostic, Source, Sources, Span, is_std, tests_in};
use serde_json::{Value, json};

use crate::Failure;
use crate::paths::{Shown, whole};
use crate::project::{self, MANIFEST, Open, Problem, Target};

/// How long nobody has to type before it looks for mistakes again.
const PAUSE: Duration = Duration::from_millis(200);

/// More than any message about files that a program can have.
const LONGEST_MESSAGE: usize = 1 << 30;

// What the protocol calls the ways in which a request can be wrong.
const NOT_STARTED: i32 = -32002;
const INVALID_REQUEST: i32 = -32600;
const NO_SUCH_METHOD: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const FAILED: i32 = -32803;

/// Answers an editor until it says that this is the end.
pub fn run(input: impl BufRead + Send + 'static, out: impl Write) -> Result<(), Failure> {
    let (send, receive) = mpsc::channel();
    let reader = thread::Builder::new().spawn(move || {
        let mut input = input;
        loop {
            let message = read(&mut input);
            let is_last = !matches!(message, Ok(Some(_)));
            // If nobody listens any more, this is over.
            if send.send(message).is_err() || is_last {
                return;
            }
        }
    });
    reader.map_err(|e| format!("cannot start a thread: {e}"))?;
    let mut messages = Messages {
        receive,
        waiting: VecDeque::new(),
    };
    let mut server = Server {
        out,
        stage: Stage::New,
        shows_tests: false,
        documents: BTreeMap::new(),
        programs: BTreeMap::new(),
        shown: BTreeMap::new(),
        due: None,
        was_late: false,
    };
    let lost = |e: io::Error| Failure::Other(format!("cannot talk to the editor: {e}"));
    loop {
        let Some(message) = messages.next(server.due).map_err(lost)? else {
            server.look(&mut messages).map_err(lost)?;
            continue;
        };
        // An editor that is gone without a word has nobody to tell.
        let Some(message) = message else {
            return Err(Failure::Rejected);
        };
        if message["method"] == "exit" {
            return match server.stage {
                Stage::Over => Ok(()),
                _ => Err(Failure::Rejected),
            };
        }
        server.answer(&message).map_err(lost)?;
    }
}

/// Reads a message. `None` is the end.
fn read(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let wrong = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_string());
    let mut length = None;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length.filter(|&length| length <= LONGEST_MESSAGE);
    let length = length.ok_or_else(|| wrong("a message does not say how long it is"))?;
    let mut text = vec![0; length];
    input.read_exact(&mut text)?;
    let message = serde_json::from_slice(&text).map_err(|e| wrong(&format!("no JSON: {e}")))?;
    Ok(Some(message))
}

/// What the editor has sent.
struct Messages {
    receive: Receiver<io::Result<Option<Value>>>,
    /// Those that somebody has already looked at.
    waiting: VecDeque<io::Result<Option<Value>>>,
}

impl Messages {
    /// The next one, or the end of all. Nothing if it is time for something else before.
    fn next(&mut self, due: Option<Instant>) -> io::Result<Option<Option<Value>>> {
        if let Some(message) = self.waiting.pop_front() {
            return message.map(Some);
        }
        let message = match due {
            None => self.receive.recv().ok(),
            Some(due) => {
                let left = due.saturating_duration_since(Instant::now());
                match self.receive.recv_timeout(left) {
                    Ok(message) => Some(message),
                    Err(RecvTimeoutError::Timeout) => return Ok(None),
                    Err(RecvTimeoutError::Disconnected) => None,
                }
            }
        };
        message.unwrap_or(Ok(None)).map(Some)
    }

    /// Whether somebody has typed something in the meantime.
    fn has_change(&mut self) -> bool {
        self.waiting.extend(self.receive.try_iter());
        let is_change = |message: &io::Result<Option<Value>>| matches!(message, Ok(Some(message)) if message["method"] == "textDocument/didChange");
        self.waiting.iter().any(is_change)
    }
}

/// A file that is open in the editor.
struct Document {
    /// Where it is, without links. Nothing if it is only in the editor.
    path: Option<PathBuf>,
    text: String,
}

/// What belongs together, and is checked together.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    /// All files in the `src` of this folder.
    Project(PathBuf),
    /// A file that is in no project.
    File(PathBuf),
}

#[derive(Default)]
struct Program {
    /// False if something has changed since.
    is_checked: bool,
    /// The files it consists of, also those of its packages.
    files: BTreeSet<PathBuf>,
    /// What is wrong in each of them.
    mistakes: BTreeMap<PathBuf, Vec<Mistake>>,
}

/// As the protocol has them, but not which file other places are in: the editor can have another name for it.
#[derive(Clone, PartialEq)]
struct Mistake {
    range: Value,
    code: Option<&'static str>,
    message: String,
    /// Other places that explain it.
    notes: Vec<(PathBuf, Value, String)>,
}

#[derive(PartialEq)]
enum Stage {
    New,
    Running,
    /// The editor has said that it will end this.
    Over,
}

struct Server<W> {
    out: W,
    stage: Stage,
    /// Whether the editor knows what to do with `commonSense.runTest`.
    shows_tests: bool,
    /// By what the editor calls them.
    documents: BTreeMap<String, Document>,
    programs: BTreeMap<Place, Program>,
    /// What the editor shows for each file. Only those that have something.
    shown: BTreeMap<String, Vec<Value>>,
    /// When to look for mistakes, if something has changed.
    due: Option<Instant>,
    /// True if there was something newer when the last look was done.
    was_late: bool,
}

impl<W: Write> Server<W> {
    fn send(&mut self, message: Value) -> io::Result<()> {
        let mut message = message;
        message["jsonrpc"] = json!("2.0");
        let text = message.to_string();
        write!(self.out, "Content-Length: {}\r\n\r\n{text}", text.len())?;
        self.out.flush()
    }

    /// Does what a message says. What is no request gets no answer, also if it makes no sense.
    fn answer(&mut self, message: &Value) -> io::Result<()> {
        let Some(method) = message["method"].as_str() else {
            // An answer to something that this has asked for. There is nothing to do then.
            return Ok(());
        };
        let params = &message["params"];
        let Some(id) = message.get("id") else {
            return match self.stage {
                Stage::Running => self.notice(method, params),
                _ => Ok(()),
            };
        };
        let result = match self.stage {
            Stage::New if method != "initialize" => Err((NOT_STARTED, "say `initialize` first")),
            Stage::Over => Err((INVALID_REQUEST, "this is over")),
            _ => self.result(method, params),
        };
        self.send(match result {
            Ok(result) => json!({ "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "id": id, "error": { "code": code, "message": message } })
            }
        })
    }

    fn result(&mut self, method: &str, params: &Value) -> Result<Value, (i32, &'static str)> {
        match method {
            "initialize" => {
                self.stage = Stage::Running;
                self.shows_tests = params["initializationOptions"]["runTest"] == true;
                Ok(json!({
                    "capabilities": {
                        // It always gets the whole text, which is short compared to what checking it takes.
                        "textDocumentSync": { "openClose": true, "change": 1, "save": true },
                        "documentFormattingProvider": true,
                        "codeLensProvider": if self.shows_tests { json!({}) } else { Value::Null },
                    },
                    "serverInfo": { "name": "cns", "version": env!("CARGO_PKG_VERSION") },
                }))
            }
            "shutdown" => {
                self.stage = Stage::Over;
                self.due = None;
                Ok(Value::Null)
            }
            "textDocument/formatting" => self.formatted(self.document(params)?),
            "textDocument/codeLens" => Ok(self.tests(self.document(params)?)),
            _ => Err((NO_SUCH_METHOD, "cns cannot do this")),
        }
    }

    fn document(&self, params: &Value) -> Result<&Document, (i32, &'static str)> {
        let uri = params["textDocument"]["uri"].as_str();
        let document = uri.and_then(|uri| self.documents.get(uri));
        document.ok_or((INVALID_PARAMS, "this file is not open"))
    }

    fn formatted(&self, document: &Document) -> Result<Value, (i32, &'static str)> {
        let text = &document.text;
        match format(text, false) {
            Ok(new) if new == *text => Ok(json!([])),
            Ok(new) => {
                let all = Lines::new(text).range(0, text.len());
                Ok(json!([{ "range": all, "newText": new }]))
            }
            // Where the mistake is can be seen already.
            Err(Unformatted::Wrong(_)) => Ok(Value::Null),
            Err(Unformatted::Changed) => Err((
                FAILED,
                "this stays as it is, because it would become another program; this is a mistake in cns",
            )),
        }
    }

    /// What to show above each test.
    fn tests(&self, document: &Document) -> Value {
        let Some(path) = document.path.as_deref().filter(|_| self.shows_tests) else {
            return json!([]);
        };
        let place = Place::of(path);
        let folder = place.folder();
        let file = path.strip_prefix(folder).unwrap_or(path);
        let lines = Lines::new(&document.text);
        let tests = tests_in(&document.text).into_iter().map(|(name, span)| {
            json!({
                "range": lines.range(span.start as usize, span.end as usize),
                "command": {
                    "title": "Run test",
                    "command": "commonSense.runTest",
                    "arguments": [{ "folder": folder, "file": file.shown(), "name": name }],
                },
            })
        });
        tests.collect()
    }

    /// Something that has happened in the editor.
    fn notice(&mut self, method: &str, params: &Value) -> io::Result<()> {
        let document = &params["textDocument"];
        let uri = document["uri"].as_str().unwrap_or_default();
        match method {
            "initialized" => {
                // Not all editors can do this. The others at least say when they have saved something.
                return self.send(json!({
                    "id": "files",
                    "method": "client/registerCapability",
                    "params": { "registrations": [{
                        "id": "files",
                        "method": "workspace/didChangeWatchedFiles",
                        "registerOptions": { "watchers": [
                            { "globPattern": "**/*.cns" },
                            { "globPattern": format!("**/{MANIFEST}") },
                        ] },
                    }] },
                }));
            }
            "textDocument/didOpen" => {
                let text = document["text"].as_str();
                let is_ours = document["languageId"] == "cns" || uri.ends_with(".cns");
                if let Some(text) = text.filter(|_| is_ours) {
                    let path = path_of(uri);
                    let path = path.map(|path| whole(&path).unwrap_or(path));
                    self.changed(path.as_deref(), Duration::ZERO);
                    let text = text.to_string();
                    self.documents
                        .insert(uri.to_string(), Document { path, text });
                }
            }
            "textDocument/didChange" => {
                let changes = params["contentChanges"].as_array();
                let text = changes.and_then(|all| all.last()?["text"].as_str());
                if let (Some(document), Some(text)) = (self.documents.get_mut(uri), text) {
                    document.text = text.to_string();
                    let path = document.path.clone();
                    self.changed(path.as_deref(), PAUSE);
                }
            }
            "textDocument/didClose" => {
                if let Some(document) = self.documents.remove(uri) {
                    // From now on, what is on the disk counts.
                    self.changed(document.path.as_deref(), Duration::ZERO);
                }
            }
            "textDocument/didSave" => {
                // Others can use what was saved, such as a file that was not there before.
                self.all_changed();
            }
            "workspace/didChangeWatchedFiles" => {
                let is_open = |change: &Value| {
                    let path = change["uri"].as_str().and_then(path_of);
                    self.documents
                        .values()
                        .any(|open| open.path == path && path.is_some())
                };
                let changes = params["changes"].as_array();
                // 2 is another text. For an open file, the one in the editor counts.
                let matters = |change: &Value| change["type"] != 2 || !is_open(change);
                if changes.is_some_and(|all| all.iter().any(matters)) {
                    self.all_changed();
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// A file has another text than before.
    fn changed(&mut self, path: Option<&Path>, pause: Duration) {
        // Without a place, nobody can import it, and it can import nothing.
        let Some(path) = path else { return };
        let own = Place::of(path);
        for (place, program) in &mut self.programs {
            if *place == own || program.files.contains(path) {
                program.is_checked = false;
            }
        }
        self.due = Some(Instant::now() + pause);
    }

    /// Any file can have changed, and also which files there are.
    fn all_changed(&mut self) {
        for program in self.programs.values_mut() {
            program.is_checked = false;
        }
        self.due = Some(Instant::now() + PAUSE);
    }

    /// Looks for mistakes in all that has changed, and shows them.
    fn look(&mut self, messages: &mut Messages) -> io::Result<()> {
        self.due = None;
        let paths = self.documents.values().filter_map(|open| {
            let path = open.path.as_ref()?;
            Some((Place::of(path), path.clone()))
        });
        let mut places: BTreeMap<Place, PathBuf> = BTreeMap::new();
        for (place, path) in paths {
            places.entry(place).or_insert(path);
        }
        self.programs.retain(|place, _| places.contains_key(place));
        let texts = self.documents.values();
        let texts = texts.filter_map(|open| Some((open.path.clone()?, open.text.clone())));
        let texts: Rc<Open> = Rc::new(texts.collect());
        for (place, path) in places {
            let program = self.programs.entry(place.clone()).or_default();
            if program.is_checked {
                continue;
            }
            *program = place.check(&path, &texts);
            // What is wrong in an older text helps nobody. But whoever types without a pause should see something, too.
            if !self.was_late && messages.has_change() {
                self.was_late = true;
                program.is_checked = false;
                self.due = Some(Instant::now() + PAUSE);
                return Ok(());
            }
        }
        self.was_late = false;
        self.show()
    }

    /// Tells the editor what is different from before.
    fn show(&mut self) -> io::Result<()> {
        let mut now: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mistakes = self.programs.values().flat_map(|program| &program.mistakes);
        for (path, mistakes) in mistakes {
            let all = now.entry(self.uri(path)).or_default();
            for mistake in mistakes {
                let mistake = self.for_editor(mistake);
                // Two programs can use the same file.
                if !all.contains(&mistake) {
                    all.push(mistake);
                }
            }
        }
        let before = std::mem::take(&mut self.shown);
        for uri in before.keys().filter(|uri| !now.contains_key(*uri)) {
            self.publish(uri, &[])?;
        }
        for (uri, mistakes) in &now {
            if before.get(uri) != Some(mistakes) {
                self.publish(uri, mistakes)?;
            }
        }
        self.shown = now;
        Ok(())
    }

    fn publish(&mut self, uri: &str, mistakes: &[Value]) -> io::Result<()> {
        self.send(json!({
            "method": "textDocument/publishDiagnostics",
            "params": { "uri": uri, "diagnostics": mistakes },
        }))
    }

    fn for_editor(&self, mistake: &Mistake) -> Value {
        let notes = mistake.notes.iter().map(|(path, range, text)| {
            json!({ "location": { "uri": self.uri(path), "range": range }, "message": text })
        });
        let mut shown = json!({
            "range": mistake.range,
            "severity": 1,
            "source": "cns",
            "message": mistake.message,
            "relatedInformation": notes.collect::<Value>(),
        });
        if let Some(code) = mistake.code {
            shown["code"] = json!(code);
        }
        shown
    }

    /// What the editor calls a file.
    fn uri(&self, path: &Path) -> String {
        let mut open = self.documents.iter();
        let open = open.find(|(_, document)| document.path.as_deref() == Some(path));
        open.map_or_else(|| uri_of(path), |(uri, _)| uri.clone())
    }
}

impl Place {
    /// What this file is a part of.
    fn of(path: &Path) -> Place {
        let folders = path.ancestors().skip(1);
        let mut projects = folders.filter(|folder| folder.ends_with("src"));
        let project = projects.find_map(|src| {
            let project = src.parent()?;
            project.join(MANIFEST).is_file().then_some(project)
        });
        match project {
            Some(project) => Place::Project(project.to_path_buf()),
            None => Place::File(path.to_path_buf()),
        }
    }

    fn folder(&self) -> &Path {
        match self {
            Place::Project(folder) => folder,
            Place::File(file) => file.parent().unwrap_or(file),
        }
    }

    /// Does the same as `cns check` in the folder. `open` is one of its files that is open.
    fn check(&self, open: &Path, texts: &Rc<Open>) -> Program {
        let mut program = Program {
            is_checked: true,
            ..Program::default()
        };
        // Then files have the names that they have for `cns check`, also in what it says.
        let folder = self.folder();
        let before = std::env::current_dir();
        let result = match std::env::set_current_dir(folder) {
            Err(e) => {
                let message = format!("cannot open {}: {e}", folder.shown());
                Err(Problem::Other(message))
            }
            Ok(()) => self
                .target()
                .and_then(|target| crate::check(&target, texts)),
        };
        // On Windows, nobody can rename or remove a folder in which a program is.
        let _ = before.and_then(std::env::set_current_dir);
        let real = |source: &Source| {
            let path = folder.join(&source.name);
            whole(&path).unwrap_or(path)
        };
        let own = |sources: &Sources| {
            let files = sources.files().iter();
            let files = files.filter(|source| !is_std(&source.name));
            files.map(real).collect()
        };
        match result {
            Ok(sources) => program.files = own(&sources),
            Err(Problem::Mistakes(sources, diags)) => {
                program.files = own(&sources);
                let mut files = Files::new(&sources);
                for diag in &diags {
                    let (source, range) = files.place(diag.span);
                    let mistake = mistake(diag, range, &mut files, &real);
                    let all = program.mistakes.entry(real(source)).or_default();
                    all.push(mistake);
                }
            }
            // This is about no place in a file, such as a file that is no text.
            Err(Problem::Other(message)) => {
                let mistake = Mistake {
                    range: Lines::new("").range(0, 0),
                    code: None,
                    message,
                    notes: Vec::new(),
                };
                program.mistakes.insert(open.to_path_buf(), vec![mistake]);
            }
        }
        program
    }

    fn target(&self) -> Result<Target, Problem> {
        match self {
            Place::Project(_) => project::current(),
            Place::File(file) => Ok(Target {
                file: file.file_name().unwrap_or_default().into(),
                project: None,
                area: None,
                is_for_godot: false,
            }),
        }
    }
}

fn mistake<'s>(
    diag: &Diagnostic,
    range: Value,
    files: &mut Files<'s>,
    real: &impl Fn(&'s Source) -> PathBuf,
) -> Mistake {
    let mut message = diag.message.clone();
    if !diag.label.is_empty() {
        message += &format!("\n{}", diag.label);
    }
    if let Some(help) = &diag.help {
        message += &format!("\nHelp: {help}");
    }
    let mut notes = Vec::new();
    for (span, text) in &diag.notes {
        let (source, range) = files.place(*span);
        if !is_std(&source.name) {
            notes.push((real(source), range, text.clone()));
        }
    }
    Mistake {
        range,
        code: Some(diag.code),
        message,
        notes,
    }
}

/// Finds places in files.
struct Files<'s> {
    sources: &'s Sources,
    /// Only for those that something is wrong in.
    lines: BTreeMap<usize, Lines<'s>>,
}

impl<'s> Files<'s> {
    fn new(sources: &'s Sources) -> Self {
        let lines = BTreeMap::new();
        Files { sources, lines }
    }

    /// The file that this is in, and where.
    fn place(&mut self, span: Span) -> (&'s Source, Value) {
        let index = self.sources.index(span);
        let source = &self.sources.files()[index];
        let lines = self.lines.entry(index);
        let lines = lines.or_insert_with(|| Lines::new(&source.text));
        let at = |position: u32| (position - source.start) as usize;
        (source, lines.range(at(span.start), at(span.end)))
    }
}

/// A text, and where its lines start.
struct Lines<'t> {
    text: &'t str,
    starts: Vec<usize>,
}

impl<'t> Lines<'t> {
    fn new(text: &'t str) -> Self {
        let breaks = text.match_indices('\n').map(|(at, _)| at + 1);
        let starts = std::iter::once(0).chain(breaks).collect();
        Lines { text, starts }
    }

    fn range(&self, start: usize, end: usize) -> Value {
        json!({ "start": self.position(start), "end": self.position(end) })
    }

    /// The protocol counts from 0, and a character outside of the usual ones as two, as UTF-16 does.
    fn position(&self, at: usize) -> Value {
        let line = self.starts.partition_point(|&start| start <= at) - 1;
        let before = &self.text[self.starts[line]..at];
        let column: usize = before.chars().map(char::len_utf16).sum();
        json!({ "line": line, "character": column })
    }
}

/// `file:///home/me/a%20b.cns` is `/home/me/a b.cns`. Nothing for what is not on the disk.
fn path_of(uri: &str) -> Option<PathBuf> {
    let whole = uri.strip_prefix("file://")?;
    // In front of the path, there can be the name of a computer.
    let (computer, path) = whole.split_at(whole.find('/')?);
    let mut bytes = Vec::new();
    let mut rest = path.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'%' => {
                let digit = |byte: Option<u8>| char::from(byte?).to_digit(16);
                (digit(rest.next())? * 16 + digit(rest.next())?) as u8
            }
            byte => byte,
        });
    }
    let path = String::from_utf8(bytes).ok()?;
    Some(match cfg!(windows) {
        true => on_windows(computer, &path),
        false => path.into(),
    })
}

/// There, `file:///c%3A/games/a.cns` is `C:/games/a.cns`, and `file://server/games/a.cns` is `//server/games/a.cns`.
fn on_windows(computer: &str, path: &str) -> PathBuf {
    if !computer.is_empty() {
        return format!("//{computer}{path}").into();
    }
    match path.as_bytes() {
        // Editors write this letter small, and Windows does not. Two paths are only the same with the same letter.
        [b'/', disk, b':', ..] if disk.is_ascii_alphabetic() => {
            format!("{}{}", disk.to_ascii_uppercase() as char, &path[2..]).into()
        }
        _ => path.into(),
    }
}

fn uri_of(path: &Path) -> String {
    let path = path.shown();
    // The name of a computer comes instead of the first two.
    let mut uri = match path.as_str() {
        path if cfg!(windows) && path.starts_with("//") => "file:",
        path if path.starts_with('/') => "file://",
        _ => "file:///",
    }
    .to_string();
    for byte in path.bytes() {
        match byte {
            b'/' | b'-' | b'.' | b'_' | b'~' => uri.push(char::from(byte)),
            _ if byte.is_ascii_alphanumeric() => uri.push(char::from(byte)),
            _ => uri += &format!("%{byte:02X}"),
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_files_go_there_and_back() {
        for path in ["/home/me/a.cns", "/a b/ä%/😀.cns", "/a+b/c#d?e.cns", "/"] {
            assert_eq!(path_of(&uri_of(Path::new(path))).unwrap(), Path::new(path));
        }
        assert_eq!(uri_of(Path::new("/a b/c.cns")), "file:///a%20b/c.cns");
        // Editors do not agree on what needs a `%`.
        assert_eq!(
            path_of("file:///a/b%3a(c).cns").unwrap(),
            Path::new("/a/b:(c).cns")
        );
        let named = path_of("file://here/a.cns").unwrap();
        let wanted = if cfg!(windows) {
            "//here/a.cns"
        } else {
            "/a.cns"
        };
        assert_eq!(named, Path::new(wanted));
        for (computer, path, wanted) in [
            ("", "/c:/a b/c.cns", "C:/a b/c.cns"),
            ("", "/C:/c.cns", "C:/c.cns"),
            ("", "/c.cns", "/c.cns"),
            ("server", "/games/c.cns", "//server/games/c.cns"),
        ] {
            assert_eq!(on_windows(computer, path), Path::new(wanted));
        }
        #[cfg(windows)]
        for (path, wanted) in [
            (r"C:\a b\c.cns", "file:///C%3A/a%20b/c.cns"),
            (r"\\server\games\c.cns", "file://server/games/c.cns"),
        ] {
            assert_eq!(uri_of(Path::new(path)), wanted);
            assert_eq!(path_of(wanted).unwrap(), Path::new(path));
        }
        for wrong in [
            "untitled:Untitled-1",
            "file:///a%2",
            "file:///%ff",
            "file://",
            "",
        ] {
            assert_eq!(path_of(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn places_count_as_editors_do() {
        let lines = Lines::new("ab\nä😀c\n\r\n");
        for (at, line, column) in [
            (0, 0, 0),
            (2, 0, 2),
            (3, 1, 0),
            (5, 1, 1),
            (9, 1, 3),
            (10, 1, 4),
            (11, 2, 0),
            (13, 3, 0),
        ] {
            let expected = json!({ "line": line, "character": column });
            assert_eq!(lines.position(at), expected, "{at}");
        }
    }
}
