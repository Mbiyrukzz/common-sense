//! Reads requests and answers as they come from the network, whole and broken, in any pieces.

use cns_vm::{Headers, MAX_ANSWER_HEAD, MAX_HEAD, Request, Response};

#[path = "common/requests.rs"]
mod requests;

use cns_system::http1::{self, Answer, Answers, Message, Reader, Step, Wrong};
use requests::{
    MAX_BODY, Random, answer, broken, is_no_text, pieces, request, written, written_answer,
};

/// Everything that a connection gets out of these pieces: the requests, and how it ends.
#[derive(Debug, PartialEq, Eq)]
struct Read {
    messages: Vec<Message>,
    refused: Option<u16>,
    /// True if there is nothing left. False where it was refused.
    is_empty: bool,
}

fn read(pieces: &[&[u8]], max_body: usize) -> Read {
    let mut reader = Reader::new(max_body);
    let mut messages = Vec::new();
    for piece in pieces {
        reader.feed(piece);
        loop {
            match reader.step() {
                Step::More => break,
                Step::Request(message) => messages.push(*message),
                Step::Refuse(status) => {
                    return Read {
                        messages,
                        refused: Some(status),
                        is_empty: false,
                    };
                }
            }
            assert!(!reader.has_head());
        }
        assert!(reader.body_size() <= max_body);
    }
    Read {
        messages,
        refused: None,
        is_empty: reader.is_empty(),
    }
}

/// How a request with this text before its body is read.
fn read_text(text: &str) -> Read {
    read(&[text.as_bytes()], 10)
}

fn one(text: &str) -> Message {
    let mut read = read_text(text);
    assert_eq!(read.messages.len(), 1, "{text:?} {read:?}");
    assert!(read.is_empty, "{text:?} {read:?}");
    read.messages.remove(0)
}

fn refused(text: &str) -> u16 {
    let read = read_text(text);
    assert!(read.messages.is_empty(), "{text:?} {read:?}");
    read.refused.unwrap_or_else(|| panic!("{text:?} {read:?}"))
}

/// What says that a body is text in UTF-8.
const KINDS_OF_TEXT: [&str; 10] = [
    "text/plain",
    "TEXT/HTML ; charset=utf-8",
    "text/css; a=b; Charset=\"UTF-8\"",
    "text/plain; charset=us-ascii",
    "application/json",
    "application/problem+json",
    "image/svg+xml",
    "application/xml",
    "application/javascript",
    "application/x-www-form-urlencoded",
];

const OTHER_KINDS: [&str; 7] = [
    "image/png",
    "application/octet-stream",
    "text/plain; charset=latin1",
    "application/json; charset=\"utf-16\"",
    "multipart/form-data; boundary=text/plain",
    "text",
    "",
];

#[test]
fn whole_requests() {
    let message =
        one("POST /a?b=c HTTP/1.1\r\nHost: a\r\nX-A:  b c \r\nContent-Length: 3\r\n\r\nabc");
    let headers = [("host", "a"), ("x-a", "b c")];
    let headers = headers.map(|(name, value)| (name.to_string(), value.to_string()));
    let wanted = Request {
        method: "POST".to_string(),
        url: "/a?b=c".to_string(),
        headers: headers.to_vec(),
        body: b"abc".to_vec(),
    };
    assert_eq!(message.request, wanted);
    assert!(!message.close && !message.only_head);

    let url = |target: &str| {
        one(&format!("GET {target} HTTP/1.1\r\nhost: a\r\n\r\n"))
            .request
            .url
    };
    assert_eq!(url("/"), "/");
    assert_eq!(url("http://a.example:80/b?c"), "/b?c");
    assert_eq!(url("HTTPS://a.example"), "/");
    assert_eq!(url("http://a.example?c=/"), "/?c=/");
    assert_eq!(url("/ü?€"), "/ü?€");
    assert_eq!(url("//a"), "//a");

    let head = one("HEAD / HTTP/1.1\r\nhost: a\r\n\r\n");
    assert!(head.only_head);
    assert_eq!(head.request.method, "GET");

    let closes = |more: &str| one(&format!("GET / HTTP/1.1\r\nhost: a\r\n{more}\r\n")).close;
    assert!(closes("connection: close\r\n"));
    assert!(closes("Connection: x, CLOSE\r\n"));
    assert!(closes("connection: x\r\nconnection: close\r\n"));
    assert!(!closes("connection: keep-alive, closed\r\n"));
    // The old version has no `host`, and ends after each response.
    assert!(one("GET / HTTP/1.0\r\n\r\n").close);
}

