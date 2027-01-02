//! Sends requests to servers of all kinds over the network of this computer.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use cns_vm::Response;
use socket2::{Domain, SockRef, Socket, Type};

#[allow(dead_code)]
#[path = "common/certificates.rs"]
mod certificates;

// Only what a server needs is used of these two.
#[allow(dead_code)]
#[path = "common/requests.rs"]
mod requests;
#[allow(dead_code)]
#[path = "common/start.rs"]
mod start;

use certificates::{Certificate, Contents, GOOD, SIGNS, secure, server};
use cns_system::http1::{Answers, Message, Reader, Step, Wrong};
use requests::{Random, answer, broken, is_no_text, pieces, shown, written_answer};

/// What all programs here have.
const FUNCTIONS: &str = r#"import std/http

fn text(json: Json) -> String {
    return match json { String(text) => text, _ => "?" }
}

fn list(json: Json) -> List<Json> {
    return match json { Array(list) => copy(list), _ => [] }
}

fn show(result: Result<http.Response, http.Error>) -> String {
    return match result {
        Ok(response) => shown(response)
        Err(error) => match error {
            NotSent(why) => "NotSent: ${why}"
            NoAnswer(why) => "NoAnswer: ${why}"
            BadAnswer(why) => "BadAnswer: ${why}"
        }
    }
}

fn shown(response: http.Response) -> String {
    var line = "${response.status} "
    for header in response.headers { line += "${header.name}: ${header.value} | " }
    if response.body != "" || response.bytes().len() == 0 { return to_string(Json.String(line + response.body)) }
    var numbers = "bytes"
    for byte in response.bytes() { numbers += " ${byte}" }
    return to_string(Json.String(line + numbers))
}

fn post(url: String) -> String {
    return show(http.post(url, Json.Null))
}

fn get(url: String) -> String {
    return show(http.get(url))
}

fn get_within(url: String, milliseconds: Int) -> String {
    return show(http.send(http.Request.new("GET", url), Duration.milliseconds(milliseconds)))
}
"#;

/// Sends the requests in a file, one after the other, and says what came of each.
const SEND: &str = r#"
fn main() {
    let file = match File.read("requests.json") { Ok(file) => file, Err(error) => "${error}" }
    let requests = match file.parse_json() { Ok(json) => json, Err(_) => Json.Null }
    for request in list(requests) {
        let parts = list(request)
        var next = http.Request.new(text(parts[0]), text(parts[1]))
        next.body = text(parts[2])
        print(show(http.send(next, Duration.seconds(10))))
    }
}
"#;

/// A folder with a program that has these functions.
fn folder(name: &str, main: &str) -> PathBuf {
    let dir = start::place().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.cns"), format!("{FUNCTIONS}{main}")).unwrap();
    dir
}

/// Runs a program, which trusts whom `ca.pem` in its folder says. `before` is a command for
/// the shell, and `options` are for `cns run`.
fn run_with(dir: &Path, before: &str, options: &[&str]) -> String {
    let program = start::cns(dir, &[&["run"], options, &["main.cns"]].concat());
    let output = Command::new("sh")
        .args(["-c", &format!("{before}\nexec \"$0\" \"$@\"")])
        .arg(program.get_program())
        .args(program.get_args())
        .env("SSL_CERT_FILE", dir.join("ca.pem"))
        .env_remove("SSL_CERT_DIR")
        .current_dir(dir)
        .output()
        .unwrap();
    let err = String::from_utf8(output.stderr).unwrap();
    assert_eq!((output.status.code(), err.as_str()), (Some(0), ""));
    String::from_utf8(output.stdout).unwrap()
}

