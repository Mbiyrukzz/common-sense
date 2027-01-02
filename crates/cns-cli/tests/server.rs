//! Starts services and talks to them over the network of this computer.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cns_vm::Request;

// Only what a client needs is used of these two.
#[allow(dead_code)]
#[path = "common/requests.rs"]
mod requests;
#[allow(dead_code)]
#[path = "common/start.rs"]
mod start;

use cns_system::http1::{Reader, Step};
use requests::{MAX_BODY, Random, STATUSES, broken, pieces, request, shown, written};

/// A folder with a program in it.
fn folder(name: &str, source: &str) -> PathBuf {
    let dir = start::place().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.cns"), source).unwrap();
    dir
}

/// A port that nobody uses. They are below those that the system gives to clients.
fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    loop {
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let start = std::process::id() as u16 % 1_000 * 20;
        let port = 10_000 + (start + next) % 20_000;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// A program that runs until it is told to stop.
struct Server {
    child: Child,
    port: u16,
    err: Box<dyn BufRead + Send + Sync>,
}

/// How a program ended.
struct Ended {
    status: ExitStatus,
    out: String,
    err: String,
}

/// What asks a program to stop, besides Ctrl-C. On Windows, this is the same.
fn asks_to_stop() -> &'static str {
    match start::is_for_windows() {
        true => "-INT",
        false => "-TERM",
    }
}

impl Server {
    /// Starts a program in which `PORT` stands for a port, and waits until it listens.
    fn start(name: &str, source: &str) -> Server {
        Server::start_with(name, source, "")
    }

    /// `before` is a command for the shell.
    fn start_with(name: &str, source: &str, before: &str) -> Server {
        let port = free_port();
        let dir = folder(name, &source.replace("PORT", &port.to_string()));
        let program = start::cns(&dir, &["run", "main.cns"]);
        let mut child = Command::new("sh")
            .args(["-c", &format!("{before}\nexec \"$0\" \"$@\"")])
            .arg(program.get_program())
            .args(program.get_args())
            .current_dir(dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut err = Box::new(BufReader::new(child.stderr.take().unwrap()));
        let mut line = String::new();
        err.read_line(&mut line).unwrap();
        let mut server = Server { child, port, err };
        let is_right = |host| line == format!("Listening on http://{host}:{port}\n");
        if !is_right("127.0.0.1") && !is_right("[::1]") {
            server.err.read_to_string(&mut line).unwrap();
            panic!("{name}: {line}");
        }
        server
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        // Nothing here takes that long, unless it hangs.
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        stream.set_nodelay(true).unwrap();
        stream
    }

    fn signal(&self, name: &str) {
        let id = self.child.id().to_string();
        let name = match name {
            "-TERM" => asks_to_stop(),
            other => other,
        };
        let status = Command::new("kill").args([name, &id]).status();
        assert!(status.unwrap().success());
    }

    /// Waits for the end of the program.
    fn end(mut self) -> Ended {
        let (mut out, mut err) = (String::new(), String::new());
        self.err.read_to_string(&mut err).unwrap();
        let mut stdout = self.child.stdout.take().unwrap();
        stdout.read_to_string(&mut out).unwrap();
        let status = self.child.wait().unwrap();
        Ended { status, out, err }
    }

    fn stop(self) -> Ended {
        self.signal("-TERM");
        let ended = self.end();
        assert_eq!(ended.status.code(), Some(0), "{}", ended.err);
        ended
    }
}

/// If a test fails, its server should not stay.
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.headers.iter();
        let found = headers.find(|(known, _)| known == name);
        found.map(|(_, value)| value.as_str())
    }

    /// In the form in which the programs here show it.
    fn line(&self) -> String {
        let headers = self
            .headers
            .iter()
            .filter(|(name, _)| !["date", "content-length", "connection"].contains(&name.as_str()));
        let headers = headers.map(|(name, value)| format!("{name}: {value} | "));
        format!(
            "{} {}{}",
            self.status,
            headers.collect::<String>(),
            self.body
        )
    }
}

/// Takes answers out of what arrives.
struct Answers {
    stream: TcpStream,
    bytes: Vec<u8>,
}

impl Answers {
    fn new(stream: &TcpStream) -> Answers {
        Answers {
            stream: stream.try_clone().unwrap(),
            bytes: Vec::new(),
        }
    }

    /// Gives false at the end of the connection.
    fn read(&mut self) -> bool {
        let mut buffer = [0; 50_000];
        let size = match self.stream.read(&mut buffer) {
            Ok(size) => size,
            Err(error) if error.kind() == ErrorKind::ConnectionReset => 0,
            Err(error) => panic!("{error} after {}", self.bytes.escape_ascii()),
        };
        self.bytes.extend(&buffer[..size]);
        size > 0
    }

    /// The next answer. Nothing if the connection has ended.
    fn next(&mut self, only_head: bool) -> Option<Answer> {
        let (mut answer, start, length) = loop {
            let mut headers = [httparse::EMPTY_HEADER; 50];
            let mut response = httparse::Response::new(&mut headers);
            if let httparse::Status::Complete(size) = response.parse(&self.bytes).unwrap() {
                let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
                let headers = response.headers.iter();
                let headers = headers.map(|header| (header.name.to_string(), text(header.value)));
                let answer = Answer {
                    status: response.code.unwrap(),
                    headers: headers.collect(),
                    body: String::new(),
                };
                let length = answer.header("content-length").map(|n| n.parse().unwrap());
                break (answer, size, length);
            }
            if !self.read() {
                assert!(self.bytes.is_empty(), "{}", self.bytes.escape_ascii());
                return None;
            }
        };
        let has_none = only_head || [100, 204, 304].contains(&answer.status);
        assert_eq!(length.is_none(), [100, 204, 304].contains(&answer.status));
        let end = start + if has_none { 0 } else { length.unwrap_or(0) };
        while self.bytes.len() < end {
            assert!(self.read(), "the body is not all there");
        }
        answer.body = shown(&self.bytes[start..end]);
        self.bytes.drain(..end);
        Some(answer)
    }

    /// Checks that the server ends the connection, and has said nothing else.
    fn end(&mut self) {
        assert_eq!(self.next(false), None);
    }
}

/// Sends bytes in random pieces, some of them after a while.
fn send(mut stream: &TcpStream, bytes: &[u8], random: &mut Random) {
    for piece in pieces(bytes, random) {
        if random.percent(2) {
            std::thread::sleep(Duration::from_micros(random.next() % 2_000));
        }
        // The server can have refused it already.
        if stream.write_all(piece).is_err() {
            return;
        }
    }
}