/// Each of these could hide a request from somebody who reads it in another way, or is
/// no HTTP at all.
#[test]
fn what_is_refused() {
    let with = |more: &str| refused(&format!("POST / HTTP/1.1\r\nhost: a\r\n{more}\r\n"));
    let bad = [
        "content-length: 3\r\ncontent-length: 3\r\n",
        "content-length: 3, 3\r\n",
        "content-length: +3\r\n",
        "content-length: \r\n",
        "content-length: 0x3\r\n",
        "content-length: 3\r\ntransfer-encoding: chunked\r\n",
        "transfer-encoding: chunked\r\ntransfer-encoding: chunked\r\n",
        "transfer-encoding: gzip, chunked\r\n",
        "transfer-encoding: identity\r\n",
        "transfer-encoding : chunked\r\n",
        "transfer-encoding: \u{b}chunked\r\n",
        "host: b\r\n",
        "x-a: b\r\n c: d\r\n",
        "x-a\r\n",
        ": a\r\n",
        "x a: b\r\n",
        "ü: b\r\n",
        "x-a: b\nc: d\r\n",
        "x-a: b\rc: d\r\n",
        "x-a: b\0\r\n",
        "x-a: b\r\r\n",
    ];
    for more in bad {
        assert_eq!(with(more), 400, "{more:?}");
    }
    let large = "99999999999999999999999";
    assert_eq!(with("content-length: 11\r\n"), 413);
    assert_eq!(with(&format!("content-length: {large}\r\n")), 413);

    let lines = [
        "GET / HTTP/1.1",
        "GET / HTTP/2.0\r\nhost: a",
        "GET / HTTP/1.1 \r\nhost: a",
        "GET  / HTTP/1.1\r\nhost: a",
        "GET /a b HTTP/1.1\r\nhost: a",
        "GET /a#b HTTP/1.1\r\nhost: a",
        "GET /\t HTTP/1.1\r\nhost: a",
        "GET a HTTP/1.1\r\nhost: a",
        "GET ftp://a/ HTTP/1.1\r\nhost: a",
        "GET /\r\nhost: a",
        "get / HTTP/1.1\r\nhost: a",
        "\u{16}\u{3}\u{1}",
        " GET / HTTP/1.1\r\nhost: a",
        "POST / HTTP/1.0\r\ntransfer-encoding: chunked",
    ];
    for line in lines {
        assert_eq!(refused(&format!("{line}\r\n\r\n")), 400, "{line:?}");
    }

    let chunks = |chunks: &str| {
        let head = "POST / HTTP/1.1\r\nhost: a\r\ntransfer-encoding: chunked\r\n\r\n";
        read_text(&format!("{head}{chunks}"))
    };
    let bodies = [
        ("0\r\n\r\n", ""),
        ("3\r\nabc\r\n0\r\n\r\n", "abc"),
        ("00A;x=y\r\n0123456789\r\n0\r\na: b\r\n\r\n", "0123456789"),
    ];
    for (text, body) in bodies {
        assert_eq!(chunks(text).messages[0].request.body, body.as_bytes());
    }
    let long = "0".repeat(300);
    let bad = [
        ("\r\n", 400),
        ("g\r\n", 400),
        ("0x1\r\n", 400),
        ("+1\r\n", 400),
        (" 1\r\n", 400),
        ("1 \r\n", 400),
        ("1 a\r\n", 400),
        ("1;\u{b}\r\n", 400),
        ("1\n", 400),
        ("1\r\nabc", 400),
        ("1\r\na\n", 400),
        ("0\r\na\r\n", 400),
        ("0\r\n\n", 400),
        ("b\r\n", 413),
        ("6\r\nabcdef\r\n5\r\n", 413),
        ("ffffffffffffffff\r\n", 413),
        ("6\r\nabcdef\r\nffffffffffffffff\r\n", 413),
        ("fffffffffffffffffff\r\n", 413),
        (&long, 400),
        (&format!("{long}\r\n"), 400),
    ];
    for (text, status) in bad {
        assert_eq!(chunks(text).refused, Some(status), "{text:?}");
    }
    // Lines after the body count like those before it.
    let line = format!("a: {}\r\n", "b".repeat(1_000));
    assert_eq!(
        chunks(&format!("0\r\n{}", line.repeat(20))).refused,
        Some(431)
    );
    assert_eq!(
        chunks(&format!("0\r\n{}\r\n", line.repeat(10))).refused,
        None
    );

    let body = |kind: &str, body: &[u8]| {
        let head = format!("POST / HTTP/1.1\r\nhost: a\r\n{kind}content-length: 2\r\n\r\n");
        read(&[head.as_bytes(), body], 10).refused
    };
    for kind in KINDS_OF_TEXT {
        let kind = format!("Content-Type: {kind}\r\n");
        assert_eq!(body(&kind, "ü".as_bytes()), None);
        assert_eq!(body(&kind, b"\xc3\xc3"), Some(400), "{kind}");
    }
    for kind in OTHER_KINDS {
        let kind = format!("Content-Type: {kind}\r\n");
        assert_eq!(body(&kind, b"\xc3\xc3"), None, "{kind}");
    }
    assert_eq!(body("", b"\xc3\xc3"), None);
}