pub fn run(name: &str, main: &str) -> Vec<String> {
    lines(&run_with(&folder(name, main), "", &[]))
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

fn json(text: &str) -> String {
    let chars = text.chars().map(|c| match c {
        '"' | '\\' => format!("\\{c}"),
        '\n' => "\\n".to_string(),
        '\r' => "\\r".to_string(),
        '\t' => "\\t".to_string(),
        c if (c as u32) < 32 => format!("\\u{:04x}", c as u32),
        c => c.to_string(),
    });
    format!("\"{}\"", chars.collect::<String>())
}

/// Sends requests with a method, a URL and a body, and gives a line for each.
fn send(name: &str, trusted: &str, requests: &[(&str, String, &str)]) -> Vec<String> {
    lines(&run_with(&sender(name, trusted, requests), "", &[]))
}

/// A folder with the program that does this.
fn sender(name: &str, trusted: &str, requests: &[(&str, String, &str)]) -> PathBuf {
    let dir = folder(name, SEND);
    let requests = requests
        .iter()
        .map(|(method, url, body)| format!("[{}, {}, {}]", json(method), json(url), json(body)));
    let requests = requests.collect::<Vec<_>>().join(",\n");
    std::fs::write(dir.join("requests.json"), format!("[{requests}]")).unwrap();
    std::fs::write(dir.join("ca.pem"), trusted).unwrap();
    dir
}

/// The line for a response.
fn line(response: &Response) -> String {
    let headers = response.headers.iter();
    let headers = headers.map(|(name, value)| format!("{name}: {value} | "));
    let headers = headers.collect::<String>();
    json(&format!(
        "{} {headers}{}",
        response.status,
        shown(&response.body)
    ))
}

fn ok(body: &str) -> String {
    json(&format!("200 {body}"))
}

/// Listens on a port of this computer. A thread gets each connection, with its number.
fn listen(on_each: impl Fn(usize, TcpStream) + Send + Sync + 'static) -> u16 {
    listen_at("127.0.0.1", on_each)
}

fn listen_at(host: &str, on_each: impl Fn(usize, TcpStream) + Send + Sync + 'static) -> u16 {
    let listener = TcpListener::bind((host, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let on_each = Arc::new(on_each);
    // They end with the tests.
    std::thread::spawn(move || {
        for (number, stream) in listener.incoming().enumerate() {
            let (on_each, stream) = (on_each.clone(), stream.unwrap());
            stream.set_nodelay(true).unwrap();
            std::thread::spawn(move || on_each(number, stream));
        }
    });
    port
}

/// A port that nobody uses. They are below those that the system gives to all others here, so it stays free.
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

/// Reads one request. Nothing if there is none.
fn read_request(stream: &mut impl Read, reader: &mut Reader) -> Option<Message> {
    let mut buffer = [0; 50_000];
    loop {
        match reader.step() {
            Step::Request(message) => return Some(*message),
            Step::Refuse(status) => panic!("this is no request: {status}"),
            Step::More => {}
        }
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return None,
            Ok(size) => reader.feed(&buffer[..size]),
        }
    }
}

/// The bytes of a response with this body.
fn whole(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Answers all requests on a connection with what `answer` says.
fn serve(mut stream: impl Read + Write, answer: impl Fn(&Message) -> String) {
    let mut reader = Reader::new(usize::MAX);
    while let Some(message) = read_request(&mut stream, &mut reader) {
        if stream.write_all(&whole(&answer(&message))).is_err() {
            return;
        }
    }
}

/// Ends a connection so that the other side gets an error.
fn reset(stream: TcpStream) {
    SockRef::from(&stream)
        .set_linger(Some(Duration::ZERO))
        .unwrap();
}

/// A port where connections never come about, as nobody accepts those before them.
fn full_port(domain: Domain, host: &str) -> (Socket, Vec<Socket>, u16) {
    let listener = Socket::new(domain, Type::STREAM, None).unwrap();
    let address = std::net::SocketAddr::new(host.parse().unwrap(), 0);
    listener.bind(&address.into()).unwrap();
    listener.listen(0).unwrap();
    let address = listener.local_addr().unwrap();
    let others = (0..4).map(|_| {
        let socket = Socket::new(domain, Type::STREAM, None).unwrap();
        socket.set_nonblocking(true).unwrap();
        let _ = socket.connect(&address);
        socket
    });
    let others = others.collect();
    std::thread::sleep(Duration::from_millis(50));
    let port = address.as_socket().unwrap().port();
    (listener, others, port)
}

const THREADS: usize = 8;

/// Runs `test` for several numbers at the same time.
fn together(test: impl Fn(usize) + Sync) {
    std::thread::scope(|scope| {
        for number in 0..THREADS {
            let test = &test;
            scope.spawn(move || test(number));
        }
    });
}

/// Whether the answer to a request with this number has mistakes in it. After it, the
/// server ends the connection without a warning.
fn is_broken(number: usize) -> bool {
    number % 4 == 1
}

fn method(number: usize) -> &'static str {
    match Random::new(number + 1_000_000).below(10) {
        0 => "HEAD",
        // Nobody could tell what became of these.
        1..5 if number == 0 || !is_broken(number - 1) => "POST",
        _ => "GET",
    }
}

/// The bytes of an answer, whether the connection ends after it, and what the program gets.
fn numbered(number: usize) -> (Vec<u8>, bool, String) {
    let mut random = Random::new(number);
    let only_head = method(number) == "HEAD";
    let mut response = answer(&mut random);
    if only_head {
        response.body.clear();
    }
    let written = written_answer(&response, only_head, &mut random);
    if !is_broken(number) {
        let is_long = response
            .headers
            .iter()
            .any(|(_, value)| value.len() > 65_536);
        let wanted = match is_long {
            true => "BadAnswer: the answer has more than 64 KiB before the body".to_string(),
            false if is_no_text(&response.headers, &response.body) => {
                "BadAnswer: the body of the answer is not UTF-8".to_string()
            }
            false => line(&response),
        };
        return (written.bytes, written.close, wanted);
    }
    let mut bytes = broken(written.bytes, &mut random);
    // The reader has tests of its own.
    let mut answers = Answers::new(only_head, 64 << 20);
    answers.feed(&bytes);
    let found = answers.next(false);
    let found = found.and_then(|found| found.map_or_else(|| answers.next(true), |f| Ok(Some(f))));
    let wanted = match found {
        Ok(Some(answer)) => {
            // If the rest came late, it could look like the answer to the next request.
            bytes.truncate(bytes.len() - answers.size());
            line(&answer.response)
        }
        Ok(None) => "NoAnswer: the connection ended".to_string(),
        Err(Wrong::Form) => "BadAnswer: the answer is not valid HTTP/1.1".to_string(),
        Err(Wrong::NoText) => "BadAnswer: the body of the answer is not UTF-8".to_string(),
        Err(Wrong::BodyTooLarge) => "BadAnswer: the answer has more than 64 MiB".to_string(),
        Err(Wrong::HeadTooLarge) => {
            "BadAnswer: the answer has more than 64 KiB before the body".to_string()
        }
    };
    (bytes, true, wanted)
}

#[test]
fn answers_arrive_however_they_are_written() {
    const EACH: usize = 600;
    let connections = Arc::new(AtomicUsize::new(0));
    let count = connections.clone();
    let port = listen(move |_, mut stream| {
        count.fetch_add(1, Ordering::Relaxed);
        let mut reader = Reader::new(1_000);
        while let Some(message) = read_request(&mut stream, &mut reader) {
            let number: usize = message.request.url[1..].parse().unwrap();
            let (bytes, close, _) = numbered(number);
            let mut random = Random::new(number + 1);
            for piece in pieces(&bytes, &mut random) {
                if random.percent(2) {
                    std::thread::sleep(Duration::from_micros(random.next() % 1_000));
                }
                // The program may have seen enough.
                if stream.write_all(piece).is_err() {
                    return;
                }
            }
            if close {
                return;
            }
        }
    });
    together(|batch| {
        let numbers = batch * EACH..(batch + 1) * EACH;
        let requests = numbers.clone().map(|number| {
            let method = method(number);
            let body = if method == "POST" { "body" } else { "" };
            (method, format!("http://localhost:{port}/{number}"), body)
        });
        let requests: Vec<_> = requests.collect();
        let found = send(&format!("random{batch}"), "", &requests);
        assert_eq!(found.len(), EACH);
        for (number, found) in numbers.zip(found) {
            let (bytes, _, wanted) = numbered(number);
            let is_right = match wanted.starts_with("NoAnswer") {
                true => found.starts_with(&wanted),
                false => found == wanted,
            };
            let bytes = bytes.escape_ascii();
            assert!(is_right, "{number}\n{found}\n{wanted}\n{bytes}");
        }
    });
    // About half of them can use the connection of the one before.
    let connections = connections.load(Ordering::Relaxed);
    assert!(connections < THREADS * EACH * 7 / 10, "{connections}");
}

/// The other side can go away after any byte. Then the program must not believe that it
/// has seen nothing, unless that is true.
#[test]
fn connections_can_break_at_any_time() {
    const ANSWER: &[u8] = b"HTTP/1.1 200 OK\r\nx-a: b\r\ncontent-length: 3\r\n\r\nabc";
    for is_reset in [false, true] {
        let port = listen(move |number, mut stream| {
            let mut request = Vec::new();
            // First, less and less of the request is missing, and then of the answer.
            let mut left = number;
            while left > 0 && !request.ends_with(b"body") {
                let mut byte = [0];
                assert_eq!(stream.read(&mut byte).unwrap(), 1);
                request.push(byte[0]);
                left -= 1;
            }
            let _ = stream.write_all(&ANSWER[..left.min(ANSWER.len())]);
            match is_reset {
                true if left < ANSWER.len() => reset(stream),
                _ => drop(stream),
            }
        });
        let url = format!("http://127.0.0.1:{port}/");
        let head =
            format!("POST / HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-length: 4\r\n\r\n");
        let all = head.len() + "body".len() + ANSWER.len();
        let requests = vec![("POST", url, "body"); all + 1];
        let lines = send(&format!("breaks{is_reset}"), "", &requests);
        assert_eq!(lines.len(), all + 1);
        for (number, line) in lines.iter().enumerate() {
            let is_right = match number {
                0 => line.starts_with("NotSent: ") || line.starts_with("NoAnswer: "),
                _ if number == all => *line == json("200 x-a: b | abc"),
                _ => line.starts_with("NoAnswer: the connection "),
            };
            assert!(is_right, "{number} of {all}: {line}");
        }
    }
}

/// The same with TLS, where much happens before the request goes out.
#[test]
fn secure_connections_can_break_at_any_time() {
    // So long that many cuts are in the middle of it.
    const BODY: &str = "one answer, two answers, three answers, four answers, five answers, \
        six answers, seven answers, eight answers, nine answers, ten answers";
    let ca = Certificate::new("ca", &SIGNS, None);
    let own = Certificate::new("own", &GOOD, Some(&ca));
    let (all, old) = (rustls::ALL_VERSIONS, [&rustls::version::TLS12]);
    // Usually, a connection can build on the one before, and has a shorter start. Then a cut
    // that was in the answer comes after it the next time.
    let without_past = |versions| {
        let mut config = Arc::unwrap_or_clone(server(&[&own], versions));
        config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        config.send_tls13_tickets = 0;
        Arc::new(config)
    };
    let configs = [
        server(&[&own], all),
        server(&[&own], &old),
        without_past(all),
        without_past(&old),
    ];
    let totals = Mutex::new([0; 4]);
    together(|batch| {
        // How many bytes of the requests the server has seen.
        let seen: Arc<Mutex<Vec<usize>>> = Arc::default();
        let config = &configs[batch / 4 * 2 + usize::from(batch % 4 == 3)];
        let (seen_there, config) = (seen.clone(), config.clone());
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_port = target.local_addr().unwrap().port();
        // One after the other, so the numbers fit.
        std::thread::spawn(move || {
            for stream in target.incoming() {
                let stream = stream.unwrap();
                stream.set_nodelay(true).unwrap();
                let mut stream = secure(stream, &config);
                let mut request = Vec::new();
                let mut buffer = [0; 1_000];
                while let Ok(size @ 1..) = stream.read(&mut buffer) {
                    request.extend(&buffer[..size]);
                    if request.ends_with(b"body") {
                        let head = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length";
                        let answer = format!("{head}: {}\r\n\r\n{BODY}", BODY.len());
                        let _ = stream.write_all(answer.as_bytes());
                        break;
                    }
                }
                seen_there.lock().unwrap().push(request.len());
            }
        });
        // Between the two sides, somebody cuts the connection after some bytes in one
        // direction.
        let is_answer = batch % 2 == 1;
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let seen = seen.clone();
            std::thread::spawn(move || {
                for (number, client) in listener.incoming().enumerate() {
                    let client = client.unwrap();
                    let server = TcpStream::connect(("127.0.0.1", target_port)).unwrap();
                    for stream in [&client, &server] {
                        stream.set_nodelay(true).unwrap();
                    }
                    let most = batch / 2 + number * (THREADS / 2);
                    let copy = |from: &TcpStream, to: &TcpStream, mut left: usize| {
                        let mut buffer = [0; 1_000];
                        let (mut from_there, mut to_there) = (from, to);
                        while left > 0 {
                            let most = left.min(buffer.len());
                            let Ok(size @ 1..) = from_there.read(&mut buffer[..most]) else {
                                break;
                            };
                            left -= size;
                            if to_there.write_all(&buffer[..size]).is_err() {
                                break;
                            }
                        }
                        // The end of one direction is the end of both.
                        for stream in [from, to] {
                            let _ = stream.shutdown(Shutdown::Both);
                        }
                    };
                    let (up, down) = match is_answer {
                        true => (usize::MAX, most),
                        false => (most, usize::MAX),
                    };
                    std::thread::scope(|scope| {
                        scope.spawn(|| copy(&client, &server, up));
                        copy(&server, &client, down);
                    });
                    while seen.lock().unwrap().len() <= number {
                        std::thread::sleep(Duration::from_micros(50));
                    }
                }
            });
            port
        };
        const EACH: usize = 1_000;
        let requests = vec![("POST", format!("https://localhost:{port}/"), "body"); EACH];
        let lines = send(&format!("secure_breaks{batch}"), &ca.text(), &requests);
        let seen = seen.lock().unwrap();
        assert_eq!((lines.len(), seen.len()), (EACH, EACH));
        let mut counts = [0; 4];
        for (number, (line, &seen)) in lines.iter().zip(&*seen).enumerate() {
            let kind = match line.split(':').next().unwrap() {
                "NotSent" => 0,
                "NoAnswer" if seen == 0 => 1,
                "NoAnswer" => 2,
                _ => 3,
            };
            assert!(
                kind != 0 || seen == 0,
                "{number}: {line}, but {seen} bytes were seen"
            );
            assert!(kind != 3 || *line == ok(BODY), "{number}: {line}");
            counts[kind] += 1;
        }
        // It is only uncertain while the request is on its way.
        let few = 2 + 200 / (THREADS / 2);
        assert!(counts[1] <= few, "{batch}: {counts:?}");
        let mut totals = totals.lock().unwrap();
        for (total, count) in totals.iter_mut().zip(counts) {
            *total += count;
        }
    });
    let totals = totals.into_inner().unwrap();
    assert!(totals.iter().all(|&total| total > 50), "{totals:?}");
}

#[test]
fn only_who_has_the_right_certificate_gets_a_request() {
    let ca = Certificate::new("ca", &SIGNS, None);
    let between = Certificate::new("between", &SIGNS, Some(&ca));
    // Somebody else with the same name.
    let false_ca = Certificate::new("ca", &SIGNS, None);
    let other_ca = Certificate::new("other", &SIGNS, None);
    let signed = |contents: &Contents| Certificate::new("own", contents, Some(&ca));
    let with_hosts = |hosts| signed(&Contents { hosts, ..GOOD });
    let with_years = |years| signed(&Contents { years, ..GOOD });
    let good = signed(&GOOD);

    let seen = Arc::new(AtomicUsize::new(0));
    let start = |chain: &[&Certificate], versions| {
        let (config, seen) = (server(chain, versions), seen.clone());
        listen(move |_, stream| {
            serve(secure(stream, &config), |_| {
                seen.fetch_add(1, Ordering::Relaxed);
                "secret".to_string()
            });
        })
    };
    let (all, old) = (rustls::ALL_VERSIONS, [&rustls::version::TLS12]);
    let port = start(&[&good], all);
    let through = Certificate::new("own", &GOOD, Some(&between));
    let fine = [
        ("localhost", port),
        ("LocalHost", port),
        ("127.0.0.1", port),
        ("localhost", start(&[&good], &old)),
        ("localhost", start(&[&good, &ca], all)),
        ("localhost", start(&[&through, &between], all)),
    ];
    let expired = "its certificate has expired";
    let early = "its certificate is not valid yet";
    let name = "its certificate is for another name";
    let nobody = "its certificate comes from nobody whom this system trusts";
    let signature = "its certificate has a false signature";
    let wrong = [
        ("localhost", with_years((2020, 2021)), expired),
        ("localhost", with_years((2048, 2049)), early),
        ("localhost", with_hosts(&["example.com", "127.0.0.1"]), name),
        ("127.0.0.1", with_hosts(&["localhost"]), name),
        (
            "localhost",
            with_hosts(&["*.localhost", "localhos", "a.localhost"]),
            name,
        ),
        (
            "localhost",
            Certificate::new("own", &GOOD, Some(&other_ca)),
            nobody,
        ),
        (
            "localhost",
            Certificate::new("own", &GOOD, Some(&false_ca)),
            signature,
        ),
        // Not all of those who have signed it are there.
        (
            "localhost",
            Certificate::new("own", &GOOD, Some(&between)),
            nobody,
        ),
        ("localhost", Certificate::new("own", &GOOD, None), nobody),
        // Who has a certificate cannot sign others with it.
        (
            "localhost",
            Certificate::new("own", &GOOD, Some(&good)),
            nobody,
        ),
    ];
    let plain = listen(|_, mut stream| {
        // It sees the start of a secure connection.
        assert!(stream.read(&mut [0; 10_000]).unwrap() > 0);
        let _ = stream.write_all(b"HTTP/1.1 400 \r\ncontent-length: 0\r\n\r\n");
    });
    let mut requests = Vec::new();
    let mut wanted = Vec::new();
    for (host, port) in fine {
        requests.push(("GET", format!("https://{host}:{port}/"), ""));
        wanted.push(ok("secret"));
    }
    for (host, certificate, why) in &wrong {
        let port = start(&[certificate], all);
        requests.push(("GET", format!("https://{host}:{port}/"), ""));
        let secure = format!("there is no secure connection to {host}, port {port}");
        wanted.push(format!("NotSent: {secure}: {why}"));
    }
    requests.push(("GET", format!("https://localhost:{plain}/"), ""));
    let secure = format!("there is no secure connection to localhost, port {plain}");
    wanted.push(format!("NotSent: {secure}: it does not speak TLS"));
    let lines = send("certificates", &ca.text(), &requests);
    assert_eq!(lines.len(), wanted.len());
    for (line, wanted) in lines.iter().zip(wanted) {
        assert_eq!(*line, wanted);
    }
    assert_eq!(seen.load(Ordering::Relaxed), fine.len());

    // Without knowing whom to trust, nobody is.
    let requests = [("GET", format!("https://localhost:{port}/"), "")];
    for trusted in ["", "nonsense", &other_ca.text()] {
        let lines = send("trusts_nobody", trusted, &requests);
        let why = match trusted.len() {
            0..10 => "NotSent: this system has no certificates that say whom to trust",
            _ => "NotSent: there is no secure connection to localhost, port ",
        };
        assert!(lines[0].starts_with(why), "{}", lines[0]);
    }
    assert_eq!(seen.load(Ordering::Relaxed), fine.len());
}

/// If nothing but the end of the connection says how long an answer is, somebody could cut it.
/// So the other side has to say that this is the end, which nobody else can.
#[test]
fn the_end_of_a_secure_answer() {
    let ca = Certificate::new("ca", &SIGNS, None);
    let own = Certificate::new("own", &GOOD, Some(&ca));
    let start = |versions, says_so: bool| {
        let mut config = Arc::unwrap_or_clone(server(&[&own], versions));
        // Many servers would like to speak HTTP/2.
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let config = Arc::new(config);
        listen(move |_, stream| {
            let mut stream = secure(stream, &config);
            read_request(&mut stream, &mut Reader::new(1_000)).unwrap();
            let chosen = stream.conn.alpn_protocol().unwrap_or(b"nothing").to_vec();
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            stream.write_all(&chosen).unwrap();
            if says_so {
                stream.conn.send_close_notify();
                stream.flush().unwrap();
            }
        })
    };
    let (all, old) = (rustls::ALL_VERSIONS, [&rustls::version::TLS12]);
    let ports = [
        start(all, true),
        start(&old, true),
        start(all, false),
        start(&old, false),
    ];
    let requests = ports.map(|port| ("GET", format!("https://localhost:{port}/"), ""));
    let cut = "NoAnswer: the connection ended in the middle of the answer".to_string();
    let wanted = [ok("http/1.1"), ok("http/1.1"), cut.clone(), cut];
    assert_eq!(send("secure_end", &ca.text(), &requests), wanted);
}

const PYTHON: &str = r#"
import http.server, os, ssl, sys, threading

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = sys.argv[1]

    def do_GET(self):
        self.send_response(200 if self.path != "/missing" else 404)
        self.send_header("X-Path", self.path)
        if self.path == "/chunks":
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            for text in ["one, ", "two, " * 1000, "\u00fc"]:
                data = text.encode()
                self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))
            self.wfile.write(b"0\r\n\r\n")
        elif self.path == "/rest":
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(b"until the end")
        else:
            self.send_header("Content-Length", "5")
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(b"whole")

    do_HEAD = do_GET

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        self.send_response(201)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass

server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
if sys.argv[2] == "secure":
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("own.pem")
    server.socket = context.wrap_socket(server.socket, server_side=True)
def end_with_the_test():
    sys.stdin.read()
    os._exit(0)

threading.Thread(target=end_with_the_test, daemon=True).start()
print(server.server_address[1], flush=True)
server.serve_forever()
"#;

/// A server that has nothing in common with ours.
#[test]
fn the_server_of_python() {
    let ca = Certificate::new("ca", &SIGNS, None);
    let own = Certificate::new("own", &GOOD, Some(&ca));
    for (version, secure) in [
        ("HTTP/1.0", "no"),
        ("HTTP/1.1", "no"),
        ("HTTP/1.1", "secure"),
    ] {
        let name = format!("python_{}_{secure}", version.replace(['/', '.'], ""));
        let dir = folder(&name, SEND);
        std::fs::write(dir.join("own.pem"), own.text() + &own.key_text()).unwrap();
        let started = Command::new("python3")
            .args(["-c", PYTHON, version, secure])
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn();
        let Ok(mut python) = started else {
            eprintln!("there is no Python here, so this is not tested");
            return;
        };
        let mut port = String::new();
        let mut out = BufReader::new(python.stdout.take().unwrap());
        out.read_line(&mut port).unwrap();
        let scheme = if secure == "secure" { "https" } else { "http" };
        let url = |path: &str| format!("{scheme}://localhost:{}{path}", port.trim());
        let long = "ü € 🎉\r\n".repeat(20_000);
        let mut requests = vec![
            ("GET", url("/whole"), ""),
            ("HEAD", url("/whole"), ""),
            ("GET", url("/missing"), ""),
            ("GET", url("/rest"), ""),
            ("POST", url("/"), "body"),
            ("POST", url("/"), &long),
            ("POST", url("/"), ""),
        ];
        if version == "HTTP/1.1" {
            requests.push(("GET", url("/chunks"), ""));
        }
        let lines = send(&name, &ca.text(), &requests);
        python.kill().unwrap();
        python.wait().unwrap();
        // The names of the server and the date come before what matters here.
        let lines: Vec<String> = lines
            .iter()
            .map(|line| match line.split_once("server: ") {
                Some((status, rest)) => {
                    let (_, rest) = rest.split_once(" | date: ").unwrap();
                    let (_, rest) = rest.split_once(" | ").unwrap();
                    format!("{status}{rest}")
                }
                None => line.clone(),
            })
            .collect();
        let chunks = format!("200 x-path: /chunks | one, {}ü", "two, ".repeat(1_000));
        let mut wanted = vec![
            json("200 x-path: /whole | whole"),
            json("200 x-path: /whole | "),
            json("404 x-path: /missing | whole"),
            json("200 x-path: /rest | until the end"),
            json("201 body"),
            json(&format!("201 {long}")),
            json("201 "),
            json(&chunks),
        ];
        wanted.truncate(requests.len());
        if secure == "secure" {
            // Python does not say that this is the end. Somebody else could have cut it.
            wanted[3] = "NoAnswer: the connection ended in the middle of the answer".to_string();
        }
        assert_eq!(lines, wanted, "{name}");
    }
}