/// Sends a request and gives the answer, on a connection of its own.
fn ask(server: &Server, text: &str) -> Answer {
    let mut stream = server.connect();
    stream.write_all(text.as_bytes()).unwrap();
    let answer = Answers::new(&stream).next(text.starts_with("HEAD"));
    answer.expect("there is an answer")
}

fn get(server: &Server, path: &str) -> Answer {
    ask(server, &format!("GET {path} HTTP/1.1\r\nhost: a\r\n\r\n"))
}

/// Shows all that a service gets to see of a request.
const ECHO: &str = r#"import std/http

struct Echo: http.Service {
    statuses: List<String>

    fn answer(self, request: http.Request) -> http.Response {
        var status = 200
        for header in request.headers {
            for known in self.statuses {
                if header.name == "x-status" && header.value == known { status = number(known) }
            }
        }
        if status == 204 || status == 304 { return http.Response.new(status).with_header("X-None", "ü") }
        if request.body == "" && request.bytes().len() > 0 {
            return http.bytes(status, "image/x-back", request.bytes()).with_header("X-Size", "${request.bytes().len()}")
        }
        var headers: List<Json> = []
        for header in request.headers {
            headers.push(Json.Array([Json.String(header.name), Json.String(header.value)]))
        }
        let query = match request.query("b") { Some(text) => Json.String(text), None => Json.Null }
        let cookie = match request.header("Cookie") { Some(text) => Json.String(text), None => Json.Null }
        var response = http.json(status, Json.Object([
            "method": Json.String(request.method),
            "url": Json.String(request.url),
            "headers": Json.Array(headers),
            "body": Json.String(request.body),
            "query": query,
            "cookie": cookie,
            "stock": Json.Bool(request.is("GET", "/stock/_"))
        ]))
        for header in request.headers {
            if header.name == "x-one" {
                response.headers.push(http.Header { name: "X-Back", value: header.value })
            }
        }
        return response
    }
}

fn number(text: String) -> Int {
    return match text.parse_int() { Some(n) => n, None => 0 }
}

fn echo() -> Result<Int, String> {
    var settings = http.Settings.new(PORT)
    settings.max_body = MAX_BODY
    return http.serve_with(settings, Echo { statuses: [STATUSES] })
}
"#;

const SERVE: &str = r#"
fn main() {
    match echo() {
        Ok(count) => print("answered ${count}")
        Err(why) => print(why)
    }
}
"#;

/// Sends the requests in a file to the service in the same program.
const SEND: &str = r#"
fn text(json: Json) -> String {
    return match json { String(text) => text, _ => "?" }
}

fn list(json: Json) -> List<Json> {
    return match json { Array(list) => copy(list), _ => [] }
}

fn ask(json: Json) -> String {
    let parts = list(json)
    var request = http.Request.new(text(parts[0]), "http://localhost:PORT${text(parts[1])}")
    for header in list(parts[2]) {
        let header = list(header)
        request.headers.push(http.Header { name: text(header[0]), value: text(header[1]) })
    }
    match parts[3] {
        Array(numbers) => {
            var bytes: List<UInt8> = []
            for number in numbers { bytes.push(match number.int() { Some(n) => to_uint8(n), None => to_uint8(0) }) }
            let kind = match request.header("content-type") { Some(kind) => kind, None => "?" }
            request = request.with_bytes(kind, bytes.to_bytes())
        }
        _ => request.body = text(parts[3])
    }
    match http.send(request, Duration.seconds(5)) {
        Ok(response) => {
            var line = "${response.status} "
            for header in response.headers {
                // Only real servers add this.
                if header.name != "date" { line += "${header.name}: ${header.value} | " }
            }
            if response.body != "" || response.bytes().len() == 0 { return line + response.body }
            line += "bytes"
            for byte in response.bytes() { line += " ${byte}" }
            return line
        }
        Err(error) => return "${error}"
    }
}

fn is_there() -> Bool {
    return match http.get("http://localhost:PORT") { Ok(_) => true, Err(_) => false }
}

fn main() {
    let text = match File.read("requests.json") { Ok(text) => text, Err(error) => "${error}" }
    let requests = match text.parse_json() { Ok(json) => json, Err(_) => Json.Null }
    scope {
        let server = spawn echo()
        // In a real run, it takes a moment until it is there.
        while !is_there() { sleep(Duration.milliseconds(1)) }
        for request in list(requests) { print(ask(request)) }
        server.cancel()
    }
}
"#;

fn echo(main: &str) -> String {
    let statuses: String = STATUSES
        .iter()
        .map(|code| format!("\"{code}\", "))
        .collect();
    let source = ECHO.replace("STATUSES", &statuses);
    source.replace("MAX_BODY", &MAX_BODY.to_string()) + main
}

fn json(text: &str) -> String {
    let chars = text.chars().map(|c| match c {
        '"' | '\\' => format!("\\{c}"),
        c if c.is_control() => format!("\\u{:04x}", c as u32),
        c => c.to_string(),
    });
    format!("\"{}\"", chars.collect::<String>())
}

/// What a program gets that sends these requests to itself, in a simulated or a real run.
fn sent(requests: &[Request], flags: &[&str], port: u16) -> Vec<String> {
    let requests = requests.iter().map(|request| {
        // It sends the host itself.
        let headers = request.headers.iter().filter(|(name, _)| name != "host");
        let headers = headers.map(|(name, value)| format!("[{}, {}]", json(name), json(value)));
        let headers = headers.collect::<Vec<_>>().join(", ");
        let (method, url) = (json(&request.method), json(&request.url));
        let body = match str::from_utf8(&request.body) {
            Ok(text) => json(text),
            Err(_) => format!("{:?}", request.body),
        };
        format!("[{method}, {url}, [{headers}], {body}]")
    });
    let requests = requests.collect::<Vec<_>>().join(",\n");
    let source = echo(SEND).replace("PORT", &port.to_string());
    let dir = folder(&format!("sent{port}"), &source);
    std::fs::write(dir.join("requests.json"), format!("[{requests}]")).unwrap();
    let args = [&["run"], flags, &["main.cns"]].concat();
    let output = start::cns(&dir, &args).output().unwrap();
    let err = String::from_utf8(output.stderr).unwrap();
    let listens = format!("Listening on http://127.0.0.1:{port}\n");
    let wanted = if flags.is_empty() { &listens } else { "" };
    assert_eq!((output.status.code(), err.as_str()), (Some(0), wanted));
    let out = String::from_utf8(output.stdout).unwrap();
    out.split_terminator('\n')
        .map(|line| line.to_string())
        .collect()
}