#[test]
fn what_comes_before_the_body_has_a_limit() {
    let start = "GET / HTTP/1.1\r\nhost: a\r\nx: ";
    let most = MAX_HEAD - start.len() - "\r\n\r\n".len();
    for cut in [1, 1_000, 100_000] {
        let read = |size: usize| {
            let text = format!("{start}{}\r\n\r\n", "x".repeat(size));
            read(&text.as_bytes().chunks(cut).collect::<Vec<_>>(), 10)
        };
        assert_eq!(read(most).messages.len(), 1);
        assert_eq!(read(most + 1).refused, Some(431));
    }
    assert_eq!(refused(&"A".repeat(MAX_HEAD)), 431);
}

#[test]
fn a_client_can_ask_before_it_sends_the_body() {
    let mut reader = Reader::new(10);
    let head = "POST / HTTP/1.1\r\nhost: a\r\ncontent-length: 2\r\nExpect: 100-Continue\r\n\r\n";
    reader.feed(head.as_bytes());
    assert!(!reader.has_to_go_on());
    assert_eq!(reader.step(), Step::More);
    assert_eq!(reader.body_size(), 2);
    assert!(reader.has_to_go_on());
    assert!(!reader.has_to_go_on());
    reader.feed(b"ab");
    assert!(matches!(reader.step(), Step::Request(_)));
    // Who has sent it already does not need an answer, and neither does who sends too much.
    reader.feed(format!("{head}ab").as_bytes());
    assert!(matches!(reader.step(), Step::Request(_)));
    reader.feed(head.replace("length: 2", "length: 11").as_bytes());
    assert_eq!(reader.step(), Step::Refuse(413));
    assert_eq!(http1::GO_ON, b"HTTP/1.1 100 Continue\r\n\r\n");
}

