//! Random requests, and the many ways to write each of them.

use cns_vm::Request;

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
    for _ in 0..random.below(5) {
        let (name, value) = (random.pick(&names), random.pick(&values));
        headers.push((name.to_string(), value.to_string()));
    }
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
    let bodies = [
        "x",
        "{\"a\": [1, 2.50]}",
        "ü€🎉",
        "\r\n\r\n",
        "0\r\n\r\nGET / HTTP/1.1\r\nhost: a\r\n\r\n",
        "\0\u{1}\t\u{7f}",
    ];
    let mut body = String::new();
    if random.percent(50) {
        body = random.pick(&bodies).repeat(1 + random.below(30));
    } else if random.percent(5) {
        body = "ü".repeat(MAX_BODY / 2 + random.below(3));
    } else if random.percent(5) {
        body = "large ".repeat(MAX_BODY);
    }
    Request {
        method: random.pick(&methods).to_string(),
        url,
        headers,
        body,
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
    for (name, value) in &request.headers {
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
    if !is_chunked {
        out.extend(request.body.bytes());
        return out;
    }
    let mut rest = request.body.as_bytes();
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
    out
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