/// Runs `test` for each number up to `count`, on several threads.
fn for_many(count: usize, test: impl Fn(usize) + Sync) {
    const THREADS: usize = 16;
    let test = &test;
    std::thread::scope(|scope| {
        for thread in 0..THREADS {
            scope.spawn(move || (thread..count).step_by(THREADS).for_each(test));
        }
    });
}

/// The answers that the server gives without the program.
const REFUSED: [&str; 3] = ["400", "413", "431"];

#[test]
fn the_answers_are_the_same_as_in_a_simulated_run() {
    const ALL: usize = 4_000;
    let requests: Vec<Request> = (0..ALL).map(|n| request(&mut Random::new(n))).collect();
    let wanted = sent(&requests, &["--seed", "1"], 8080);
    assert_eq!(wanted.len(), ALL);
    let refused = wanted
        .iter()
        .filter(|line| REFUSED.contains(&line.trim_end()));
    let refused = refused.count();
    assert!(refused > 100 && refused < ALL / 5, "{refused}");
    for code in STATUSES {
        let count = wanted.iter().filter(|line| line.starts_with(code)).count();
        assert!(count > 100, "{code} {count}");
    }

    let server = Server::start("same", &echo(SERVE));
    // Each connection gets some of them. If one is refused, that is its end.
    const TOGETHER: usize = 8;
    for_many(ALL / TOGETHER, |batch| {
        let mut random = Random::new(batch);
        let mut next = batch * TOGETHER;
        let end = next + TOGETHER;
        while next < end {
            let count = (1 + random.below(5)).min(end - next);
            let bytes: Vec<u8> = (next..next + count)
                .flat_map(|n| written(&requests[n], &mut random))
                .collect();
            let stream = server.connect();
            let mut answers = Answers::new(&stream);
            send(&stream, &bytes, &mut random);
            for (request, wanted) in requests[next..next + count].iter().zip(&wanted[next..]) {
                let answer = answers.next(request.method == "HEAD");
                let answer = answer.unwrap_or_else(|| panic!("no answer to {request:?}"));
                // The space at the end depends on whether there is a body.
                let line = answer.line();
                assert_eq!(line.trim_end(), wanted.trim_end(), "{request:?}");
                next += 1;
                let is_refused = REFUSED.contains(&line.trim_end());
                assert_eq!(answer.header("connection"), is_refused.then_some("close"));
                if is_refused {
                    answers.end();
                    break;
                }
            }
        }
    });
    let ended = server.stop();
    assert_eq!(ended.out, format!("answered {}\n", ALL - refused));
    assert_eq!(ended.err, "");
}

/// Our own client gets on with our own server.
#[test]
fn a_program_can_send_requests_to_itself() {
    let requests: Vec<Request> = (0..4_000).map(|n| request(&mut Random::new(n))).collect();
    let port = free_port();
    let wanted = sent(&requests, &["--seed", "2"], port);
    let found = sent(&requests, &[], port);
    assert_eq!(found.len(), wanted.len());
    for ((found, wanted), request) in found.iter().zip(&wanted).zip(&requests) {
        assert_eq!(found, wanted, "{request:?}");
    }
}

/// The status that `ECHO` gives.
fn status(request: &Request) -> u16 {
    let headers = request.headers.iter();
    let mut asked =
        headers.filter(|(name, value)| name == "x-status" && STATUSES.contains(&value.as_str()));
    asked
        .next_back()
        .map_or(200, |(_, value)| value.parse().unwrap())
}

#[test]
fn broken_requests_do_no_harm() {
    let server = Server::start("broken", &echo(SERVE));
    let answered = std::sync::atomic::AtomicUsize::new(0);
    let refused = std::sync::atomic::AtomicUsize::new(0);
    for_many(4_000, |number| {
        let mut random = Random::new(number);
        let mut bytes = Vec::new();
        for _ in 0..1 + random.below(3) {
            bytes.extend(written(&request(&mut random), &mut random));
        }
        let bytes = broken(bytes, &mut random);
        // The reader has tests of its own.
        let mut reader = Reader::new(MAX_BODY);
        reader.feed(&bytes);
        let mut wanted = Vec::new();
        loop {
            match reader.step() {
                Step::Request(message) => {
                    answered.fetch_add(1, Ordering::Relaxed);
                    wanted.push((status(&message.request), message.only_head));
                    if message.close {
                        break;
                    }
                }
                Step::More if reader.is_empty() => break,
                // The end is missing.
                Step::More => {
                    refused.fetch_add(1, Ordering::Relaxed);
                    wanted.push((400, false));
                    break;
                }
                Step::Refuse(status) => {
                    refused.fetch_add(1, Ordering::Relaxed);
                    wanted.push((status, false));
                    break;
                }
            }
        }
        let stream = server.connect();
        let mut answers = Answers::new(&stream);
        send(&stream, &bytes, &mut random);
        let _ = stream.shutdown(Shutdown::Write);
        for (status, only_head) in wanted {
            let answer = answers.next(only_head);
            let answer = answer.map(|answer| answer.status);
            assert_eq!(answer, Some(status), "{number} {}", bytes.escape_ascii());
        }
        answers.end();
    });
    let (answered, refused) = (answered.into_inner(), refused.into_inner());
    assert!(answered > 1_000 && refused > 1_000, "{answered} {refused}");
    let ended = server.stop();
    assert_eq!(ended.out, format!("answered {answered}\n"));
    assert_eq!(ended.err, "");
}

/// A service with something for each of the tests below.
const SHOP: &str = r#"import std/http

struct Shop: http.Service {
    large: String

    fn answer(self, request: http.Request) -> http.Response {
        if request.is("GET", "/fast") { return http.text(200, "fast") }
        if request.is("POST", "/size") { return http.text(200, "${request.body.len()}") }
        if request.is("GET", "/large") { return http.text(200, self.large) }
        if request.is("GET", "/sleep/_") {
            sleep(Duration.milliseconds(number(request.part(1))))
            return http.text(200, "slow")
        }
        if request.is("GET", "/busy") { while true { } }
        if request.is("GET", "/divide/_") { return http.text(200, "${average(number(request.part(1)))}") }
        return http.text(404, "")
    }
}

fn average(count: Int) -> Int { return 10 / count }

fn number(text: String) -> Int {
    return match text.parse_int() { Some(n) => n, None => 0 }
}

fn main() {
    var settings = http.Settings.new(PORT)
    settings.at_most = Duration.milliseconds(AT_MOST)
    settings.max_requests = MOST
    settings.max_body = MAX_BODY
    var large = "0123456789"
    while large.len() < 20_000_000 { large += large }
    let shop = Shop { large: large }
    match http.serve_with(settings, shop) {
        Ok(count) => print("answered ${count}")
        Err(why) => print(why)
    }
    match http.serve_with(settings, shop) {
        Ok(count) => print("then ${count}")
        Err(why) => print(why)
    }
}
"#;