#[test]
fn however_a_request_is_written() {
    let (mut large, mut long, mut no_text) = (0, 0, 0);
    for number in 0..20_000 {
        let mut random = Random::new(number);
        let mut bytes = Vec::new();
        let mut wanted = Vec::new();
        let mut refused = None;
        for _ in 0..1 + random.below(4) {
            let mut request = request(&mut random);
            bytes.extend(written(&request, &mut random));
            let is_long = request
                .headers
                .iter()
                .any(|(_, value)| value.len() > 16_400);
            if is_long || request.body.len() > MAX_BODY {
                refused = Some(if is_long { 431 } else { 413 });
                (large, long) = (large + usize::from(!is_long), long + usize::from(is_long));
                break;
            }
            if is_no_text(&request.headers, &request.body) {
                (refused, no_text) = (Some(400), no_text + 1);
                break;
            }
            let only_head = request.method == "HEAD";
            if only_head {
                request.method = "GET".to_string();
            }
            wanted.push(Message {
                request,
                close: false,
                only_head,
            });
        }
        let found = read(&pieces(&bytes, &mut random), MAX_BODY);
        let wanted = Read {
            messages: wanted,
            refused,
            is_empty: refused.is_none(),
        };
        assert_eq!(found, wanted, "{number} {}", bytes.escape_ascii());
    }
    let all = [large, long, no_text];
    assert!(all.iter().all(|count| *count > 100), "{all:?}");
}

/// What comes before the body.
struct Head {
    /// The method, the target and the version.
    line: String,
    headers: Headers,
    /// How many bytes that were.
    size: usize,
}

/// What `httparse` finds.
fn other_reader(bytes: &[u8]) -> Option<Head> {
    let mut headers = [httparse::EMPTY_HEADER; 100];
    let mut request = httparse::Request::new(&mut headers);
    let httparse::Status::Complete(size) = request.parse(bytes).ok()? else {
        return None;
    };
    let line = format!("{} {} {}", request.method?, request.path?, request.version?);
    let headers = request.headers.iter().map(|header| {
        let value = String::from_utf8_lossy(header.value);
        (
            header.name.to_ascii_lowercase(),
            value.trim_matches([' ', '\t']).to_string(),
        )
    });
    Some(Head {
        line,
        headers: headers.collect(),
        size,
    })
}

#[test]
fn broken_requests_are_the_same_in_any_pieces() {
    let (mut refused, mut accepted) = (0, 0);
    for number in 0..40_000 {
        let mut random = Random::new(number);
        let mut bytes = Vec::new();
        for _ in 0..1 + random.below(2) {
            bytes.extend(written(&request(&mut random), &mut random));
        }
        let bytes = broken(bytes, &mut random);
        let whole = read(&[&bytes], MAX_BODY);
        let cut = read(&pieces(&bytes, &mut random), MAX_BODY);
        assert_eq!(whole, cut, "{number} {}", bytes.escape_ascii());
        refused += usize::from(whole.refused.is_some());

        // This one is less strict, but should never see anything else in the same bytes.
        let start = bytes.chunks(2).take_while(|two| two == b"\r\n").count() * 2;
        let Some(message) = whole.messages.first() else {
            continue;
        };
        accepted += 1;
        let Some(Head {
            line,
            headers,
            size,
        }) = other_reader(&bytes[start..])
        else {
            panic!("{number} only we accept {}", bytes.escape_ascii());
        };
        let request = &message.request;
        let method = if message.only_head {
            "HEAD"
        } else {
            &request.method
        };
        assert!(line.starts_with(&format!("{method} ")), "{number} {line}");
        let version = if line.ends_with('1') { 1 } else { 0 };
        assert!(
            line.contains(request.url.trim_start_matches('/')),
            "{number} {line}"
        );
        assert!(version == 1 || message.close);
        let kept = headers
            .iter()
            .filter(|(name, _)| !cns_vm::is_about_the_message(name));
        assert!(
            kept.eq(&request.headers),
            "{number} {headers:?}\n{request:?}"
        );
        // Without chunks, the body is what comes next.
        if !headers.iter().any(|(name, _)| name == "transfer-encoding") {
            let body = &bytes[start + size..][..request.body.len()];
            assert_eq!(body, request.body);
        }
    }
    assert!(
        refused > 10_000 && accepted > 10_000,
        "{refused} {accepted}"
    );
}