/// Each answer says which connection it came from.
#[test]
fn connections_are_used_again() {
    let port = listen(|number, stream| {
        serve(stream, |message| {
            if message.request.url == "/slow" {
                std::thread::sleep(Duration::from_millis(100));
            }
            number.to_string()
        });
    });
    let main = r#"
fn main() {
    let url = "http://127.0.0.1:PORT/"
    for i in 0..3 { print(get(url)) }
    print(post(url))
    print(post(url))
    // After a while, only what can be repeated uses it.
    sleep(Duration.milliseconds(1_200))
    print(post(url))
    print(get(url))
    sleep(Duration.milliseconds(1_200))
    print(get(url))
    // Another name could lead to somebody else.
    print(get("http://localhost:PORT/"))
    scope {
        for i in 0..5 { spawn get(url + "slow") }
    }
    for i in 0..3 { print(get(url)) }
}
"#;
    let found = run("again", &main.replace("PORT", &port.to_string()));
    let first = ["0", "0", "0", "0", "0", "1", "1", "1", "2"];
    assert_eq!(found[..first.len()], first.map(ok));
    // One of the seven that are there now.
    let last = &found[first.len()..];
    assert!(last.iter().all(|line| *line == last[0]), "{last:?}");
    assert!(
        (0..6).any(|number| last[0] == ok(&number.to_string())),
        "{last:?}"
    );
}

