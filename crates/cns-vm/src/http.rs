//! What HTTP allows in requests, responses and URLs.

use std::fmt;

use crate::TrapKind;

/// Names and values. In a message that was checked, names are in small letters.
pub type Headers = Vec<(String, String)>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// All of it where a program sends it, and from the path on where it arrives.
    pub url: String,
    pub headers: Headers,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
}

/// Where a request goes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Address {
    /// True for `https`.
    pub secure: bool,
    /// In small letters. An IPv6 address has its brackets.
    pub host: String,
    pub port: u16,
}

/// Why a request got no response. Programs know this as `http.Error`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendError {
    /// The other side has not seen it.
    NotSent(String),
    /// The other side may have seen it.
    NoAnswer(String),
    BadAnswer(String),
}

impl SendError {
    /// Which variant it is, and the String that comes with it.
    pub(crate) fn parts(&self) -> (i64, &str) {
        match self {
            SendError::NotSent(why) => (0, why),
            SendError::NoAnswer(why) => (1, why),
            SendError::BadAnswer(why) => (2, why),
        }
    }

    /// For an answer with more than `MAX_ANSWER_HEAD`.
    pub fn head_too_large() -> SendError {
        let most = MAX_ANSWER_HEAD >> 10;
        let why = format!("the answer has more than {most} KiB before the body");
        SendError::BadAnswer(why)
    }

    /// For an answer that is not `is_what_it_says`.
    pub fn not_text() -> SendError {
        SendError::BadAnswer("the body of the answer is not UTF-8".to_string())
    }
}

/// How many bytes there can be before the body of a request.
pub const MAX_HEAD: usize = 16 << 10;

/// The same for an answer. Some set many cookies, or say at length what a browser may do.
pub const MAX_ANSWER_HEAD: usize = 64 << 10;

/// These say where a message ends and what happens to the connection. If a program
/// could set them, they could be wrong. It does not get to see them either.
const ABOUT_THE_MESSAGE: &[&str] = &[
    "connection",
    "content-length",
    "expect",
    "keep-alive",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

impl Request {
    /// Checks a request that a program wants to send, and leaves in it what the
    /// other side gets to see.
    pub fn prepare(&mut self) -> Result<Address, String> {
        check_method(&self.method)?;
        check_headers(&mut self.headers)?;
        let (address, url) = split_url(&self.url)?;
        self.url = url;
        let host = ("host".to_string(), address.to_string());
        self.headers.insert(0, host);
        Ok(address)
    }

    /// The bytes before the body.
    pub fn head_size(&self) -> usize {
        self.method.len() + self.url.len() + "  HTTP/1.1\r\n".len() + size(&self.headers)
    }
}

/// How many bytes headers have, with the empty line after them.
fn size(headers: &Headers) -> usize {
    let headers = headers.iter();
    let headers = headers.map(|(name, value)| name.len() + value.len() + ": \r\n".len());
    headers.sum::<usize>() + "\r\n".len()
}

/// As in the header `host`.
impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Address { secure, host, port } = self;
        match (secure, port) {
            (true, 443) | (false, 80) => f.write_str(host),
            _ => write!(f, "{host}:{port}"),
        }
    }
}

impl Response {
    pub fn empty(status: u16) -> Response {
        Response {
            status,
            headers: Headers::new(),
            body: Vec::new(),
        }
    }

    /// About how many bytes there are before the body.
    pub fn head_size(&self) -> usize {
        "HTTP/1.1 200 \r\n".len() + size(&self.headers)
    }

    /// Checks what a program wants to answer.
    pub fn new(status: i64, mut headers: Headers, body: Vec<u8>) -> Result<Response, String> {
        // Those below 200 announce another response.
        let known = u16::try_from(status).ok();
        let known = known.filter(|status| (200..=599).contains(status));
        let status = known.ok_or(format!("a response cannot have the status {status}"))?;
        if [204, 304].contains(&status) && !body.is_empty() {
            return Err(format!("a response with the status {status} has no body"));
        }
        check_headers(&mut headers)?;
        Ok(Response {
            status,
            headers,
            body,
        })
    }
}