/// Bytes that nobody would send, made of what matters to the reader.
#[test]
fn any_bytes_are_the_same_in_any_pieces() {
    let words: &[&[u8]] = &[
        b"GET ",
        b"POST ",
        b"/",
        b" HTTP/1.1\r\n",
        b"host: a\r\n",
        b"\r\n",
        b"\r\n\r\n",
        b"\n",
        b"\r",
        b"content-length: 4\r\n",
        b"transfer-encoding: chunked\r\n",
        b"0\r\n\r\n",
        b"4\r\nabcd\r\n",
        b"5",
        b"\xff",
        b"a",
        b" ",
        b":",
        b";",
        b"GET / HTTP/1.1\r\nhost: a\r\n\r\n",
        b"POST / HTTP/1.1\r\nhost: a\r\ntransfer-encoding: chunked\r\n\r\n",
    ];
    let mut messages = 0;
    for number in 0..100_000 {
        let mut random = Random::new(number);
        let count = random.below(12);
        let bytes = (0..count)
            .map(|_| random.pick(words))
            .collect::<Vec<_>>()
            .concat();
        let whole = read(&[&bytes], 8);
        let cut = read(&pieces(&bytes, &mut random), 8);
        assert_eq!(whole, cut, "{number} {}", bytes.escape_ascii());
        messages += whole.messages.len();
    }
    assert!(messages > 5_000, "{messages}");
}

#[test]
fn responses() {
    let text = |response: &Response, close, only_head| {
        String::from_utf8(http1::response(response, close, only_head, 0)).unwrap()
    };
    let headers = vec![("x-a".to_string(), "b".to_string())];
    let response = Response::new(200, headers, "ü".into()).unwrap();
    let start = "HTTP/1.1 200 OK\r\ndate: Thu, 01 Jan 1970 00:00:00 GMT\r\nx-a: b\r\n";
    assert_eq!(
        text(&response, false, false),
        format!("{start}content-length: 2\r\n\r\nü")
    );
    assert_eq!(
        text(&response, true, true),
        format!("{start}content-length: 2\r\nconnection: close\r\n\r\n")
    );
    // With a body or a length, the client would wait for something.
    let nothing = text(&Response::empty(204), false, false);
    assert!(!nothing.contains("length") && nothing.ends_with("GMT\r\n\r\n"));
    assert!(text(&Response::empty(404), false, false).contains("content-length: 0\r\n"));
    // A program can say what it knows better.
    let headers = vec![("date".to_string(), "x".to_string())];
    let dated = Response::new(299, headers, Vec::new()).unwrap();
    assert!(text(&dated, false, false).starts_with("HTTP/1.1 299 \r\ndate: x\r\ncontent-length"));
}

/// The first answer in these pieces, after which the connection ends. Gives how many
/// bytes were left as well.
fn read_answer(
    pieces: &[&[u8]],
    only_head: bool,
    max_body: usize,
) -> Result<Option<(Answer, usize)>, Wrong> {
    let mut answers = Answers::new(only_head, max_body);
    let mut left: usize = pieces.iter().map(|piece| piece.len()).sum();
    for piece in pieces {
        answers.feed(piece);
        left -= piece.len();
        if let Some(answer) = answers.next(false)? {
            return Ok(Some((answer, answers.size() + left)));
        }
        assert!(answers.size() <= max_body + MAX_ANSWER_HEAD + piece.len());
    }
    let last = answers.next(true)?;
    Ok(last.map(|answer| (answer, answers.size())))
}