/// A server should not have to keep thousands of connections because of one busy moment. But
/// while that lasts, they are used again.
#[test]
fn few_idle_connections_stay() {
    let count = AtomicUsize::new(0);
    let total = Arc::new(AtomicUsize::new(0));
    let total_there = total.clone();
    let port = listen(move |_, stream| {
        count.fetch_add(1, Ordering::Relaxed);
        total_there.fetch_add(1, Ordering::Relaxed);
        serve(stream, |message| {
            if message.request.url == "/slow" {
                std::thread::sleep(Duration::from_millis(300));
            }
            count.load(Ordering::Relaxed).to_string()
        });
        count.fetch_sub(1, Ordering::Relaxed);
    });
    let main = r#"
fn main() {
    let url = "http://127.0.0.1:PORT/"
    for i in 0..8 {
        scope {
            for i in 0..250 { spawn get(url + "slow") }
        }
    }
    sleep(Duration.milliseconds(1_500))
    print(get(url))
}
"#;
    let found = run("idle", &main.replace("PORT", &port.to_string()));
    assert_eq!(found, [ok("100")]);
    // There would be 1,300 if the others were closed at once, and 250 if this computer has
    // nothing else to do.
    let total = total.load(Ordering::Relaxed);
    assert!(total < 750, "{total}");
}

/// The other side can close an idle connection at any time, also while a request is on its
/// way there.
#[test]
fn old_connections_can_be_closed() {
    // Reads the second request on each connection, and goes away.
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let forgetful = listen(move |number, mut stream| {
        let mut reader = Reader::new(1_000);
        read_request(&mut stream, &mut reader).unwrap();
        seen.fetch_add(1, Ordering::Relaxed);
        stream.write_all(&whole(&number.to_string())).unwrap();
        if read_request(&mut stream, &mut reader).is_some() {
            seen.fetch_add(1, Ordering::Relaxed);
        }
    });
    let main = r#"
fn main() {
    let url = "http://127.0.0.1:PORT/"
    for i in 0..3 { print(get(url)) }
    print(post(url))
    print(post(url))
    print(show(http.send(http.Request.new("DELETE", url), Duration.seconds(5))))
    print(show(http.send(http.Request.new("HEAD", url), Duration.seconds(5))).slice(0, 5))
}
"#;
    let found = run("forgetful", &main.replace("PORT", &forgetful.to_string()));
    let nothing = "NoAnswer: the connection ended without an answer".to_string();
    let head = "\"200 ".to_string();
    let wanted = [
        ok("0"),
        ok("1"),
        ok("2"),
        nothing.clone(),
        ok("3"),
        nothing,
        head,
    ];
    assert_eq!(found, wanted);
    // Those that were repeated count twice.
    assert_eq!(count.load(Ordering::Relaxed), 9);

    // However many old connections there are, a request goes out twice at most.
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let all_there = Barrier::new(3);
    let forgetful = listen(move |number, mut stream| {
        let mut reader = Reader::new(1_000);
        read_request(&mut stream, &mut reader).unwrap();
        seen.fetch_add(1, Ordering::Relaxed);
        if number < 3 {
            all_there.wait();
        }
        stream.write_all(&whole("")).unwrap();
        if read_request(&mut stream, &mut reader).is_some() {
            seen.fetch_add(1, Ordering::Relaxed);
        }
    });
    let main = r#"
fn main() {
    let url = "http://127.0.0.1:PORT/"
    scope { for i in 0..3 { spawn get(url) } }
    print(get(url))
}
"#;
    let found = run("many", &main.replace("PORT", &forgetful.to_string()));
    assert_eq!(found, [ok("")]);
    assert_eq!(count.load(Ordering::Relaxed), 5);

    // Goes away after a while, without a word or with too many of them. The program waits for
    // this by asking a second server.
    let (tell, told) = std::sync::mpsc::channel();
    let told = Mutex::new(told);
    let gone = listen(move |_, stream| {
        serve(stream, |_| {
            told.lock().unwrap().recv().unwrap();
            String::new()
        });
    });
    let impolite = listen(move |number, mut stream| {
        let mut reader = Reader::new(1_000);
        let message = read_request(&mut stream, &mut reader).unwrap();
        let answer = whole(&number.to_string());
        match message.request.url.as_str() {
            "/quiet" => {
                stream.write_all(&answer).unwrap();
                drop(stream);
                tell.send(()).unwrap();
                return;
            }
            "/more" => {
                stream.write_all(&answer).unwrap();
                std::thread::sleep(Duration::from_millis(20));
                let _ = stream.write_all(&whole("false"));
            }
            "/at_once" => {
                let _ = stream.write_all(&[answer, whole("false")].concat());
            }
            other => panic!("{other}"),
        }
        tell.send(()).unwrap();
        std::thread::sleep(Duration::from_secs(1));
    });
    let main = r#"
fn main() {
    for path in ["quiet", "more", "at_once"] {
        for i in 0..2 {
            print(post("http://127.0.0.1:PORT/" + path))
            let _ = get("http://127.0.0.1:GONE/")
        }
    }
}
"#;
    let main = main.replace("GONE", &gone.to_string());
    let found = run("impolite", &main.replace("PORT", &impolite.to_string()));
    assert_eq!(found, ["0", "1", "2", "3", "4", "5"].map(ok));
}