fn shop(at_most: u32) -> String {
    let source = SHOP.replace("AT_MOST", &at_most.to_string());
    let source = source.replace("MAX_BODY", "1_048_576");
    source.replace("MOST", "100")
}

const LARGE: usize = 20_971_520;

/// Asks for an answer that is too large for the system to keep, and waits until it has
/// begun to arrive. Does not read it.
fn ask_for_large(server: &Server) -> TcpStream {
    let mut stream = server.connect();
    let request = b"GET /large HTTP/1.1\r\nhost: a\r\n\r\n";
    stream.write_all(request).unwrap();
    let mut begun = [0; 12];
    while (1..begun.len()).contains(&stream.peek(&mut begun).unwrap()) {}
    assert_eq!(&begun, b"HTTP/1.1 200");
    stream
}

fn read_large(stream: &TcpStream) {
    let answer = Answers::new(stream).next(false).unwrap();
    assert_eq!(answer.body.len(), LARGE);
    assert!(answer.body.ends_with("90123456789"));
}

#[test]
fn an_error_ends_only_its_request() {
    let server = Server::start("errors", &shop(30_000));
    let mut slow = server.connect();
    slow.write_all(b"GET /sleep/300 HTTP/1.1\r\nhost: a\r\n\r\n")
        .unwrap();
    assert_eq!(get(&server, "/divide/2").body, "5");
    let answer = get(&server, "/divide/0?password=1234");
    assert_eq!((answer.status, answer.body.as_str()), (500, ""));
    assert_eq!(get(&server, "/divide/5").body, "2");
    // Others are not touched by that.
    assert_eq!(Answers::new(&slow).next(false).unwrap().body, "slow");
    let ended = server.stop();
    assert_eq!(ended.out, "answered 4\nthen 0\n");
    let wanted = "[R0002] Stopped: division by zero
  in average (main.cns:20:40)
  in Shop.answer (main.cns:15:70)
  in a task from main (main.cns:34:11)
While answering GET /divide/0. The server goes on\n";
    assert_eq!(ended.err, wanted);
}

/// Those that the service never saw count as well.
#[test]
fn requests_can_wait_too_long() {
    let source = SHOP
        .replace("AT_MOST", "900")
        .replace("MAX_BODY", "1")
        .replace("MOST", "1");
    let server = Server::start("waiting", &source);
    let streams: Vec<TcpStream> = (0..4)
        .map(|_| {
            let mut stream = server.connect();
            let request = b"GET /sleep/600 HTTP/1.1\r\nhost: a\r\n\r\n";
            stream.write_all(request).unwrap();
            stream
        })
        .collect();
    let mut found: Vec<u16> = streams
        .iter()
        .map(|stream| Answers::new(stream).next(false).unwrap().status)
        .collect();
    found.sort();
    assert_eq!(found, [200, 503, 503, 503]);
    assert_eq!(server.stop().out, "answered 4\nthen 0\n");
}

/// The program that has read stderr can be gone.
#[test]
fn nobody_has_to_read_the_errors() {
    let mut server = Server::start("unread", &shop(30_000));
    server.err = Box::new(std::io::empty());
    for _ in 0..3 {
        assert_eq!(get(&server, "/divide/0").status, 500);
    }
    assert_eq!(get(&server, "/divide/5").body, "2");
    assert_eq!(server.stop().out, "answered 4\nthen 0\n");
}

#[test]
fn limits_of_time_and_size() {
    let server = Server::start("limits", &shop(400));
    let answer = |text: &str| {
        let start = Instant::now();
        let stream = server.connect();
        (&stream).write_all(text.as_bytes()).unwrap();
        let mut answers = Answers::new(&stream);
        let status = answers.next(false).unwrap().status;
        // Where it had to refuse something, it does not listen any longer.
        if status != 503 {
            answers.end();
        }
        let time = start.elapsed().as_millis();
        (status, (400..3_000).contains(&time))
    };
    // Nothing is missing, but the service takes too long.
    assert_eq!(
        answer("GET /sleep/5000 HTTP/1.1\r\nhost: a\r\n\r\n"),
        (503, true)
    );
    let (server, answer) = (&server, &answer);
    std::thread::scope(|scope| {
        for text in [
            "GET /fast HTTP/1.1\r\nhost: a\r\n",
            "POST /size HTTP/1.1\r\nhost: a\r\ncontent-length: 5\r\n\r\nabcd",
            "POST /size HTTP/1.1\r\nhost: a\r\ntransfer-encoding: chunked\r\n\r\n4\r\nabcd\r\n",
        ] {
            scope.spawn(move || assert_eq!(answer(text), (408, true), "{text}"));
        }
        scope.spawn(move || {
            // An endless loop is stopped too, and does not keep others waiting.
            let busy = scope.spawn(move || get(server, "/busy").status);
            for _ in 0..50 {
                assert_eq!(get(server, "/fast").body, "fast");
            }
            assert_eq!(busy.join().unwrap(), 503);
        });
    });

    // A client that asks before it sends a body gets an answer at once.
    let post = |size: usize| {
        let stream = server.connect();
        let head = format!(
            "POST /size HTTP/1.1\r\nhost: a\r\ncontent-length: {size}\r\nexpect: 100-continue\r\n\r\n"
        );
        (&stream).write_all(head.as_bytes()).unwrap();
        let mut answers = Answers::new(&stream);
        let first = answers.next(false).unwrap().status;
        if first == 100 {
            (&stream).write_all(&vec![b'x'; size]).unwrap();
            return answers.next(false).unwrap().body;
        }
        first.to_string()
    };
    assert_eq!(post(1_000_000), "1000000");
    assert_eq!(post(2_000_000), "413");

    // Even if it sends all of a large body first, it gets to read why that was no use.
    let mut stream = server.connect();
    let head = "POST /size HTTP/1.1\r\nhost: a\r\ncontent-length: 5000000\r\n\r\n";
    stream.write_all(head.as_bytes()).unwrap();
    let mut answers = Answers::new(&stream);
    for _ in 0..50 {
        stream.write_all(&[b'x'; 100_000]).unwrap();
    }
    assert_eq!(answers.next(false).unwrap().status, 413);
}

