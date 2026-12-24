//! HTTP/1.1 as bytes: takes requests out of them, and writes responses. Knows nothing
//! of connections.
//!
//! This is strict where a message could end in more than one place. If a proxy in
//! front of the server sees another end, somebody could hide a second request in the
//! first one.

use cns_vm::{Headers, MAX_HEAD, Request, Response};

/// Takes requests out of what arrives on a connection.
pub struct Reader {
    /// What has arrived and is not used yet.
    bytes: Vec<u8>,
    /// How many of these cannot be the end of what is looked for.
    seen: usize,
    state: State,
    max_body: usize,
}

/// What comes next.
enum State {
    Head,
    /// So many bytes.
    Length(Head, usize),
    Chunks(Head, Chunks),
}

struct Chunks {
    body: Vec<u8>,
    next: Part,
}

enum Part {
    Size,
    /// So many bytes, and a line break.
    Data(usize),
    /// Lines like headers, up to an empty one. So many bytes of them were there.
    Trailers(usize),
}

/// A request without its body.
struct Head {
    request: Request,
    close: bool,
    only_head: bool,
    /// True if the client only sends the body when it is told to.
    waits: bool,
    body: Body,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Body {
    Length(usize),
    Chunks,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    pub request: Request,
    /// True if the client wants the connection to end after the response.
    pub close: bool,
    /// True if it wants no body.
    pub only_head: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Something is missing.
    More,
    Request(Box<Message>),
    /// This is no request that a program could get. Where the next one starts is
    /// not known.
    Refuse(u16),
}

/// A request is refused with this status.
type Result<T> = std::result::Result<T, u16>;

const BAD: u16 = 400;
const TOO_LARGE: u16 = 413;
const HEAD_TOO_LARGE: u16 = 431;

/// How long the line with the size of a chunk can be. It can have more in it, which
/// nobody uses.
const MAX_LINE: usize = 256;

impl Reader {
    pub fn new(max_body: usize) -> Self {
        Reader {
            bytes: Vec::new(),
            seen: 0,
            state: State::Head,
            max_body,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// Whether nothing of the next request has arrived yet.
    pub fn is_empty(&self) -> bool {
        matches!(self.state, State::Head) && self.bytes.is_empty()
    }

    pub fn has_head(&self) -> bool {
        !matches!(self.state, State::Head)
    }

    /// How large the body can become that the request still needs. Gives nothing
    /// if there is no head yet.
    pub fn body_size(&self) -> usize {
        match &self.state {
            State::Head => 0,
            State::Length(_, size) => *size,
            State::Chunks(..) => self.max_body,
        }
    }

    /// Whether the client has to be told to send the body. Says so once.
    pub fn has_to_go_on(&mut self) -> bool {
        match &mut self.state {
            State::Head => false,
            State::Length(head, _) | State::Chunks(head, _) => std::mem::take(&mut head.waits),
        }
    }

    /// Takes the next request, if all of it is there.
    pub fn next(&mut self) -> Step {
        match self.request() {
            Ok(Some(message)) => Step::Request(Box::new(message)),
            Ok(None) => Step::More,
            Err(status) => Step::Refuse(status),
        }
    }

    fn request(&mut self) -> Result<Option<Message>> {
        if matches!(self.state, State::Head) {
            let Some(head) = self.head()? else {
                return Ok(None);
            };
            self.state = match head.body {
                Body::Length(size) => State::Length(head, size),
                Body::Chunks => {
                    let (body, next) = (Vec::new(), Part::Size);
                    State::Chunks(head, Chunks { body, next })
                }
            };
        }
        let body = match &mut self.state {
            State::Head => unreachable!("the head is there"),
            State::Length(_, size) => match self.bytes.len() >= *size {
                true => self.bytes.drain(..*size).collect(),
                false => return Ok(None),
            },
            State::Chunks(_, chunks) => {
                if !chunks.read(&mut self.bytes, &mut self.seen, self.max_body)? {
                    return Ok(None);
                }
                std::mem::take(&mut chunks.body)
            }
        };
        let (State::Length(mut head, _) | State::Chunks(mut head, _)) =
            std::mem::replace(&mut self.state, State::Head)
        else {
            unreachable!("the head is there");
        };
        if self.bytes.is_empty() {
            // Most connections wait for a long time after this.
            self.bytes = Vec::new();
        }
        head.request.body = String::from_utf8(body).map_err(|_| BAD)?;
        Ok(Some(Message {
            request: head.request,
            close: head.close,
            only_head: head.only_head,
        }))
    }

    /// Takes everything before the body.
    fn head(&mut self) -> Result<Option<Head>> {
        // Some clients send line breaks after a body.
        while self.seen == 0 && self.bytes.starts_with(b"\r\n") {
            self.bytes.drain(..2);
        }
        match self.bytes.first() {
            None | Some(b'\r') if self.bytes.len() < 2 => return Ok(None),
            Some(b'A'..=b'Z' | b'-') => {}
            // For example the start of a TLS connection.
            _ => return Err(BAD),
        }
        let most = self.bytes.len().min(MAX_HEAD);
        while let Some(at) = next_break(&self.bytes[..most], self.seen)? {
            self.seen = at;
            if self.bytes[..at].ends_with(b"\r\n\r\n") {
                let head = Head::new(&self.bytes[..at - 2], self.max_body);
                self.bytes.drain(..at);
                self.seen = 0;
                return head.map(Some);
            }
        }
        match most == MAX_HEAD {
            true => Err(HEAD_TOO_LARGE),
            false => Ok(None),
        }
    }
}

/// The end of the first line that ends after `from`.
fn next_break(bytes: &[u8], from: usize) -> Result<Option<usize>> {
    let Some(at) = bytes[from..].iter().position(|&byte| byte == b'\n') else {
        return Ok(None);
    };
    match (from + at).checked_sub(1).map(|before| bytes[before]) {
        Some(b'\r') => Ok(Some(from + at + 1)),
        // Others may or may not see the end of a line here.
        _ => Err(BAD),
    }
}

impl Chunks {
    /// Takes as much as possible. Gives true if that was all of the body.
    fn read(&mut self, bytes: &mut Vec<u8>, seen: &mut usize, max_body: usize) -> Result<bool> {
        let mut at = 0;
        let is_done = loop {
            match self.next {
                Part::Size => {
                    let Some(end) = next_break(bytes, at)? else {
                        // One more could belong to the line break.
                        if bytes.len() - at > MAX_LINE + 1 {
                            return Err(BAD);
                        }
                        break false;
                    };
                    let size = chunk_size(&bytes[at..end - 2])?;
                    if size > max_body - self.body.len() {
                        return Err(TOO_LARGE);
                    }
                    at = end;
                    self.next = match size {
                        0 => Part::Trailers(0),
                        _ => Part::Data(size),
                    };
                }
                Part::Data(size) => {
                    let taken = size.min(bytes.len() - at);
                    self.body.extend_from_slice(&bytes[at..at + taken]);
                    at += taken;
                    self.next = Part::Data(size - taken);
                    if taken < size {
                        break false;
                    }
                    match bytes[at..] {
                        [b'\r', b'\n', ..] => at += 2,
                        [] | [b'\r'] => break false,
                        _ => return Err(BAD),
                    }
                    self.next = Part::Size;
                }
                Part::Trailers(size) => {
                    let limit = at + MAX_HEAD - size;
                    let most = bytes.len().min(limit);
                    let Some(end) = next_break(&bytes[..most], at)? else {
                        match most == limit {
                            true => return Err(HEAD_TOO_LARGE),
                            false => break false,
                        }
                    };
                    let line = &bytes[at..end - 2];
                    self.next = Part::Trailers(size + end - at);
                    at = end;
                    if line.is_empty() {
                        break true;
                    }
                    header(line)?;
                }
            }
        };
        bytes.drain(..at);
        *seen = 0;
        Ok(is_done)
    }
}

/// The size at the start of a chunk. More can follow after a `;`.
fn chunk_size(line: &[u8]) -> Result<usize> {
    let digits = line.iter().take_while(|byte| byte.is_ascii_hexdigit());
    let (digits, rest) = line.split_at(digits.count());
    let is_text = |&byte: &u8| byte == b'\t' || (b' '..=b'~').contains(&byte);
    let rest_is_fine = match rest.trim_ascii_start() {
        [] => rest.is_empty(),
        [b';', more @ ..] => more.iter().all(is_text),
        _ => false,
    };
    if digits.is_empty() || line.len() > MAX_LINE || !rest_is_fine {
        return Err(BAD);
    }
    let digits = std::str::from_utf8(digits).expect("only ASCII digits");
    usize::from_str_radix(digits, 16).map_err(|_| TOO_LARGE)
}

/// The name and value in a line, with the name in small letters.
fn header(line: &[u8]) -> Result<(String, String)> {
    let line = std::str::from_utf8(line).map_err(|_| BAD)?;
    let (name, value) = line.split_once(':').ok_or(BAD)?;
    // This also finds a line that goes on with the one before, and a space before
    // the `:`. Both have been used to hide something.
    if !cns_vm::is_header_name(name) || cns_vm::wrong_in_header(value).is_some() {
        return Err(BAD);
    }
    let value = value.trim_matches([' ', '\t']);
    Ok((name.to_ascii_lowercase(), value.to_string()))
}

impl Head {
    /// `text` consists of lines. Each has its line break, which is always two bytes.
    fn new(text: &[u8], max_body: usize) -> Result<Head> {
        let lines = text.split_inclusive(|&byte| byte == b'\n');
        let mut lines = lines.map(|line| &line[..line.len() - 2]);
        let first = lines.next().unwrap_or_default();
        let first = std::str::from_utf8(first).map_err(|_| BAD)?;
        let mut parts = first.split(' ');
        let (Some(method), Some(target), Some(version), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(BAD);
        };
        let is_old = version == "HTTP/1.0";
        if !cns_vm::is_method(method) || !(is_old || version == "HTTP/1.1") {
            return Err(BAD);
        }
        let url = url(target)?;

        let mut headers = Headers::new();
        let (mut hosts, mut lengths, mut codings) = (0, Vec::new(), Vec::new());
        // The client can only hope that a server of the old version keeps it open.
        let (mut close, mut waits) = (is_old, false);
        for line in lines {
            let (name, value) = header(line)?;
            match name.as_str() {
                "host" => hosts += 1,
                "content-length" => lengths.push(length(&value)?),
                "transfer-encoding" => codings.push(value.to_ascii_lowercase()),
                "connection" => {
                    let mut wishes = value.split(',').map(str::trim);
                    close |= wishes.any(|wish| wish.eq_ignore_ascii_case("close"));
                }
                "expect" => waits = value.eq_ignore_ascii_case("100-continue"),
                _ => {}
            }
            if !cns_vm::is_about_the_message(&name) {
                headers.push((name, value));
            }
        }
        if hosts > 1 || (hosts == 0 && !is_old) {
            return Err(BAD);
        }
        let body = match (&lengths[..], &codings[..]) {
            ([], []) => Body::Length(0),
            (&[size], []) => Body::Length(size),
            ([], [coding]) if coding == "chunked" && !is_old => Body::Chunks,
            // Two of them, or one that is not clear.
            _ => return Err(BAD),
        };
        if matches!(body, Body::Length(size) if size > max_body) {
            return Err(TOO_LARGE);
        }
        let only_head = method == "HEAD";
        let method = if only_head { "GET" } else { method };
        Ok(Head {
            request: Request {
                method: method.to_string(),
                url,
                headers,
                body: String::new(),
            },
            close,
            only_head,
            waits: waits && !is_old,
            body,
        })
    }
}

fn length(value: &str) -> Result<usize> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(BAD);
    }
    value.parse().map_err(|_| TOO_LARGE)
}

/// The part of a URL from the path on. Proxies are sent all of it.
fn url(target: &str) -> Result<String> {
    if target.contains(|c: char| c.is_control() || c.is_whitespace() || c == '#') {
        return Err(BAD);
    }
    if target.starts_with('/') {
        return Ok(target.to_string());
    }
    let (scheme, rest) = target.split_once("://").ok_or(BAD)?;
    if !["http", "https"]
        .iter()
        .any(|known| scheme.eq_ignore_ascii_case(known))
    {
        return Err(BAD);
    }
    let start = rest.find(['/', '?']).unwrap_or(rest.len());
    let slash = if rest[start..].starts_with('/') {
        ""
    } else {
        "/"
    };
    Ok(format!("{slash}{}", &rest[start..]))
}

/// The answer to a client that waits before it sends a body.
pub const GO_ON: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";

/// A response as it goes out. `now` is by `Clock::now`.
pub fn response(response: &Response, close: bool, only_head: bool, now: i64) -> Vec<u8> {
    let Response {
        status,
        headers,
        body,
    } = response;
    let mut text = format!("HTTP/1.1 {status} {}\r\n", reason(*status));
    let has = |wanted: &str| headers.iter().any(|(name, _)| name == wanted);
    if !has("date") {
        text += &format!("date: {}\r\n", cns_vm::http_time(now));
    }
    for (name, value) in headers {
        text += &format!("{name}: {value}\r\n");
    }
    // These never have a body, and a length would say that they do.
    if ![204, 304].contains(status) {
        text += &format!("content-length: {}\r\n", body.len());
    }
    if close {
        text += "connection: close\r\n";
    }
    text += "\r\n";
    if !only_head {
        text += body;
    }
    text.into_bytes()
}

/// What people call a status. Programs do not look at this.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        // The space before it has to be there anyway.
        _ => "",
    }
}
