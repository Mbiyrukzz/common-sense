//! Random requests and answers, and the many ways to write each of them.

use cns_vm::{Headers, Request, Response};

/// A small deterministic random generator (xorshift), so failures reproduce.
pub struct Random(pub u64);

impl Random {
    /// Similar numbers give sequences that have nothing in common.
    pub fn new(number: usize) -> Random {
        Random((number as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn percent(&mut self, n: usize) -> bool {
        self.below(100) < n
    }

    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

/// How large a body can be.
pub const MAX_BODY: usize = 3_000;

/// As a program that gets it sees it, except that `HEAD` arrives as `GET`. Some have
/// a body that is too large, or too many bytes before it.
pub fn request(random: &mut Random) -> Request {
    let methods = [
        "GET", "GET", "GET", "POST", "POST", "PUT", "DELETE", "HEAD", "M-SEARCH",
    ];
    let parts = [
        "stock",
        "stock",
        "tea",
        "caf%C3%A9",
        "%2F",
        "a+b",
        "",
        "..",
        "_",
        "x%20y",
        "~!$&'()*,;=:@",
        "0",
    ];
    let queries = [
        "a=1",
        "b=x%26y",
        "b",
        "=d",
        "b=2+3",
        "%C3%BC=1",
        "?/",
        "b=%F0%9F%8E%89",
    ];
    let mut url = String::new();
    for _ in 0..1 + random.below(3) {
        url += &format!("/{}", random.pick(&parts));
    }
    for i in 0..random.below(4) {
        url += if i == 0 { "?" } else { "&" };
        url += random.pick(&queries);
    }
    let mut headers = vec![("host".to_string(), "localhost:8080".to_string())];
    headers.extend(some_headers(random));
    if random.percent(50) {
        let status = random.pick(STATUSES);
        headers.push(("x-status".to_string(), status.to_string()));
    }
    if random.percent(3) {
        headers.push((
            "x-long".to_string(),
            "x".repeat(15_000 + random.below(1_000)),
        ));
    } else if random.percent(3) {
        headers.push((
            "x-long".to_string(),
            "x".repeat(16_500 + random.below(4_000)),
        ));
    }
    let body = body(&mut headers, random);
    Request {
        method: random.pick(&methods).to_string(),
        url,
        headers,
        body,
    }
}

fn some_headers(random: &mut Random) -> Headers {
    let names = [
        "accept",
        "x-one",
        "x-two",
        "x-one",
        "cookie",
        "!#$%&'*+-.^_`|~",
        "x_3",
    ];
    let values = [
        "",
        "a",
        "a b\tc",
        "gzip, br;q=0.5",
        "ü € 🎉",
        "a:b: c",
        "\"x\\\"",
        "chunked",
    ];
    let count = random.below(5);
    let headers = (0..count).map(|_| (random.pick(&names), random.pick(&values)));
    headers
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

/// The kinds of content that have to be text in UTF-8.
const TEXTS: [&str; 3] = [
    "text/html",
    "application/json; charset=UTF-8",
    "application/x-www-form-urlencoded",
];

/// Whether the headers promise a text, and the body is none. Nobody has to accept that.
pub fn is_no_text(headers: &Headers, body: &[u8]) -> bool {
    let is_kind =
        |(name, kind): &(String, String)| name == "content-type" && TEXTS.contains(&&**kind);
    headers.iter().any(is_kind) && str::from_utf8(body).is_err()
}

#[allow(dead_code)]
/// How the programs in the tests show a body: as a text if it is one.
pub fn shown(body: &[u8]) -> String {
    match str::from_utf8(body) {
        Ok(text) => text.to_string(),
        Err(_) => body
            .iter()
            .fold("bytes".to_string(), |all, byte| format!("{all} {byte}")),
    }
}

/// Some bodies are any bytes. Then a header can say what they are.
fn body(headers: &mut Headers, random: &mut Random) -> Vec<u8> {
    if random.percent(80) {
        return text(random).into_bytes();
    }
    if random.percent(80) {
        let others = [
            "image/png",
            "application/octet-stream",
            "text/plain; charset=latin1",
            "a",
        ];
        let kind = match random.percent(20) {
            true => random.pick(&TEXTS),
            false => random.pick(&others),
        };
        headers.push(("content-type".to_string(), kind.to_string()));
    }
    let size = random.pick(&[1, 4, 60, MAX_BODY]);
    let size = random.below(size + 1);
    (0..size).map(|_| random.below(256) as u8).collect()
}

fn text(random: &mut Random) -> String {
    let bodies = [
        "x",
        "{\"a\": [1, 2.50]}",
        "ü€🎉",
        "\r\n\r\n",
        "0\r\n\r\nGET / HTTP/1.1\r\nhost: a\r\n\r\n",
        "\0\u{1}\t\u{7f}",
        "HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n",
    ];
    if random.percent(50) {
        random.pick(&bodies).repeat(1 + random.below(30))
    } else if random.percent(5) {
        "ü".repeat(MAX_BODY / 2 + random.below(3))
    } else if random.percent(5) {
        "large ".repeat(MAX_BODY)
    } else {
        String::new()
    }
}

/// As a program gets it. Some have a body that is too large, or too many bytes before it.
pub fn answer(random: &mut Random) -> Response {
    let statuses = [200, 200, 200, 201, 204, 304, 302, 404, 500, 599, 999];
    let mut response = Response::empty(random.pick(&statuses));
    response.headers = some_headers(random);
    if random.percent(3) {
        let size = random.pick(&[60_000, 80_000]) + random.below(100);
        response
            .headers
            .push(("x-long".to_string(), "x".repeat(size)));
    }
    if ![204, 304].contains(&response.status) {
        response.body = body(&mut response.headers, random);
    }
    response
}

/// One of the many ways to write an answer.
pub struct WrittenAnswer {
    pub bytes: Vec<u8>,
    /// True if the connection has to end after it, as nothing else says that this is all.
    pub ends: bool,
    /// True if the connection cannot be used after it.
    pub close: bool,
}

pub fn written_answer(response: &Response, only_head: bool, random: &mut Random) -> WrittenAnswer {
    let mut out = Vec::new();
    while random.percent(10) {
        let early = [
            "HTTP/1.1 100 Continue\r\n\r\n",
            "HTTP/1.1 103 \r\nlink: </a>\r\ncontent-length: 3\r\n\r\n",
        ];
        out.extend(random.pick(&early).bytes());
    }
    let is_old = random.percent(20);
    let version = if is_old { "1.0" } else { "1.1" };
    let reason = random.pick(&[" OK", " Not Found: at all", " ", "", " \u{fc}\t"]);
    out.extend(format!("HTTP/{version} {}{reason}\r\n", response.status).bytes());
    let size = response.body.len().to_string();
    let mut about_the_message = Vec::new();
    let has_none = only_head || [204, 304].contains(&response.status);
    let (mut is_chunked, mut ends) = (false, false);
    let mut close = is_old;
    if has_none {
        // What it says is about a body that is not there.
        if random.percent(50) {
            about_the_message.push(("content-length", "1234"));
        } else if random.percent(30) {
            about_the_message.push(("transfer-encoding", "chunked"));
        }
    } else if !is_old && random.percent(40) {
        is_chunked = true;
        about_the_message.push(("transfer-encoding", random.pick(&["chunked", "Chunked"])));
        if random.percent(10) {
            about_the_message.push(("content-length", "5"));
            close = true;
        }
    } else if random.percent(80) {
        about_the_message.push(("content-length", &size));
        if random.percent(10) {
            about_the_message.push(("content-length", &size));
        }
    } else {
        (ends, close) = (true, true);
    }
    if random.percent(20) {
        let text = random.pick(&["keep-alive", "close", "x, Close"]);
        about_the_message.push(("connection", text));
        close |= text != "keep-alive";
    }
    if random.percent(10) {
        about_the_message.push(("keep-alive", "timeout=5, max=100"));
    }
    write_headers(&mut out, &response.headers, about_the_message, random);
    match is_chunked {
        true => write_chunks(&mut out, &response.body, random),
        false if has_none => {}
        false => out.extend(&response.body),
    }
    WrittenAnswer {
        bytes: out,
        ends,
        close,
    }
}

/// What the header `x-status` can ask for.
pub const STATUSES: &[&str] = &["200", "201", "204", "304", "400", "404", "500", "599"];

/// The bytes of a request, in one of the many ways to write it.
pub fn written(request: &Request, random: &mut Random) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..random.below(20).saturating_sub(17) {
        out.extend(b"\r\n");
    }
    let host = random.pick(&["http://localhost:8080", "HTTPS://x", "", "", "", ""]);
    out.extend(format!("{} {host}{} HTTP/1.1\r\n", request.method, request.url).bytes());
    let mut about_the_message = vec![];
    let is_chunked = random.percent(40);
    let size = request.body.len().to_string();
    if is_chunked {
        about_the_message.push(("transfer-encoding", random.pick(&["chunked", "Chunked"])));
    } else if !request.body.is_empty() || random.percent(20) {
        about_the_message.push(("content-length", &size));
    }
    if random.percent(20) {
        about_the_message.push(("connection", "keep-alive"));
    }
    if random.percent(10) {
        about_the_message.push(("te", "trailers"));
    }
    write_headers(&mut out, &request.headers, about_the_message, random);
    match is_chunked {
        true => write_chunks(&mut out, &request.body, random),
        false => out.extend(&request.body),
    }
    out
}

/// Writes these headers in their order, and the others somewhere between them. Then comes
/// the empty line.
fn write_headers(
    out: &mut Vec<u8>,
    headers: &Headers,
    mut about_the_message: Vec<(&str, &str)>,
    random: &mut Random,
) {
    let mut header = |name: &str, value: &str, random: &mut Random| {
        let mut name = name.to_string();
        match random.below(4) {
            0 => name.make_ascii_uppercase(),
            1 => name[..1].make_ascii_uppercase(),
            _ => {}
        }
        let mut space = || random.pick(&["", " ", " ", " ", "\t", "  \t "]);
        let (before, after) = (space(), space());
        out.extend(format!("{name}:{before}{value}{after}\r\n").bytes());
    };
    for (name, value) in headers {
        while random.percent(40)
            && let Some((name, value)) = about_the_message.pop()
        {
            header(name, value, random);
        }
        header(name, value, random);
    }
    for (name, value) in about_the_message {
        header(name, value, random);
    }
    out.extend(b"\r\n");
}

fn write_chunks(out: &mut Vec<u8>, body: &[u8], random: &mut Random) {
    let mut rest = body;
    while !rest.is_empty() {
        let most = random.pick(&[1, 20, 5_000]);
        let (piece, after) = rest.split_at((1 + random.below(most)).min(rest.len()));
        let zeros = random.pick(&["", "", "", "000"]);
        let more = random.pick(&["", "", "", ";a=b", " ;a=\"b\""]);
        let size = match random.percent(50) {
            true => format!("{:x}", piece.len()),
            false => format!("{:X}", piece.len()),
        };
        out.extend(format!("{zeros}{size}{more}\r\n").bytes());
        out.extend(piece);
        out.extend(b"\r\n");
        rest = after;
    }
    out.extend(
        random
            .pick(&[
                "0\r\n\r\n",
                "0\r\n\r\n",
                "000;x\r\nx-sum: 12\r\nA: \r\n\r\n",
            ])
            .bytes(),
    );
}

/// The same bytes with one or two mistakes.
pub fn broken(mut bytes: Vec<u8>, random: &mut Random) -> Vec<u8> {
    for _ in 0..1 + random.below(2) {
        // Most of what matters is at the start.
        let most = if random.percent(70) {
            bytes.len().min(150)
        } else {
            bytes.len()
        };
        let at = random.below(most.max(1)).min(bytes.len());
        let text = random.pick(&[
            "\r",
            "\n",
            "\r\n",
            "\r\n\r\n",
            " ",
            "\t",
            ":",
            ";",
            "0",
            "9",
            "f",
            "\0",
            "ü",
            "\u{85}",
            "#",
            "content-length: 5\r\n",
            "\r\nContent-Length: 0",
            "\r\ntransfer-encoding: chunked",
            "\r\ntransfer-encoding: gzip, chunked",
            "\r\nhost: b",
            "\r\nconnection: Close",
            " HTTP/1.1",
            "HTTP/1.0 200",
            "HTTP/1.1 100 Continue\r\n\r\n",
            "+",
            "-",
            "chunked",
            ",",
            "0x",
            "99999999999999999999",
        ]);
        let end = (at + random.below(4)).min(bytes.len());
        match random.below(5) {
            0 => bytes.truncate(at),
            1 => drop(bytes.drain(at..end)),
            2 => drop(bytes.splice(at..end, text.bytes())),
            3 => drop(bytes.splice(at..at, text.bytes())),
            _ => {
                let copied = bytes[at..(at + 30).min(bytes.len())].to_vec();
                bytes.splice(at..at, copied);
            }
        }
    }
    bytes
}

/// Cuts bytes into random pieces, most of which are not where a line ends.
pub fn pieces<'a>(bytes: &'a [u8], random: &mut Random) -> Vec<&'a [u8]> {
    let mut rest = bytes;
    let mut out = Vec::new();
    let most = random.pick(&[1, 5, 100, 5_000, 50_000]);
    // Single bytes take long.
    let mut left = 300;
    while !rest.is_empty() {
        let size = if left == 0 {
            rest.len()
        } else {
            1 + random.below(most)
        };
        left = usize::saturating_sub(left, 1);
        let (piece, after) = rest.split_at(size.min(rest.len()));
        out.push(piece);
        rest = after;
    }
    out
}