/// Who takes a large answer slowly keeps nobody else waiting.
#[test]
fn slow_readers_wait_alone() {
    let server = Server::start("slow", &shop(30_000));
    let slow: Vec<TcpStream> = (0..5).map(|_| ask_for_large(&server)).collect();
    for _ in 0..200 {
        assert_eq!(get(&server, "/fast").body, "fast");
    }
    std::thread::scope(|scope| {
        for stream in &slow {
            scope.spawn(|| read_large(stream));
        }
    });
    // One that goes away does no harm either.
    drop(ask_for_large(&server));
    assert_eq!(get(&server, "/fast").body, "fast");
    let ended = server.stop();
    assert_eq!(ended.out, "answered 207\nthen 0\n");
}

/// If nobody takes the answers, there must be an end to how much is kept for them.
#[test]
fn others_wait_if_there_is_too_much() {
    let server = Server::start("full", &shop(3_000));
    let mut slow: Vec<TcpStream> = (0..13).map(|_| ask_for_large(&server)).collect();
    let mut late = server.connect();
    let request = b"GET /fast HTTP/1.1\r\nhost: a\r\n\r\n";
    late.write_all(request).unwrap();
    let start = Instant::now();
    assert_eq!(Answers::new(&late).next(false).unwrap().status, 503);
    assert!(start.elapsed() > Duration::from_millis(2_000));

    let mut waiting = server.connect();
    waiting.write_all(request).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    read_large(&slow.pop().unwrap());
    let answer = Answers::new(&waiting).next(false).unwrap();
    assert_eq!(answer.body, "fast");
    for stream in &slow {
        read_large(stream);
    }
    // What nobody will ever take does not count.
    let gone: Vec<TcpStream> = (0..13).map(|_| ask_for_large(&server)).collect();
    drop(gone);
    assert_eq!(get(&server, "/fast").body, "fast");
    assert_eq!(server.stop().out, "answered 28\nthen 0\n");
}

/// A program can allow bodies as long as the longest String.
#[test]
fn no_body_is_longer_than_a_string() {
    let source = SHOP
        .replace("AT_MOST", "1_000")
        .replace("MAX_BODY", "1_000_000_000_000")
        .replace("MOST", "100");
    let server = Server::start("longest", &source);
    let ask = |size: usize| {
        let length = format!("content-length: {size}\r\nexpect: 100-continue");
        ask(
            &server,
            &format!("POST /size HTTP/1.1\r\nhost: a\r\n{length}\r\n\r\n"),
        )
        .status
    };
    assert_eq!(ask(64 << 20), 100);
    assert_eq!(ask((64 << 20) + 1), 413);

    // Bodies count before they are there. So a request has to wait until these are refused.
    let start = Instant::now();
    let begun: Vec<TcpStream> = (0..5)
        .map(|_| {
            let mut stream = server.connect();
            let length = format!("content-length: {}\r\nexpect: 100-continue", 64 << 20);
            let head = format!("POST /size HTTP/1.1\r\nhost: a\r\n{length}\r\n\r\n");
            stream.write_all(head.as_bytes()).unwrap();
            assert_eq!(Answers::new(&stream).next(false).unwrap().status, 100);
            stream
        })
        .collect();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(get(&server, "/fast").body, "fast");
    let time = start.elapsed().as_millis();
    assert!((1_000..3_000).contains(&time), "{time}");
    drop(begun);
}

/// Without enough files for all connections, those that are not in use have to go.
#[test]
fn there_can_be_few_files() {
    let server = Server::start_with("files", &shop(30_000), "ulimit -n 60");
    let idle: Vec<TcpStream> = (0..100).map(|_| server.connect()).collect();
    let open = || idle.iter().filter(|stream| is_open(stream)).count();
    // Something could still come from the first ones, so the others have to wait at first.
    std::thread::sleep(Duration::from_millis(500));
    assert!(is_open(&idle[0]));
    for stream in &idle[..30] {
        stream.set_nonblocking(false).unwrap();
        Answers::new(stream).end();
    }
    std::thread::sleep(Duration::from_millis(1_500));
    let most = open();
    assert!((30..60).contains(&most), "{most}");
    // On Linux, one can see that the server uses all that it may.
    if let Ok(files) = std::fs::read_dir(format!("/proc/{}/fd", server.child.id())) {
        assert_eq!(files.count(), 60);
    }
    // Only one has to go for all of these, as they come after each other. If the server is
    // slow, the next one can arrive before it knows that the last one has gone.
    for _ in 0..50 {
        assert_eq!(get(&server, "/fast").body, "fast");
    }
    let left = open();
    assert!((most - 5..most).contains(&left), "{left} of {most}");
    let mut last = &idle[99];
    last.set_nonblocking(false).unwrap();
    last.write_all(b"GET /fast HTTP/1.1\r\nhost: a\r\n\r\n")
        .unwrap();
    assert_eq!(Answers::new(last).next(false).unwrap().body, "fast");

    // If all are in use, others have to wait.
    let request = b"GET /sleep/500 HTTP/1.1\r\nhost: a\r\n\r\n";
    let start = Instant::now();
    let busy = (0..80).map(|_| {
        let mut stream = server.connect();
        stream.write_all(request).unwrap();
        stream
    });
    let busy: Vec<TcpStream> = busy.collect();
    for stream in busy {
        assert_eq!(Answers::new(&stream).next(false).unwrap().body, "slow");
    }
    assert!(
        start.elapsed() > Duration::from_millis(900),
        "{:?}",
        start.elapsed()
    );
    server.stop();
}

/// A program that ends without waiting for its service.
const ENDING: &str = r#"
fn end() {
    scope {
        let server = spawn http.serve(PORT, Shop { large: large() })
        sleep(Duration.milliseconds(1_500))
        server.cancel()
    }
    print("${10 / number(LAST)}")
}

fn large() -> String {
    var large = "0123456789"
    while large.len() < 20_000_000 { large += large }
    return large
}
"#;

#[test]
fn the_end_of_a_program_finishes_its_responses() {
    for (last, code, out) in [("\"1\"", 0, "10\n"), ("\"\"", 3, "")] {
        let source = shop(0).replace("fn main() {", "fn main() { end() }\n\nfn unused() {");
        let source = source + &ENDING.replace("LAST", last);
        let server = Server::start(&format!("end{code}"), &source);
        let mut slow = server.connect();
        slow.write_all(b"GET /sleep/5000 HTTP/1.1\r\nhost: a\r\n\r\n")
            .unwrap();
        let mut begun = server.connect();
        begun.write_all(b"GET /fast").unwrap();
        let large = ask_for_large(&server);
        // These two have no response, and will not get one.
        Answers::new(&slow).end();
        Answers::new(&begun).end();
        read_large(&large);
        let ended = server.end();
        assert_eq!(ended.status.code(), Some(code), "{}", ended.err);
        assert_eq!(ended.out, out);
    }
}