/// False if the headers say that the body is text in UTF-8, and it is not. A program gets anything else as
/// it is, as Bytes. Names of headers are in small letters here.
pub fn is_what_it_says(headers: &Headers, body: &[u8]) -> bool {
    let kind = headers.iter().find(|(name, _)| name == "content-type");
    !kind.is_some_and(|(_, kind)| is_utf8(kind)) || str::from_utf8(body).is_ok()
}

/// Whether a `content-type` stands for text in UTF-8. Most say nothing about how it is written, as nearly
/// all of it is.
fn is_utf8(kind: &str) -> bool {
    let kind = kind.to_ascii_lowercase();
    let mut parts = kind.split(';').map(str::trim);
    let name = parts.next().unwrap_or_default();
    let is_text = name.starts_with("text/")
        || ["+json", "+xml"].iter().any(|end| name.ends_with(end))
        || [
            "application/json",
            "application/xml",
            "application/javascript",
            "application/x-www-form-urlencoded",
        ]
        .contains(&name);
    let written = parts.find_map(|part| part.strip_prefix("charset="));
    let written = written.map_or("utf-8", |name| name.trim_matches('"'));
    is_text && ["utf-8", "utf8", "us-ascii"].contains(&written)
}

/// Whether a request can have this method.
pub fn is_method(method: &str) -> bool {
    let is_fit = |c: char| c.is_ascii_uppercase() || c == '-';
    !method.is_empty() && method.chars().all(is_fit)
}

/// Whether a header can have this name.
pub fn is_header_name(name: &str) -> bool {
    let is_fit = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
    !name.is_empty() && name.chars().all(is_fit)
}

/// The first character in the value of a header that cannot be there.
pub fn wrong_in_header(value: &str) -> Option<char> {
    value.chars().find(|&c| c.is_control() && c != '\t')
}

/// Whether a header, with its name in small letters, is only about how the message is
/// sent.
pub fn is_about_the_message(name: &str) -> bool {
    ABOUT_THE_MESSAGE.contains(&name)
}

fn check_method(method: &str) -> Result<(), String> {
    match is_method(method) {
        true => Ok(()),
        false => Err(format!(
            "`{}` is not a method; they are in capitals, as in `GET`",
            shown(method)
        )),
    }
}

/// Also brings them into the form in which they arrive.
fn check_headers(headers: &mut Headers) -> Result<(), String> {
    for (name, value) in headers {
        if !is_header_name(name) {
            return Err(format!("`{}` cannot be the name of a header", shown(name)));
        }
        name.make_ascii_lowercase();
        if name == "host" || is_about_the_message(name) {
            return Err(format!("a program cannot set the header `{name}` itself"));
        }
        if let Some(c) = wrong_in_header(value) {
            return Err(format!(
                "the header `{name}` cannot contain `{}`",
                c.escape_default()
            ));
        }
        let trimmed = value.trim_matches([' ', '\t']);
        if trimmed.len() < value.len() {
            *value = trimmed.to_string();
        }
    }
    Ok(())
}

/// Text for an error, which may come from outside.
fn shown(text: &str) -> String {
    const MOST: usize = 40;
    let short: String = text.chars().take(MOST).collect();
    let dots = if short.len() < text.len() { "..." } else { "" };
    format!("{}{dots}", short.escape_debug())
}