/// Whether there is no answer or no connection makes a difference.
#[test]
fn time_can_run_out() {
    let silent = listen(|_, mut stream| while let Ok(1..) = stream.read(&mut [0; 1_000]) {});
    let slow = listen(|_, mut stream| {
        read_request(&mut stream, &mut Reader::new(1_000));
        for byte in whole("slow") {
            std::thread::sleep(Duration::from_millis(30));
            let _ = stream.write_all(&[byte]);
        }
    });
    let (_listener, _others, full) = full_port(Domain::IPV4, "127.0.0.1");
    let main = format!(
        r#"
fn main() {{
    print(get_within("http://127.0.0.1:{full}/", 300))
    print(get_within("http://localhost:{full}/", 300))
    print(get_within("http://127.0.0.1:{silent}/", 300))
    print(get_within("https://127.0.0.1:{silent}/", 300))
    print(get_within("http://127.0.0.1:{slow}/", 300))
    print(get_within("http://127.0.0.1:{slow}/", 0))
    print(get_within("http://127.0.0.1:{slow}/", 10_000))
}}
"#
    );
    let dir = folder("time", &main);
    let ca = Certificate::new("ca", &SIGNS, None);
    std::fs::write(dir.join("ca.pem"), ca.text()).unwrap();
    start::prepare(&dir);
    let start = Instant::now();
    let found = lines(&run_with(&dir, "", &[]));
    let not_sent = "NotSent: it could not be sent within 0.3s";
    let no_answer = "NoAnswer: there was no answer within 0.3s";
    let no_time = "NotSent: there was no time to send it";
    let wanted = [not_sent, not_sent, no_answer, not_sent, no_answer, no_time];
    assert_eq!(found[..6], wanted);
    assert_eq!(found[6], ok("slow"));
    let time = start.elapsed().as_millis();
    assert!((1_500..6_000).contains(&time), "{time}");
}

/// If the time is up just when a request goes out, the program still knows which came first.
#[test]
fn time_can_run_out_at_any_moment() {
    let seen: Arc<Mutex<BTreeSet<String>>> = Arc::default();
    let seen_there = seen.clone();
    let port = listen(move |_, mut stream| {
        if let Some(message) = read_request(&mut stream, &mut Reader::new(1_000)) {
            seen_there.lock().unwrap().insert(message.request.url);
            let _ = stream.write_all(&whole(""));
        }
    });
    let main = r#"
fn main() {
    for i in 0..COUNT {
        let request = http.Request.new("DELETE", "http://127.0.0.1:PORT/${i}")
        print(show(http.send(request, Duration.microseconds(i % 300))).slice(0, 4))
    }
    // Whatever is still on its way arrives before this.
    sleep(Duration.milliseconds(300))
}
"#;
    const COUNT: usize = 20_000;
    let main = main.replace("PORT", &port.to_string());
    let found = run("moments", &main.replace("COUNT", &COUNT.to_string()));
    assert_eq!(found.len(), COUNT);
    let seen = seen.lock().unwrap();
    let mut counts = [0; 3];
    for (number, line) in found.iter().enumerate() {
        let was_seen = seen.contains(&format!("/{number}"));
        counts[match line.as_str() {
            "NotS" => 0,
            "NoAn" => 1,
            _ => 2,
        }] += 1;
        assert!(line != "NotS" || !was_seen, "{number} was seen");
    }
    assert!(counts[0] > 100 && counts[1] > 100, "{counts:?}");
}

/// If a task ends, its request does too.
#[test]
fn a_task_that_is_stopped_hangs_up() {
    let open = Arc::new(AtomicUsize::new(0));
    let count = open.clone();
    let port = listen(move |_, mut stream| {
        let mut reader = Reader::new(1_000);
        let message = read_request(&mut stream, &mut reader).unwrap();
        if message.request.url == "/count" {
            let text = count.load(Ordering::Relaxed).to_string();
            stream.write_all(&whole(&text)).unwrap();
            return;
        }
        count.fetch_add(1, Ordering::Relaxed);
        while let Ok(1..) = stream.read(&mut [0; 1_000]) {}
        count.fetch_sub(1, Ordering::Relaxed);
    });
    let (_listener, _others, full) = full_port(Domain::IPV4, "127.0.0.1");
    let main = format!(
        r#"
fn main() {{
    let url = "http://127.0.0.1:{port}/"
    scope {{
        let first = spawn get(url)
        let second = spawn get(url)
        let third = spawn get("http://127.0.0.1:{full}/")
        let fourth = spawn get("http://nobody.invalid/")
        sleep(Duration.milliseconds(300))
        print(get(url + "count"))
        first.cancel()
        third.cancel()
        fourth.cancel()
        sleep(Duration.milliseconds(300))
        print(get(url + "count"))
        second.cancel()
        sleep(Duration.milliseconds(300))
        print(get(url + "count"))
    }}
}}
"#
    );
    assert_eq!(run("cancelled", &main), ["2", "1", "0"].map(ok));
}