/// Whether the server has not ended a connection on which nothing arrives.
fn is_open(mut stream: &TcpStream) -> bool {
    stream.set_nonblocking(true).unwrap();
    let result = stream.read(&mut [0]);
    result.is_err_and(|error| error.kind() == ErrorKind::WouldBlock)
}

/// How many connections this process and the server can have.
fn most_connections() -> usize {
    let output = Command::new("sh")
        .args(["-c", "ulimit -n"])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    // Some are for files, and for the other tests.
    let most = text.trim().parse().unwrap_or(usize::MAX);
    // In Wine, each request takes longer with every connection that is open.
    let enough = if start::is_for_windows() {
        1_000
    } else {
        10_000
    };
    most.saturating_sub(300).min(enough)
}

#[test]
fn ten_thousand_connections() {
    let most = most_connections();
    let server = Server::start("many", &shop(30_000));
    let idle: Vec<TcpStream> = (0..most - 50).map(|_| server.connect()).collect();
    let (whole, start, end) = (
        "GET /fast HTTP/1.1\r\nhost: a\r\n\r\n",
        "GET /fast HTTP/1.1\r\nhost: ",
        "a\r\n\r\n",
    );
    let send = |first: usize, text: &str| {
        let streams = idle.iter().skip(first).step_by(10);
        streams.for_each(|mut stream| stream.write_all(text.as_bytes()).unwrap());
    };
    let check = |step: usize| {
        for stream in idle.iter().step_by(step) {
            let answer = Answers::new(stream).next(false).unwrap();
            assert_eq!((answer.status, answer.body.as_str()), (200, "fast"));
        }
    };
    // Some have been used before, and some are in the middle of a request.
    send(0, whole);
    check(10);
    send(1, start);
    let start = Instant::now();
    for _ in 0..300 {
        assert_eq!(get(&server, "/fast").body, "fast");
    }
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    // These come first, as a server only waits 10 seconds for a whole request.
    send(1, end);
    (0..10)
        .filter(|first| *first != 1)
        .for_each(|first| send(first, whole));
    check(1);
    if most == 10_000 {
        // Whoever was idle for the longest time has to go if there are too many.
        let more: Vec<TcpStream> = (0..100).map(|_| server.connect()).collect();
        assert_eq!(get(&server, "/fast").body, "fast");
        // Several threads take new connections, and some may not have come to that yet.
        let closed = || idle.iter().filter(|stream| !is_open(stream)).count();
        let end = Instant::now() + Duration::from_secs(5);
        while closed() < 51 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(closed(), 51);
        assert!(more.iter().all(is_open));
    }
    server.stop();
}

#[test]
fn stopping_finishes_what_has_begun() {
    let server = Server::start("stopping", &shop(30_000));
    let idle = server.connect();
    let slow = server.connect();
    (&slow)
        .write_all(b"GET /sleep/600 HTTP/1.1\r\nhost: a\r\n\r\n")
        .unwrap();
    let mut begun = server.connect();
    begun
        .write_all(b"POST /size HTTP/1.1\r\nhost: a\r\ncontent-le")
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    // This one arrives just before the signal.
    let late = server.connect();
    (&late)
        .write_all(b"GET /fast HTTP/1.1\r\nhost: a\r\n\r\n")
        .unwrap();
    server.signal("-INT");

    let closing = |answer: Answer| {
        assert_eq!(answer.header("connection"), Some("close"));
        answer.body
    };
    let mut late = Answers::new(&late);
    assert_eq!(late.next(false).unwrap().body, "fast");
    late.end();
    Answers::new(&idle).end();
    begun.write_all(b"ngth: 3\r\n\r\nab").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(TcpStream::connect(("127.0.0.1", server.port)).is_err());
    begun.write_all(b"c").unwrap();
    assert_eq!(closing(Answers::new(&begun).next(false).unwrap()), "3");
    let mut slow = Answers::new(&slow);
    assert_eq!(closing(slow.next(false).unwrap()), "slow");
    slow.end();

    let ended = server.end();
    assert_eq!(ended.status.code(), Some(0));
    assert_eq!(ended.out, "answered 3\nthen 0\n");
    let hint = "Finishing the last requests. Ctrl-C again ends the program at once\n";
    assert_eq!(ended.err, hint);
}

/// Enough of them for several threads, if the program has them.
#[test]
fn stopping_with_many_connections() {
    let server = Server::start("stopping_many", &shop(30_000));
    let kinds: [&[u8]; 3] = [
        b"",
        b"GET /sleep/600 HTTP/1.1\r\nhost: a\r\n\r\n",
        b"POST /size HTTP/1.1\r\nhost: a\r\ncontent-le",
    ];
    let mut clients: Vec<TcpStream> = (0..90).map(|_| server.connect()).collect();
    for (i, client) in clients.iter_mut().enumerate() {
        client.write_all(kinds[i % 3]).unwrap();
    }
    std::thread::sleep(Duration::from_millis(200));
    server.signal("-TERM");
    let of_kind = |kind: usize| clients.iter().skip(kind).step_by(3);
    of_kind(0).for_each(|client| Answers::new(client).end());
    for mut begun in of_kind(2) {
        begun.write_all(b"ngth: 3\r\n\r\nabc").unwrap();
    }
    for (kind, wanted) in [(2, "3"), (1, "slow")] {
        for client in of_kind(kind) {
            let mut answers = Answers::new(client);
            let answer = answers.next(false).unwrap();
            assert_eq!(answer.header("connection"), Some("close"));
            assert_eq!(answer.body, wanted);
            answers.end();
        }
    }
    let ended = server.end();
    assert_eq!(ended.status.code(), Some(0));
    assert_eq!(ended.out, "answered 60\nthen 0\n");
    let hint = "Finishing the last requests. Ctrl-C again ends the program at once\n";
    assert_eq!(ended.err, hint);
}

/// Even if the server had no time to look at it.
#[test]
fn what_arrived_before_the_signal_is_answered() {
    let server = Server::start("before", &shop(30_000));
    let known = server.connect();
    assert_eq!(get(&server, "/fast").body, "fast");
    server.signal("-STOP");
    let new = server.connect();
    for mut stream in [&known, &new] {
        stream
            .write_all(b"GET /fast HTTP/1.1\r\nhost: a\r\n\r\n")
            .unwrap();
    }
    server.signal("-TERM");
    server.signal("-CONT");
    for stream in [&known, &new] {
        let mut answers = Answers::new(stream);
        assert_eq!(answers.next(false).unwrap().body, "fast");
        answers.end();
    }
    assert_eq!(server.end().out, "answered 3\nthen 0\n");
}