fn read_answer_text(text: &str) -> Result<Option<(Answer, usize)>, Wrong> {
    read_answer(&[text.as_bytes()], false, 10)
}

#[test]
fn whole_answers() {
    let one = |text: &str| {
        let read = read_answer_text(text);
        let Ok(Some((answer, 0))) = read else {
            panic!("{text:?} {read:?}");
        };
        answer
    };
    let answer = one("HTTP/1.1 201 Made it\r\nX-A:  b c \r\nContent-Length: 3\r\n\r\nabc");
    let wanted = Response {
        status: 201,
        headers: vec![("x-a".to_string(), "b c".to_string())],
        body: b"abc".to_vec(),
    };
    assert_eq!(answer.response, wanted);
    assert!(!answer.close);

    let body = |rest: &str| {
        let answer = one(&format!("HTTP/1.1 200 OK\r\n{rest}"));
        (answer.response.body, answer.close)
    };
    let text = |text: &str, close| (text.as_bytes().to_vec(), close);
    assert_eq!(body("content-length: 0\r\n\r\n"), text("", false));
    assert_eq!(body("\r\nabc"), text("abc", true));
    assert_eq!(body("\r\n"), text("", true));
    let twice = "content-length: 3\r\ncontent-length: 3\r\n\r\nabc";
    assert_eq!(body(twice), text("abc", false));
    let chunks = "transfer-encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
    assert_eq!(body(chunks), text("abc", false));
    let both = format!("content-length: 1\r\n{chunks}");
    assert_eq!(body(&both), text("abc", true));
    let closing = "connection: a, Close\r\ncontent-length: 1\r\n\r\na";
    assert_eq!(body(closing), text("a", true));
    assert!(one("HTTP/1.0 200 OK\r\ncontent-length: 1\r\n\r\na").close);
    for first in ["HTTP/1.1 200", "HTTP/1.1 200 ", "HTTP/1.1 200 \u{fc}\t:"] {
        let answer = one(&format!("{first}\r\ncontent-length: 1\r\n\r\na"));
        assert_eq!((answer.response.status, answer.close), (200, false));
    }

    // Some answers have no body, even if they say how long it is.
    let none = |status: u16, only_head: bool| {
        let text = format!("HTTP/1.1 {status} \r\ncontent-length: 1234\r\n\r\nHTTP");
        let (answer, left) = read_answer(&[text.as_bytes()], only_head, 10)
            .unwrap()
            .unwrap();
        assert_eq!((&answer.response.body[..], left), (&b""[..], 4));
        assert!(!answer.close);
    };
    none(200, true);
    none(204, false);
    none(304, false);
    // Others come before the one that counts.
    let early = "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 \r\na: b\r\ncontent-length: 5\r\n\r\n";
    let last = one(&format!(
        "{early}HTTP/1.1 200 OK\r\ncontent-length: 1\r\n\r\na"
    ));
    assert_eq!(last.response.status, 200);
    assert!(last.response.headers.is_empty());
}