/// If there is no room for all connections, some requests have to wait for others.
#[test]
fn there_can_be_few_files() {
    let port = listen_at("0.0.0.0", |_, stream| {
        serve(stream, |message| {
            std::thread::sleep(Duration::from_millis(5));
            message.request.url.clone()
        });
    });
    let main = r#"
fn ask(url: String, answer: String) -> Int {
    var found = get(url + answer)
    if answer.len() % 2 == 0 { found = post(url + answer) }
    if found == "\"200 /${answer}\"" { return 1 }
    print("${answer}: ${found}")
    return 0
}

fn main() {
    var count = 0
    // Not all of them lead to the same place, so connections cannot always be used again.
    let places = ["localhost", "127.0.0.1", "127.0.0.2", "127.0.0.3"]
    scope {
        var tasks: List<Task<Int>> = []
        for i in 0..2_000 { tasks.push(spawn ask("http://${places[i / 100 % PLACES]}:PORT/", "${i}")) }
        for one in tasks.wait_all() { count += one }
    }
    print("${count}")
}
"#;
    // Only Linux has all of these addresses without being told.
    let places = if cfg!(target_os = "linux") { "4" } else { "2" };
    let main = main
        .replace("PLACES", places)
        .replace("PORT", &port.to_string());
    let dir = folder("files", &main);
    assert_eq!(run_with(&dir, "ulimit -n 40", &[]), "2000\n");
}

/// The system reads files to look up a name. If there was no room for them, it says that there is nobody with this name.
#[test]
fn lookups_can_lack_files() {
    let ports: Vec<String> = (0..100)
        .map(|_| listen_at("0.0.0.0", |_, stream| serve(stream, |_| String::new())).to_string())
        .collect();
    let main = r#"
fn ask(place: String) -> Int {
    let found = get("http://${place}/")
    if found == "\"200 \"" { return 1 }
    print("${place}: ${found}")
    return 0
}

fn main() {
    var count = 0
    for _ in 0..ROUNDS {
        scope {
            var tasks: List<Task<Int>> = []
            for port in [PORTS] {
                // Each port of a name is looked up. In the meantime, the connections to numbers take the files.
                tasks.push(spawn ask("localhost:${port}"))
                tasks.push(spawn ask("127.0.0.1:${port}"))
            }
            for one in tasks.wait_all() { count += one }
        }
    }
    print("${count}")
}
"#;
    let main = main
        .replace("PORTS", &ports.join(", "))
        .replace("ROUNDS", "20");
    let dir = folder("lookups", &main);
    assert_eq!(run_with(&dir, "ulimit -n 40", &[]), "4000\n");
}

/// Idle connections do not keep others from going somewhere else.
#[test]
fn idle_connections_make_room() {
    let ports: Vec<String> = (0..60)
        .map(|_| listen(|_, stream| serve(stream, |_| String::new())).to_string())
        .collect();
    let main = r#"
fn main() {
    for port in [PORTS] {
        let found = get("http://127.0.0.1:${port}/")
        if found != "\"200 \"" { print(found) }
    }
}
"#;
    let dir = folder("room", &main.replace("PORTS", &ports.join(", ")));
    start::prepare(&dir);
    let start = Instant::now();
    assert_eq!(run_with(&dir, "ulimit -n 40", &[]), "");
    let time = start.elapsed();
    assert!(time < Duration::from_secs(10), "{time:?}");
}

/// Nothing is left of connections that are over. So a program can have any number of them, one
/// after the other.
#[test]
fn there_is_no_limit_for_all_connections() {
    let port = listen(|_, mut stream| {
        read_request(&mut stream, &mut Reader::new(1_000));
        let head = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 0\r\n\r\n";
        stream.write_all(head.as_bytes()).unwrap();
    });
    let main = r#"
fn ask() -> Int {
    var count = 0
    for i in 0..350 { if get("http://127.0.0.1:PORT/") == "\"200 \"" { count += 1 } }
    return count
}

fn main() {
    var count = 0
    scope {
        var tasks: List<Task<Int>> = []
        for i in 0..30 { tasks.push(spawn ask()) }
        for one in tasks.wait_all() { count += one }
    }
    print("${count}")
}
"#;
    // There can be 10,000 at once.
    let found = run("total", &main.replace("PORT", &port.to_string()));
    assert_eq!(found, ["10500"]);
}

/// Others can have all files, and nobody says when they are done. So requests have to look for
/// themselves.
#[test]
fn files_can_be_free_again_at_any_time() {
    let service = free_port();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let printed = start::place().join("others/printed");
    let output = printed.clone();
    let port = listen(move |_, mut stream| {
        let before = seen.fetch_add(1, Ordering::Relaxed);
        if read_request(&mut stream, &mut Reader::new(1_000)).is_none() {
            return;
        }
        let connect = || {
            let mut stream = TcpStream::connect(("127.0.0.1", service)).ok()?;
            // It is not idle, so the service cannot close it to make room.
            stream.write_all(b"GET /").ok().map(|()| stream)
        };
        while connect().is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let others: Vec<_> = (0..60).map(|_| connect().unwrap()).collect();
        std::thread::sleep(Duration::from_millis(300));
        let head = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 0\r\n\r\n";
        stream.write_all(head.as_bytes()).unwrap();
        // The program first has to notice that there is nothing left for it. How long that takes
        // depends on how busy the computer is.
        let has_noticed = || {
            let text = std::fs::read_to_string(&output).unwrap_or_default();
            text.matches("NotSent").count() > before
        };
        let start = Instant::now();
        while !has_noticed() && start.elapsed() < Duration::from_secs(12) {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(400));
        drop(others);
    });
    let main = r#"
struct Greeter: http.Service {
    word: String

    fn answer(self, request: http.Request) -> http.Response { return http.text(200, self.word) }
}

fn main() {
    scope {
        let service = spawn http.serve(SERVICE, Greeter { word: "hello" })
        // The name has to be looked up, which also takes files.
        for host in ["127.0.0.1", "localhost"] {
            print(get("http://127.0.0.1:PORT/"))
            sleep(Duration.milliseconds(600))
            let start = Time.now()
            print(get_within("http://localhost:PORT/", 100))
            print(get("http://${host}:SERVICE/"))
            let time = Time.now() - start
            if time < Duration.milliseconds(300) || time > Duration.seconds(15) { print("${time}") }
            // Nobody needs a connection for this any more.
            sleep(Duration.milliseconds(200))
        }
        service.cancel()
    }
}
"#;
    let main = main.replace("SERVICE", &service.to_string());
    let dir = folder("others", &main.replace("PORT", &port.to_string()));
    // The service says where it listens.
    let _ = std::fs::remove_file(&printed);
    run_with(&dir, "ulimit -n 40\nexec 2> said > printed", &[]);
    let found = lines(&std::fs::read_to_string(printed).unwrap());
    assert_eq!(found.len(), 6, "{found:?}");
    for lines in found.chunks(3) {
        assert_eq!(lines[0], ok(""));
        assert_eq!(lines[1], "NotSent: it could not be sent within 0.1s");
        assert!(lines[2].ends_with(" | hello\""), "{found:?}");
    }
    assert_eq!(count.load(Ordering::Relaxed), 2);
}