/// Where a URL leads, and what to ask for there.
fn split_url(url: &str) -> Result<(Address, String), String> {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let secure = scheme.eq_ignore_ascii_case("https");
    if !secure && !scheme.eq_ignore_ascii_case("http") {
        return Err(format!(
            "the URL `{}` does not start with `http://` or `https://`",
            shown(url)
        ));
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (place, rest) = rest.split_at(end);
    if place.contains('@') {
        // It would end up in logs.
        return Err("a URL cannot contain a name or password here".to_string());
    }
    let after_host = place.rfind(']').map_or(0, |end| end + 1);
    let (host, port) = match place[after_host..].find(':') {
        Some(at) => (
            &place[..after_host + at],
            Some(&place[after_host + at + 1..]),
        ),
        None => (place, None),
    };
    let numbers = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    let is_host = match numbers {
        Some(numbers) => numbers.parse::<std::net::Ipv6Addr>().is_ok(),
        None => {
            let is_fit = |c: char| c.is_ascii_alphanumeric() || "-._".contains(c);
            !host.is_empty() && host.chars().all(is_fit)
        }
    };
    if !is_host {
        return Err(format!(
            "`{}` cannot be the name of a computer",
            shown(host)
        ));
    }
    let port = match port {
        Some(port) => {
            let digits = port.chars().all(|c| c.is_ascii_digit());
            let known = port.parse().ok().filter(|&port: &u16| digits && port > 0);
            known.ok_or(format!("there is no port `{}`", shown(port)))?
        }
        None if secure => 443,
        None => 80,
    };
    let rest = rest.split('#').next().unwrap_or_default();
    check_target(rest)?;
    let slash = if rest.starts_with('/') { "" } else { "/" };
    let address = Address {
        secure,
        host: host.to_ascii_lowercase(),
        port,
    };
    Ok((address, format!("{slash}{rest}")))
}

/// Checks what is in a URL after the host.
pub fn check_target(target: &str) -> Result<(), String> {
    let is_fit = |c: char| c.is_ascii_graphic() && !"\"<>\\^`{|}#".contains(c);
    if let Some(c) = target.chars().find(|&c| !is_fit(c)) {
        return Err(format!(
            "a URL cannot contain `{}`; `http.encode` makes any text fit",
            c.escape_debug()
        ));
    }
    match decode(target, false) {
        Some(_) => Ok(()),
        None => Err("the URL has a `%` that does not stand for text".to_string()),
    }
}

/// The path of a URL, and what comes after the `?`.
fn path_and_query(url: &str) -> (&str, &str) {
    let rest = match url.split_once("://") {
        Some((scheme, rest))
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
        {
            &rest[rest.find(['/', '?', '#']).unwrap_or(rest.len())..]
        }
        _ => url,
    };
    let rest = rest.split('#').next().unwrap_or_default();
    rest.split_once('?').unwrap_or((rest, ""))
}

/// The path without what comes after the `?`, for messages.
pub fn path(url: &str) -> &str {
    path_and_query(url).0
}

/// What is between the slashes of a path, in the text that is meant.
pub fn parts(url: &str) -> impl Iterator<Item = String> {
    let (path, _) = path_and_query(url);
    let path = path.strip_prefix('/').unwrap_or(path);
    let parts = (!path.is_empty()).then(|| path.split('/'));
    parts.into_iter().flatten().map(|part| meant(part, false))
}

/// The value for a name behind the `?`.
pub fn query(url: &str, name: &str) -> Option<String> {
    let (_, query) = path_and_query(url);
    let mut pairs = query.split('&').filter(|pair| !pair.is_empty());
    pairs.find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (meant(key, true) == name).then(|| meant(value, true))
    })
}

/// Whether a request is for this method and path, in which `_` is any one part.
pub fn fits(method: &str, url: &str, wanted: &str, path: &str) -> Result<bool, TrapKind> {
    check_method(wanted).map_err(TrapKind::NotHttp)?;
    let wrong = |why: &str| {
        let path = shown(path);
        Err(TrapKind::NotHttp(format!(
            "no path is like `{path}`; {why}"
        )))
    };
    let Some(inside) = path.strip_prefix('/') else {
        return wrong("they start with `/`");
    };
    if path.contains(['?', '#']) {
        return wrong("what comes after it is not a part of it");
    }
    if path.contains('%') {
        return wrong("write the text that is meant, without `%`");
    }
    if method != wanted {
        return Ok(false);
    }
    let wanted = (!inside.is_empty()).then(|| inside.split('/'));
    let mut wanted = wanted.into_iter().flatten();
    let mut parts = parts(url);
    loop {
        match (parts.next(), wanted.next()) {
            (None, None) => return Ok(true),
            (Some(part), Some("_")) if !part.is_empty() => {}
            (Some(part), Some(wanted)) if wanted != "_" && part == wanted => {}
            _ => return Ok(false),
        }
    }
}