#[test]
fn what_is_no_answer() {
    let with = |more: &str| {
        let read = read_answer_text(&format!("HTTP/1.1 200 OK\r\n{more}\r\n"));
        read.expect_err(more)
    };
    let bad = [
        "content-length: 3\r\ncontent-length: 4\r\n",
        "content-length: 3, 3\r\n",
        "content-length: +3\r\n",
        "content-length: \r\n",
        "transfer-encoding: gzip, chunked\r\n",
        "transfer-encoding: chunked\r\ntransfer-encoding: chunked\r\n",
        "transfer-encoding: identity\r\n",
        "x-a: b\r\n c: d\r\n",
        "x-a\r\n",
        "x a: b\r\n",
        "x-a: b\nc: d\r\n",
        "x-a: b\0\r\n",
    ];
    for more in bad {
        assert_eq!(with(more), Wrong::Form, "{more:?}");
    }
    assert_eq!(with("content-length: 11\r\n"), Wrong::BodyTooLarge);
    let chunks = "transfer-encoding: chunked\r\n\r\n";
    assert_eq!(with(&format!("{chunks}b\r\n")), Wrong::BodyTooLarge);
    assert_eq!(with(&format!("{chunks}x\r\n")), Wrong::Form);
    assert_eq!(with("\r\n0123456789"), Wrong::BodyTooLarge);
    let lines = [
        "HTTP/1.1 20 OK",
        "HTTP/1.1 2000",
        "HTTP/1.1 200OK",
        "HTTP/1.1 200 O\rK",
        "HTTP/1.1  200",
        "HTTP/1.1 +20 OK",
        "HTTP/1.1 099 OK",
        "HTTP/1.1 101 Switching",
        "HTTP/1.2 200 OK",
        "HTTP/1.1\t200 OK",
        "HTTP/1.1",
        "HTTP/2 200 OK",
        "http/1.1 200 OK",
        "\r\nHTTP/1.1 200 OK",
        "HTTP/1.0 200 OK\r\ntransfer-encoding: chunked",
    ];
    for line in lines {
        let read = read_answer_text(&format!("{line}\r\n\r\n"));
        assert_eq!(read, Err(Wrong::Form), "{line:?}");
    }
    // Something else is found out at once, even without the end of a line.
    let mut answers = Answers::new(false, 10);
    assert!(answers.is_empty());
    answers.feed(b"HTT");
    assert!(!answers.is_empty());
    assert_eq!(answers.next(false), Ok(None));
    answers.feed(b"X");
    assert_eq!(answers.next(false), Err(Wrong::Form));

    let body = |kind: &str, body: &[u8]| {
        let head = format!("HTTP/1.1 200 OK\r\n{kind}\r\n");
        let answer = read_answer(&[head.as_bytes(), body], false, 10);
        answer.map(|found| found.expect("it is whole").0.response.body)
    };
    for kind in KINDS_OF_TEXT {
        let kind = format!("content-type: {kind}\r\n");
        assert_eq!(body(&kind, "ü".as_bytes()), Ok("ü".into()));
        assert_eq!(body(&kind, b"\xc3\xc3"), Err(Wrong::NoText));
    }
    for kind in OTHER_KINDS {
        let kind = format!("content-type: {kind}\r\n");
        assert_eq!(body(&kind, b"\xc3\xc3"), Ok(b"\xc3\xc3".to_vec()));
    }
    assert_eq!(body("", b"\xc3\xc3"), Ok(b"\xc3\xc3".to_vec()));

    let start = "HTTP/1.1 200 OK\r\nx: ";
    let most = MAX_ANSWER_HEAD - start.len() - "\r\n\r\n".len();
    let read = |size: usize| {
        let text = format!("{start}{}\r\n\r\n", "x".repeat(size));
        read_answer_text(&text).map(|_| ())
    };
    assert_eq!(read(most), Ok(()));
    assert_eq!(read(most + 1), Err(Wrong::HeadTooLarge));

    // What ends too early is no answer.
    let whole = "HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\nabc";
    for size in 0..whole.len() {
        assert_eq!(read_answer_text(&whole[..size]), Ok(None));
    }
}