/// A body can be as long as the longest String.
#[test]
fn large_answers() {
    const MOST: usize = 64 << 20;
    let port = listen(|_, mut stream| {
        let message = read_request(&mut stream, &mut Reader::new(1_000)).unwrap();
        let parts: Vec<&str> = message.request.url[1..].split('/').collect();
        let mut left: usize = parts[1].parse().unwrap();
        let head = match parts[0] {
            "length" => format!("content-length: {left}\r\n"),
            "chunks" => "transfer-encoding: chunked\r\n".to_string(),
            _ => String::new(),
        };
        write!(stream, "HTTP/1.1 200 OK\r\n{head}\r\n").unwrap();
        let piece = [b'x'; 100_000];
        while left > 0 {
            let size = left.min(piece.len());
            left -= size;
            let result = match parts[0] {
                "chunks" => write!(stream, "{size:x}\r\n")
                    .and_then(|()| stream.write_all(&piece[..size]))
                    .and_then(|()| stream.write_all(b"\r\n")),
                _ => stream.write_all(&piece[..size]),
            };
            if result.is_err() {
                // It has seen enough.
                return;
            }
        }
        if parts[0] == "chunks" {
            stream.write_all(b"0\r\n\r\n").unwrap();
        }
    });
    // This is about whether they arrive. In Wine, that can take more than the usual 30 seconds while other tests run.
    let main = r#"
fn size(path: String) -> String {
    return match http.send(http.Request.new("GET", "http://127.0.0.1:PORT/${path}"), Duration.minutes(2)) {
        Ok(response) => "${response.body.len()}"
        Err(error) => "${error}"
    }
}

fn main() {
    for kind in ["length", "chunks", "rest"] {
        print(size("${kind}/MOST"))
        print(size("${kind}/${MOST + 1}"))
    }
    // Together, these are too large to be kept.
    scope {
        var tasks: List<Task<String>> = []
        for i in 0..12 { tasks.push(spawn size("chunks/50000000")) }
        for size in tasks.wait_all() { print(size) }
    }
}
"#;
    let main = main.replace("PORT", &port.to_string());
    let dir = folder("large", &main.replace("MOST", &MOST.to_string()));
    let found = lines(&run_with(&dir, "", &["--memory", "2000000000"]));
    let too_large = "the answer has more than 64 MiB";
    for pair in found[..6].chunks(2) {
        assert_eq!(pair, [&MOST.to_string(), too_large]);
    }
    assert_eq!(found[6..], [const { "50000000" }; 12]);

    // They no longer count once the program has them, even if the connections stay.
    let large = || listen(|_, stream| serve(stream, |_| "x".repeat(MOST))).to_string();
    let main = r#"
fn main() {
    for port in [PORTS] {
        match http.send(http.Request.new("GET", "http://127.0.0.1:${port}/"), Duration.minutes(1)) {
            Ok(response) => print("${response.body.len()}")
            Err(error) => print("${error}")
        }
    }
}
"#;
    let ports: Vec<String> = (0..6).map(|_| large()).collect();
    let dir = folder("idle", &main.replace("PORTS", &ports.join(", ")));
    let found = lines(&run_with(&dir, "", &["--memory", "2000000000"]));
    assert_eq!(found, [const { "67108864" }; 6]);
}

/// Often, IPv6 does not work, and nobody says so.
#[test]
fn the_next_address_does_not_wait_for_the_first() {
    if TcpListener::bind("[::1]:0").is_err() {
        return;
    }
    // The port has to be free for the other kind too.
    let (_listener, _others, server, port) = loop {
        let (listener, others, port) = full_port(Domain::IPV6, "::1");
        if let Ok(server) = TcpListener::bind(("127.0.0.1", port)) {
            break (listener, others, server, port);
        }
    };
    std::thread::spawn(move || {
        for stream in server.incoming() {
            serve(stream.unwrap(), |_| "here".to_string());
        }
    });
    let url = format!("http://localhost:{port}/");
    let dir = sender("addresses", "", &[("POST", url, "")]);
    start::prepare(&dir);
    let start = Instant::now();
    assert_eq!(lines(&run_with(&dir, "", &[])), [ok("here")]);
    let time = start.elapsed();
    assert!(time < Duration::from_secs(3), "{time:?}");

    // If the first one works, that is the end of the search. If the time is up, too.
    let first = listen_at("::1", |_, stream| serve(stream, |_| "here".to_string()));
    let main = format!(
        r#"
fn main() {{
    for i in 0..2 {{
        print(get("http://localhost:{first}/"))
        print(get_within("http://localhost:{port}/", 100))
        sleep(Duration.milliseconds(400))
    }}
}}
"#
    );
    let late = "NotSent: it could not be sent within 0.1s".to_string();
    let wanted = [ok("here"), late.clone(), ok("here"), late];
    assert_eq!(run("first", &main), wanted);
}

/// A server can answer before it has seen all of a request.
#[test]
fn an_answer_can_come_early() {
    // The second one does not say that this connection is of no use for another request.
    for says_so in [true, false] {
        let lines = early_answers(says_so);
        assert_eq!(lines, [json("413 0"), json("413 1")], "{says_so}");
    }
}

fn early_answers(says_so: bool) -> Vec<String> {
    let port = listen(move |number, mut stream| {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let answer = format!("HTTP/1.1 413 \r\ncontent-length: 1\r\n\r\n{number}");
        stream.write_all(answer.as_bytes()).unwrap();
        if says_so {
            stream.shutdown(Shutdown::Write).unwrap();
        }
        // Goes on listening for a while, but does not care.
        while let Ok(1..) = stream.read(&mut [0; 1_000]) {}
    });
    let url = format!("http://127.0.0.1:{port}/");
    // More than the system takes without somebody who reads it.
    let body = "large ".repeat(1_000_000);
    let requests = [("POST", url.clone(), body.as_str()), ("POST", url, &body)];
    send(&format!("early_{says_so}"), "", &requests)
}

#[test]
fn why_a_request_was_not_sent() {
    let port = free_port();
    let banner = listen(|_, mut stream| {
        stream.write_all(b"SSH-2.0-OpenSSH\r\n").unwrap();
        std::thread::sleep(Duration::from_secs(5));
    });
    let requests = [
        ("GET", format!("http://127.0.0.1:{port}/"), ""),
        ("GET", format!("http://localhost:{port}/"), ""),
        ("GET", "http://nobody.invalid/".to_string(), ""),
        ("GET", format!("http://127.0.0.1:{banner}/"), ""),
        ("GET", "ftp://localhost/".to_string(), ""),
    ];
    let lines = send("reasons", "", &requests);
    let nobody = format!("NotSent: nothing answers at 127.0.0.1, port {port}");
    assert_eq!(lines[0], nobody);
    assert_eq!(lines[1], nobody.replace("127.0.0.1", "localhost"));
    let unknown = "NotSent: cannot find `nobody.invalid`: ";
    assert!(
        lines[2].starts_with(unknown) && !lines[2].contains("lookup"),
        "{}",
        lines[2]
    );
    assert_eq!(lines[3], "BadAnswer: the answer is not valid HTTP/1.1");
    assert!(lines[4].starts_with("NotSent: the URL "), "{}", lines[4]);
}