/// Also if this is just when the program begins to listen. That is a matter of microseconds, so
/// this tries it often, with several programs at once.
#[test]
fn a_signal_right_after_the_start_is_noticed() {
    // The shell sends it faster than another program would.
    let command = r#"exec 3>&1
        { "$0" "$@" 2>&1 >&3 & echo $!; wait $!; echo "ended $?"; } |
        { read id; read line; kill -TERM $id; cat; }"#;
    let command = &command.replace("-TERM", asks_to_stop());
    let try_often = |thread: usize| {
        let port = free_port().to_string();
        let source = shop(30_000).replace("PORT", &port);
        let dir = folder(&format!("at_once_{thread}"), &source);
        let program = start::cns(&dir, &["run", "main.cns"]);
        for _ in 0..25 {
            let mut shell = Command::new("sh");
            shell.args(["-c", command]).arg(program.get_program());
            let shell = shell.args(program.get_args()).current_dir(&dir);
            let output = shell.output().unwrap();
            let out = String::from_utf8(output.stdout).unwrap();
            let mut lines: Vec<&str> = out.lines().collect();
            lines.sort_unstable();
            assert_eq!(lines, ["answered 0", "ended 0", "then 0"]);
        }
    };
    std::thread::scope(|scope| {
        for thread in 0..8 {
            scope.spawn(move || try_often(thread));
        }
    });
}