/// The text that a part of a URL stands for. If it stands for none, that is what
/// it is.
fn meant(text: &str, in_query: bool) -> String {
    decode(text, in_query).unwrap_or_else(|| text.to_string())
}

/// Puts what `%20` and the like stand for in their place. After the `?`, `+` is a
/// space as well.
fn decode(text: &str, in_query: bool) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [byte, after @ ..] = rest {
        rest = after;
        bytes.push(match byte {
            b'%' => {
                let (digits, after) = rest.split_at_checked(2)?;
                rest = after;
                let digit = |byte: u8| char::from(byte).to_digit(16);
                (digit(digits[0])? * 16 + digit(digits[1])?) as u8
            }
            b'+' if in_query => b' ',
            _ => *byte,
        });
    }
    String::from_utf8(bytes).ok()
}

/// Whether a byte means the same everywhere in a URL.
fn is_plain(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~".contains(&byte)
}

/// How long the text is that `encode` makes of this.
pub fn encoded_size(text: &str) -> usize {
    let size = |byte| if is_plain(byte) { 1 } else { 3 };
    text.bytes().map(size).sum()
}

/// Makes text fit for a part of a path, or for a value after the `?`.
pub fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(encoded_size(text));
    for byte in text.bytes() {
        match is_plain(byte) {
            true => encoded.push(char::from(byte)),
            false => encoded += &format!("%{byte:02X}"),
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(url: &str) -> Result<(bool, String, u16, String), String> {
        let mut request = Request {
            method: "GET".to_string(),
            url: url.to_string(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let address = request.prepare()?;
        Ok((address.secure, address.host, address.port, request.url))
    }

    #[test]
    fn urls_are_taken_apart() {
        for (url, secure, host, port, target) in [
            ("http://a.example", false, "a.example", 80, "/"),
            (
                "https://A.example/B/c?d=E#f",
                true,
                "a.example",
                443,
                "/B/c?d=E",
            ),
            ("HTTP://localhost:8080?x", false, "localhost", 8080, "/?x"),
            ("http://[::1]:81/", false, "[::1]", 81, "/"),
            ("http://[::1]", false, "[::1]", 80, "/"),
            (
                "http://127.0.0.1:65535/%C3%A9",
                false,
                "127.0.0.1",
                65535,
                "/%C3%A9",
            ),
            ("http://a/?next=http://b", false, "a", 80, "/?next=http://b"),
        ] {
            let expected = (secure, host.to_string(), port, target.to_string());
            assert_eq!(sent(url), Ok(expected), "{url}");
        }
        for url in [
            "",
            "/stock",
            "a.example/stock",
            "ftp://a",
            "http://",
            "http:///stock",
            "http://a b/",
            "http://é.example/",
            "http://ann:secret@a/",
            "http://a:0/",
            "http://a:65536/",
            "http://a:+80/",
            "http://a:/",
            "http://[::1",
            "http://[]/",
            "http://[a]b/",
            "http://a/b c",
            "http://a/é",
            "http://a/\r\nx: y",
            "http://a/%",
            "http://a/%2",
            "http://a/%zz",
            "http://a/%+1",
            "http://a/%ff",
            "http://a/{id}",
        ] {
            assert!(sent(url).is_err(), "{url}");
        }
    }

    #[test]
    fn any_text_can_be_in_a_url() {
        let texts = [
            "",
            "tea",
            "a/b",
            "caf\u{e9} & tea+milk",
            "100%",
            "?#=&_~",
            "\0\n\u{1f375}",
        ];
        for text in texts {
            let part = encode(text);
            assert_eq!(part.len(), encoded_size(text));
            let url = format!("http://a/x/{part}?other=1&{part}={part}&{part}=2");
            assert!(sent(&url).is_ok(), "{url}");
            assert_eq!(parts(&url).collect::<Vec<_>>(), ["x", text]);
            if !text.is_empty() {
                assert_eq!(query(&url, text).as_deref(), Some(text));
            }
            assert_eq!(query(&url, "none"), None);
        }
        assert_eq!(query("/a?b=c+d%2Be", "b").as_deref(), Some("c d+e"));
        assert_eq!(query("/a?b&c", "c").as_deref(), Some(""));
        assert_eq!(parts("/a+b").next().as_deref(), Some("a+b"));
        // What stands for no text stays what it is.
        assert_eq!(parts("/%zz").next().as_deref(), Some("%zz"));
    }

    #[test]
    fn paths_fit_or_not() {
        let fits = |url: &str, path: &str| fits("GET", url, "GET", path).unwrap();
        for (url, path) in [
            ("/", "/"),
            ("", "/"),
            ("/?a=b", "/"),
            ("https://a.example", "/"),
            ("/stock", "/stock"),
            ("/stock/tea?unit=kg", "/stock/_"),
            ("http://a/stock/tea#x", "/_/tea"),
            ("/a%2Fb/c", "/_/c"),
            ("/caf%C3%A9", "/caf\u{e9}"),
            ("/stock/", "/stock/"),
            ("/a//b", "/a//b"),
        ] {
            assert!(fits(url, path), "{url} {path}");
        }
        for (url, path) in [
            ("/", "/_"),
            ("/stock", "/"),
            ("/stock/", "/stock"),
            ("/stock", "/stock/"),
            ("/stock/", "/stock/_"),
            ("/stock//", "/stock/_/"),
            ("/stock/tea/green", "/stock/_"),
            ("/a%2Fb", "/a/b"),
            ("/Stock", "/stock"),
            ("/stock", "/stoc"),
        ] {
            assert!(!fits(url, path), "{url} {path}");
        }
        assert!(!super::fits("POST", "/", "GET", "/").unwrap());
        for (method, path) in [
            ("get", "/"),
            ("", "/"),
            ("GET ", "/"),
            ("GET", ""),
            ("GET", "stock"),
            ("GET", "/stock?a"),
            ("GET", "/a%20b"),
        ] {
            // Even if the rest does not fit anyway.
            assert!(super::fits("POST", "/", method, path).is_err());
        }
    }

    #[test]
    fn responses_are_checked() {
        let response = |status, name: &str, value: &str, body: &str| {
            let headers = vec![(name.to_string(), value.to_string())];
            Response::new(status, headers, body.as_bytes().to_vec())
        };
        let good = response(200, "X-Kind", " a\tb\u{e9} ", "body").unwrap();
        assert_eq!(good.headers, [("x-kind".into(), "a\tb\u{e9}".into())]);
        assert!(response(204, "a", "", "").is_ok());
        for (status, name, value, body) in [
            (0, "a", "", ""),
            (-200, "a", "", ""),
            (101, "a", "", ""),
            (600, "a", "", ""),
            (65_736, "a", "", ""),
            (204, "a", "", "body"),
            (304, "a", "", "body"),
            (200, "", "", ""),
            (200, "a b", "", ""),
            (200, "a:", "", ""),
            (200, "\u{e9}", "", ""),
            (200, "a", "b\r\nset-cookie: c", ""),
            (200, "a", "\0", ""),
            (200, "Content-Length", "3", ""),
            (200, "transfer-encoding", "chunked", ""),
        ] {
            assert!(
                response(status, name, value, body).is_err(),
                "{status} {name}"
            );
        }
    }
}