#[test]
fn however_an_answer_is_written() {
    let (mut large, mut long, mut no_text) = (0, 0, 0);
    for number in 0..40_000 {
        let mut random = Random::new(number);
        let only_head = random.percent(10);
        let mut response = answer(&mut random);
        if only_head {
            response.body.clear();
        }
        let written = written_answer(&response, only_head, &mut random);
        let mut bytes = written.bytes;
        let next = if written.ends { 0 } else { random.below(20) };
        bytes.extend(&b"HTTP/1.1 200 OK\r\n\r\n"[..next]);
        let found = read_answer(&pieces(&bytes, &mut random), only_head, MAX_BODY);
        let has_long = |(_, value): &(String, String)| value.len() > 65_500;
        let wanted = if response.headers.iter().any(has_long) {
            long += 1;
            Err(Wrong::HeadTooLarge)
        } else if response.body.len() > MAX_BODY {
            large += 1;
            Err(Wrong::BodyTooLarge)
        } else if is_no_text(&response.headers, &response.body) {
            no_text += 1;
            Err(Wrong::NoText)
        } else {
            let close = written.close;
            Ok(Some((Answer { response, close }, next)))
        };
        assert_eq!(found, wanted, "{number} {}", bytes.escape_ascii());
    }
    let all = [large, long, no_text];
    assert!(all.iter().all(|count| *count > 100), "{all:?}");
}

#[test]
fn broken_answers_are_the_same_in_any_pieces() {
    let (mut refused, mut accepted) = (0, 0);
    for number in 0..40_000 {
        let mut random = Random::new(number);
        let only_head = random.percent(10);
        let written = written_answer(&answer(&mut random), only_head, &mut random);
        let bytes = broken(written.bytes, &mut random);
        let whole = read_answer(&[&bytes], only_head, MAX_BODY);
        let cut = read_answer(&pieces(&bytes, &mut random), only_head, MAX_BODY);
        assert_eq!(whole, cut, "{number} {}", bytes.escape_ascii());
        refused += usize::from(whole.is_err());
        let Ok(Some((answer, left))) = whole else {
            continue;
        };
        accepted += 1;

        // `httparse` is less strict, but should never see anything else.
        let mut start = 0;
        let (status, headers) = loop {
            let mut headers = [httparse::EMPTY_HEADER; 100];
            let mut other = httparse::Response::new(&mut headers);
            let Ok(httparse::Status::Complete(size)) = other.parse(&bytes[start..]) else {
                panic!("{number} only we accept {}", bytes.escape_ascii());
            };
            start += size;
            if other.code.unwrap() >= 200 {
                let headers = other.headers.iter().map(|header| {
                    let value = String::from_utf8_lossy(header.value);
                    let value = value.trim_matches([' ', '\t']).to_string();
                    (header.name.to_ascii_lowercase(), value)
                });
                break (other.code.unwrap(), headers.collect::<Headers>());
            }
        };
        assert_eq!(status, answer.response.status, "{number}");
        let mut kept = headers.clone();
        kept.retain(|(name, _)| !cns_vm::is_about_the_message(name));
        assert_eq!(kept, answer.response.headers, "{number}");
        // Without chunks, the body is what comes next.
        let body = &answer.response.body[..];
        if !headers.iter().any(|(name, _)| name == "transfer-encoding") {
            assert_eq!(&bytes[start..bytes.len() - left], body, "{number}");
        }
    }
    assert!(
        refused > 10_000 && accepted > 10_000,
        "{refused} {accepted}"
    );
}

/// What we send, our server understands.
#[test]
fn requests_go_out() {
    for number in 0..5_000 {
        let mut random = Random::new(number);
        let mut request = request(&mut random);
        let bytes = http1::request(&request);
        assert_eq!(bytes.len() - request.body.len(), {
            let has_length =
                !request.body.is_empty() || ["POST", "PUT"].contains(&&*request.method);
            let length = format!("content-length: {}\r\n", request.body.len());
            request.head_size() + if has_length { length.len() } else { 0 }
        });
        let only_head = request.method == "HEAD";
        if only_head {
            request.method = "GET".to_string();
        }
        let is_long = request
            .headers
            .iter()
            .any(|(_, value)| value.len() > 15_000);
        if is_long || is_no_text(&request.headers, &request.body) {
            continue;
        }
        let found = read(&pieces(&bytes, &mut random), 1_000_000);
        let wanted = Message {
            request,
            close: false,
            only_head,
        };
        assert_eq!(found.messages, [wanted], "{number}");
        assert!(found.is_empty);
    }
}