/// Nobody can send a request any more, so this would take forever.
#[test]
fn a_program_can_be_stuck_after_stopping() {
    let source = shop(30_000).replace(
        "    match http.serve_with(settings, shop) {\n        Ok(count) => print(\"then",
        "    let nothing: Channel<Int> = Channel.new(1)\n    let _ = nothing.receive()\n
    match http.serve_with(settings, shop) {\n        Ok(count) => print(\"then",
    );
    let server = Server::start("stuck", &source);
    server.signal("-TERM");
    let ended = server.end();
    assert_eq!(ended.status.code(), Some(3));
    assert_eq!(ended.out, "answered 0\n");
    let why = "[R0017] Stopped: every task is waiting, and nothing can wake one\n  in main (";
    assert!(ended.err.starts_with(why), "{}", ended.err);
    assert_eq!(ended.err.lines().count(), 2, "{}", ended.err);
}

#[test]
fn a_request_that_does_not_end_cannot_stop_the_end() {
    let server = Server::start("unfinished", &shop(30_000));
    let mut begun = server.connect();
    begun.write_all(b"GET /fast HTT").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    server.signal("-TERM");
    let mut answers = Answers::new(&begun);
    assert_eq!(answers.next(false).unwrap().status, 408);
    answers.end();
    let time = start.elapsed();
    assert!((4_900..8_000).contains(&time.as_millis()), "{time:?}");
    assert_eq!(server.end().out, "answered 0\nthen 0\n");
}

#[test]
fn a_second_signal_ends_the_program_at_once() {
    for (name, number) in [("-INT", 2), ("-TERM", 15)] {
        let mut server = Server::start(name, &shop(30_000));
        let mut busy = server.connect();
        busy.write_all(b"GET /busy HTTP/1.1\r\nhost: a\r\n\r\n")
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        server.signal(name);
        let mut line = String::new();
        server.err.read_line(&mut line).unwrap();
        assert!(line.starts_with("Finishing"), "{line}");
        let start = Instant::now();
        server.signal(name);
        let ended = server.end();
        // It has not waited for the answer.
        assert_eq!(ended.out, "");
        match start::is_for_windows() {
            // The last byte of what Windows has for that. No more arrives here. If the computer is busy, Wine sometimes loses
            // it, also from a program in C that only starts some threads and ends.
            true => assert!(matches!(ended.status.code(), Some(0x3a | 0))),
            false => assert_eq!(ended.status.signal(), Some(number)),
        }
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}

/// A file of the project in `examples`.
fn example(name: &str) -> String {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/stock/src");
    std::fs::read_to_string(example.join(name)).unwrap()
}

/// A folder with the shop of the example, without a database from an earlier test.
fn example_folder(name: &str, shop: &str) -> PathBuf {
    let dir = folder(name, "");
    for file in ["shop.db", "shop.db-wal", "shop.db-shm"] {
        let _ = std::fs::remove_file(dir.join(file));
    }
    std::fs::write(dir.join("shop.cns"), shop).unwrap();
    dir
}

/// The project in `examples`, with another port.
#[test]
fn the_example_works() {
    let main = example("main.cns").replace("8080", "PORT");
    let dir = example_folder("example", &example("shop.cns"));
    let server = Server::start("example", &main);
    assert_eq!(get(&server, "/stock/tea").body, "10");
    let customer = folder("customer", &example("customer.cns"));
    let buying = example("buying.cns").replace("8080", &server.port.to_string());
    std::fs::write(customer.join("buying.cns"), buying).unwrap();
    std::fs::write(customer.join("shop.cns"), example("shop.cns")).unwrap();
    let mut customer = start::cns(&customer, &["run", "main.cns"]);
    let output = customer.output().unwrap();
    let out = String::from_utf8(output.stdout).unwrap();
    let wanted = "ordered\nordered\nnot ordered, there is not enough left\n";
    assert_eq!(out, wanted);
    assert_eq!(get(&server, "/stock/tea").body, "2");
    assert_eq!(server.stop().out, "answered 5 requests\n");

    // Everything is in this one file, and still there the next time.
    assert!(dir.join("shop.db").exists());
    assert!(!dir.join("shop.db-wal").exists() && !dir.join("shop.db-shm").exists());
    let server = Server::start("example", &main);
    assert_eq!(get(&server, "/stock/tea").body, "2");
    assert_eq!(server.stop().out, "answered 1 requests\n");
}

/// Sends an order, and gives the status. Without an answer, nobody knows what came of it.
fn order(port: u16, id: &str, item: &str, count: i64) -> std::io::Result<u16> {
    let body = format!(r#"{{"id": "{id}", "item": "{item}", "count": {count}}}"#);
    let length = body.len();
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    // Nothing here takes that long, unless it hangs. If a program is killed while a connection arrives, Wine keeps that open.
    let is_wine = start::is_for_windows();
    let most = if is_wine { 1 } else { 20 };
    stream.set_read_timeout(Some(Duration::from_secs(most)))?;
    write!(
        stream,
        "POST /orders HTTP/1.1\r\nhost: a\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n{body}"
    )?;
    let mut answer = String::new();
    match stream.read_to_string(&mut answer) {
        Err(error) if error.kind() == ErrorKind::WouldBlock && !is_wine => {
            panic!("no answer for {id}")
        }
        result => result?,
    };
    let status = answer.strip_prefix("HTTP/1.1 ").and_then(|it| it.get(..3));
    match status {
        Some(status) if answer.contains("\r\n\r\n") => Ok(status.parse().unwrap()),
        _ => Err(ErrorKind::UnexpectedEof.into()),
    }
}

/// The example is killed again and again while customers order. They try again until they have
/// an answer. In the end, every answer has to be true, and nothing is there twice.
#[test]
fn the_example_loses_no_order() {
    const TEA: i64 = 1_000_000;
    let main = example("main.cns").replace("8080", "PORT");
    // There is always enough tea, and soon no green tea.
    let shop = example("shop.cns");
    let large = shop.replace("('tea', 10)", &format!("('tea', {TEA})"));
    assert_ne!(shop, large);
    let dir = example_folder("killed", &large);

    let port = AtomicU16::new(0);
    let is_over = AtomicBool::new(false);
    // Orders without an answer, and all others with their status.
    let interrupted = AtomicUsize::new(0);
    let answers: Mutex<BTreeMap<String, (String, i64, u16)>> = Mutex::default();
    let customer = |me: usize| {
        let mut random = Random::new(me);
        for i in 0.. {
            if is_over.load(Ordering::SeqCst) {
                return;
            }
            let id = format!("{me}-{i}");
            let item = ["tea", "green tea"][random.below(2)];
            let count = 1 + random.below(3) as i64;
            // Nothing here takes that long, unless something has failed.
            let end = Instant::now() + Duration::from_secs(60);
            let status = loop {
                assert!(Instant::now() < end, "no answer for {id}");
                match order(port.load(Ordering::SeqCst), &id, item, count) {
                    Ok(status) => break status,
                    // Nobody is there until the next start.
                    Err(error) if error.kind() == ErrorKind::ConnectionRefused => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => {
                        interrupted.fetch_add(1, Ordering::SeqCst);
                    }
                }
            };
            let answer = (item.to_string(), count, status);
            answers.lock().unwrap().insert(id, answer);
        }
    };
    let ended = std::thread::scope(|scope| {
        let mut random = Random::new(100);
        let mut server = Server::start("killed", &main);
        port.store(server.port, Ordering::SeqCst);
        let customers: Vec<_> = (0..8).map(|me| scope.spawn(move || customer(me))).collect();
        let mut kills = 0;
        while kills < 20 || interrupted.load(Ordering::SeqCst) < 50 {
            // At any moment, which is not always right after an answer.
            let enough = answers.lock().unwrap().len() + random.below(30);
            while answers.lock().unwrap().len() <= enough {
                assert!(!customers.iter().any(|customer| customer.is_finished()));
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_micros(random.below(5_000) as u64));
            drop(server);
            kills += 1;
            server = Server::start("killed", &main);
            port.store(server.port, Ordering::SeqCst);
        }
        is_over.store(true, Ordering::SeqCst);
        for customer in customers {
            customer.join().unwrap();
        }
        server.stop()
    });
    // Problems with the database would be here too.
    assert_eq!(ended.out.lines().count(), 1, "{}", ended.out);

    let db = rusqlite::Connection::open(dir.join("shop.db")).unwrap();
    let mut orders = db
        .prepare("select id, item, count, case is_sold when 1 then 201 else 409 end from orders")
        .unwrap();
    let orders = orders.query_map((), |row| {
        Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
    });
    let orders: Vec<(String, (String, i64, u16))> = orders.unwrap().map(Result::unwrap).collect();
    let answers = answers.into_inner().unwrap();
    assert_eq!(orders.len(), answers.len());
    assert_eq!(BTreeMap::from_iter(orders), answers);
    for (item, start) in [("tea", TEA), ("green tea", 3)] {
        let sold = answers.values().filter(|it| it.0 == item && it.2 == 201);
        let sold: i64 = sold.map(|it| it.1).sum();
        let query = "select count from items where name = ?";
        let left: i64 = db.query_row(query, [item], |row| row.get(0)).unwrap();
        assert_eq!(left, start - sold, "{item}");
    }
    assert!(answers.values().any(|it| it.2 == 201) && answers.values().any(|it| it.2 == 409));
}

/// An IPv6 address has brackets in a URL, and in `host` as well.
#[test]
fn a_server_can_have_another_address() {
    if TcpListener::bind("[::1]:0").is_err() {
        return;
    }
    let source = shop(30_000).replace(
        "settings.max_requests",
        "settings.host = \"[::1]\"\n    settings.max_requests",
    );
    let server = Server::start("address", &source);
    let mut stream = TcpStream::connect(("::1", server.port)).unwrap();
    stream
        .write_all(b"GET /fast HTTP/1.1\r\nhost: a\r\n\r\n")
        .unwrap();
    assert_eq!(Answers::new(&stream).next(false).unwrap().body, "fast");
    server.stop();
}

/// Who does not take the last answer cannot keep the program from ending.
#[test]
fn a_client_that_does_not_read_cannot_stop_the_end() {
    let server = Server::start("not_read", &shop(30_000));
    let _large = ask_for_large(&server);
    let start = Instant::now();
    assert_eq!(server.stop().out, "answered 1\nthen 0\n");
    let time = start.elapsed();
    assert!((4_900..12_000).contains(&time.as_millis()), "{time:?}");
}

#[test]
fn why_a_server_cannot_start() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let run = |host: &str, port: u16| {
        let source = format!(
            "import std/http
            struct None: http.Service {{
                nothing: Int
                fn answer(self, request: http.Request) -> http.Response {{ return http.Response.new(204) }}
            }}
            fn main() {{
                var settings = http.Settings.new({port})
                settings.host = \"{host}\"
                match http.serve_with(settings, None {{ nothing: 0 }}) {{
                    Ok(_) => print(\"?\")
                    Err(why) => print(why)
                }}
            }}"
        );
        let dir = folder("start", &source);
        let output = start::cns(&dir, &["run", "main.cns"]).output().unwrap();
        assert_eq!(output.status.code(), Some(0));
        let out = String::from_utf8(output.stdout).unwrap();
        out.trim_end().to_string()
    };
    assert_eq!(run("127.0.0.1", port), format!("port {port} is in use"));
    assert_eq!(
        run("[::1]x", port).split(',').next(),
        Some("cannot listen at [::1]x")
    );
    // Kept free for examples in documents.
    assert_eq!(run("192.0.2.1", port), "`192.0.2.1` is not this computer");
    let unknown = run("a..b", port);
    let wanted = format!("cannot listen at a..b, port {port}: ");
    assert!(unknown.starts_with(&wanted), "{unknown}");
}
