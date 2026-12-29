//! HTTP/1.1 as bytes: takes requests and answers out of them, and writes both. Knows
//! nothing of connections.
//!
//! This is strict where a message could end in more than one place. If a proxy in
//! front of the server sees another end, somebody could hide a second request in the
//! first one.

use cns_vm::http::is_what_it_says;
use cns_vm::{Headers, MAX_ANSWER_HEAD, MAX_HEAD, Request, Response};

/// Takes requests out of what arrives on a connection.
pub struct Reader {
    /// What has arrived and is not used yet.
    bytes: Vec<u8>,
    /// How many of these cannot be the end of what comes before the body.
    seen: usize,
    /// The request of which only the body is missing.
    head: Option<Head>,
    max_body: usize,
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

/// How to find the end of a body.
enum Body {
    /// So many bytes.
    Length(usize),
    Chunks(Chunks),
    /// It ends with the connection.
    Rest,
}

#[derive(Default)]
struct Chunks {
    body: Vec<u8>,
    next: Part,
}

#[derive(Default)]
enum Part {
    #[default]
    Size,
    /// So many bytes, and a line break.
    Data(usize),
    /// Lines like headers, up to an empty one. So many bytes of them were there.
    Trailers(usize),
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
    /// This is no request that a program could get, and is refused with this status.
    /// Where the next one starts is not known.
    Refuse(u16),
}

/// Why a program does not get a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// It is not valid HTTP/1.1, or leaves open where it ends.
    Form,
    HeadTooLarge,
    BodyTooLarge,
    /// The body is not UTF-8, although the headers say so.
    NoText,
}

type Result<T> = std::result::Result<T, Wrong>;

/// How long the line with the size of a chunk can be. It can have more in it, which
/// nobody uses.
const MAX_LINE: usize = 256;

impl Wrong {
    fn status(self) -> u16 {
        match self {
            Wrong::Form | Wrong::NoText => 400,
            Wrong::BodyTooLarge => 413,
            Wrong::HeadTooLarge => 431,
        }
    }
}

impl Reader {
    pub fn new(max_body: usize) -> Self {
        Reader {
            bytes: Vec::new(),
            seen: 0,
            head: None,
            max_body,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// Whether nothing of the next request has arrived yet.
    pub fn is_empty(&self) -> bool {
        self.head.is_none() && self.bytes.is_empty()
    }

    pub fn has_head(&self) -> bool {
        self.head.is_some()
    }

    /// How large the body can become that the request still needs. Gives nothing
    /// if there is no head yet.
    pub fn body_size(&self) -> usize {
        match &self.head {
            None => 0,
            Some(head) => match head.body {
                Body::Length(size) => size,
                _ => self.max_body,
            },
        }
    }

    /// Whether the client has to be told to send the body. Says so once.
    pub fn has_to_go_on(&mut self) -> bool {
        let waits = self.head.as_mut().map(|head| &mut head.waits);
        waits.is_some_and(std::mem::take)
    }

    /// Takes the next request, if all of it is there.
    pub fn step(&mut self) -> Step {
        match self.request() {
            Ok(Some(message)) => Step::Request(Box::new(message)),
            Ok(None) => Step::More,
            Err(wrong) => Step::Refuse(wrong.status()),
        }
    }

    fn request(&mut self) -> Result<Option<Message>> {
        if self.head.is_none() {
            self.head = self.head()?;
        }
        let Some(head) = &mut self.head else {
            return Ok(None);
        };
        let Some(body) = head.body.read(&mut self.bytes, self.max_body)? else {
            return Ok(None);
        };
        let mut head = self.head.take().expect("it was there just now");
        if !is_what_it_says(&head.request.headers, &body) {
            return Err(Wrong::NoText);
        }
        head.request.body = body;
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
            _ => return Err(Wrong::Form),
        }
        let Some(end) = end_of_head(&self.bytes, &mut self.seen, MAX_HEAD)? else {
            return Ok(None);
        };
        let head = Head::new(&self.bytes[..end - 2]);
        self.bytes.drain(..end);
        head.map(Some)
    }
}

/// Takes the answer to one request out of what arrives.
pub struct Answers {
    bytes: Vec<u8>,
    seen: usize,
    /// An answer without its body.
    head: Option<(Answer, Body)>,
    /// True if there will be no body, whatever the answer says.
    only_head: bool,
    max_body: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub response: Response,
    /// True if the connection cannot be used for another request.
    pub close: bool,
}

impl Answers {
    pub fn new(only_head: bool, max_body: usize) -> Self {
        Answers {
            bytes: Vec::new(),
            seen: 0,
            head: None,
            only_head,
            max_body,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// Whether nothing has arrived that was not taken.
    pub fn is_empty(&self) -> bool {
        self.head.is_none() && self.bytes.is_empty()
    }

    /// How many bytes this keeps.
    pub fn size(&self) -> usize {
        let chunks = match &self.head {
            Some((_, Body::Chunks(chunks))) => chunks.body.len(),
            _ => 0,
        };
        self.bytes.len() + chunks
    }

    /// Takes the answer, if all of it is there. `is_end` says that nothing else will come.
    pub fn next(&mut self, is_end: bool) -> Result<Option<Answer>> {
        while self.head.is_none() {
            const START: &[u8] = b"HTTP/1.";
            if !self.bytes.starts_with(START) && !START.starts_with(&self.bytes) {
                // There may never be the end of a line.
                return Err(Wrong::Form);
            }
            let end = end_of_head(&self.bytes, &mut self.seen, MAX_ANSWER_HEAD)?;
            let Some(end) = end else {
                return Ok(None);
            };
            let head = answer_head(&self.bytes[..end - 2], self.only_head)?;
            self.bytes.drain(..end);
            // Some only say that the answer will come.
            if head.0.response.status >= 200 {
                self.head = Some(head);
            }
        }
        let (_, body) = self.head.as_mut().expect("it is there now");
        if matches!(body, Body::Rest) && is_end {
            *body = Body::Length(self.bytes.len());
        }
        let Some(body) = body.read(&mut self.bytes, self.max_body)? else {
            return Ok(None);
        };
        let (mut answer, _) = self.head.take().expect("it was there just now");
        if !is_what_it_says(&answer.response.headers, &body) {
            return Err(Wrong::NoText);
        }
        answer.response.body = body;
        Ok(Some(answer))
    }
}

/// Where the lines before a body end, with the empty one after them. `seen` says how
/// many bytes were there before without that.
fn end_of_head(bytes: &[u8], seen: &mut usize, max: usize) -> Result<Option<usize>> {
    let most = bytes.len().min(max);
    while let Some(at) = next_break(&bytes[..most], *seen)? {
        *seen = at;
        if bytes[..at].ends_with(b"\r\n\r\n") {
            *seen = 0;
            return Ok(Some(at));
        }
    }
    match most == max {
        true => Err(Wrong::HeadTooLarge),
        false => Ok(None),
    }
}

impl Body {
    /// Takes all of it, once it is there.
    fn read(&mut self, bytes: &mut Vec<u8>, max: usize) -> Result<Option<Vec<u8>>> {
        let body = match self {
            Body::Length(size) if *size > max => return Err(Wrong::BodyTooLarge),
            Body::Length(size) if bytes.len() < *size => return Ok(None),
            Body::Length(size) if bytes.len() == *size => std::mem::take(bytes),
            Body::Length(size) => bytes.drain(..*size).collect(),
            Body::Chunks(chunks) => match chunks.read(bytes, max)? {
                true => std::mem::take(&mut chunks.body),
                false => return Ok(None),
            },
            Body::Rest if bytes.len() > max => return Err(Wrong::BodyTooLarge),
            Body::Rest => return Ok(None),
        };
        if bytes.is_empty() {
            // Most connections wait for a long time after this.
            *bytes = Vec::new();
        }
        Ok(Some(body))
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
        _ => Err(Wrong::Form),
    }
}

impl Chunks {
    /// Takes as much as possible. Gives true if that was all of the body.
    fn read(&mut self, bytes: &mut Vec<u8>, max: usize) -> Result<bool> {
        let mut at = 0;
        let is_done = loop {
            match self.next {
                Part::Size => {
                    let Some(end) = next_break(bytes, at)? else {
                        // One more could belong to the line break.
                        if bytes.len() - at > MAX_LINE + 1 {
                            return Err(Wrong::Form);
                        }
                        break false;
                    };
                    let size = chunk_size(&bytes[at..end - 2])?;
                    if size > max - self.body.len() {
                        return Err(Wrong::BodyTooLarge);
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
                        _ => return Err(Wrong::Form),
                    }
                    self.next = Part::Size;
                }
                Part::Trailers(size) => {
                    let limit = at + MAX_HEAD - size;
                    let most = bytes.len().min(limit);
                    let Some(end) = next_break(&bytes[..most], at)? else {
                        match most == limit {
                            true => return Err(Wrong::HeadTooLarge),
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
        return Err(Wrong::Form);
    }
    let digits = std::str::from_utf8(digits).expect("only ASCII digits");
    usize::from_str_radix(digits, 16).map_err(|_| Wrong::BodyTooLarge)
}

/// The name and value in a line, with the name in small letters.
fn header(line: &[u8]) -> Result<(String, String)> {
    let line = std::str::from_utf8(line).map_err(|_| Wrong::Form)?;
    let (name, value) = line.split_once(':').ok_or(Wrong::Form)?;
    // This also finds a line that goes on with the one before, and a space before
    // the `:`. Both have been used to hide something.
    if !cns_vm::is_header_name(name) || cns_vm::wrong_in_header(value).is_some() {
        return Err(Wrong::Form);
    }
    let value = value.trim_matches([' ', '\t']);
    Ok((name.to_ascii_lowercase(), value.to_string()))
}

impl Head {
    fn new(text: &[u8]) -> Result<Head> {
        let mut lines = lines(text);
        let first = lines.next().unwrap_or_default();
        let first = std::str::from_utf8(first).map_err(|_| Wrong::Form)?;
        let mut parts = first.split(' ');
        let (Some(method), Some(target), Some(version), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(Wrong::Form);
        };
        let is_old = version == "HTTP/1.0";
        if !cns_vm::is_method(method) || !(is_old || version == "HTTP/1.1") {
            return Err(Wrong::Form);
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
                "connection" => close |= is_closing(&value),
                "expect" => waits = value.eq_ignore_ascii_case("100-continue"),
                _ => {}
            }
            if !cns_vm::is_about_the_message(&name) {
                headers.push((name, value));
            }
        }
        if hosts > 1 || (hosts == 0 && !is_old) {
            return Err(Wrong::Form);
        }
        let body = match (&lengths[..], &codings[..]) {
            ([], []) => Body::Length(0),
            (&[size], []) => Body::Length(size),
            ([], [coding]) if coding == "chunked" && !is_old => Body::Chunks(Chunks::default()),
            // Two of them, or one that is not clear.
            _ => return Err(Wrong::Form),
        };
        let only_head = method == "HEAD";
        let method = if only_head { "GET" } else { method };
        Ok(Head {
            request: Request {
                method: method.to_string(),
                url,
                headers,
                body: Vec::new(),
            },
            close,
            only_head,
            waits: waits && !is_old,
            body,
        })
    }
}

/// The lines before the body of an answer, and how to find its end.
fn answer_head(text: &[u8], only_head: bool) -> Result<(Answer, Body)> {
    let mut lines = lines(text);
    let first = lines.next().unwrap_or_default();
    // After the status comes a text that nobody needs. It can even be missing.
    let (first, text) = first.split_at_checked(12).ok_or(Wrong::Form)?;
    let (version, status) = first.split_at(9);
    let is_old = version == b"HTTP/1.0 ";
    // Others may see the end of the line at a lone `\r`.
    let is_text = |&byte: &u8| byte == b'\t' || !byte.is_ascii_control();
    let text_is_fine = matches!(text, [] | [b' ', ..]) && text.iter().all(is_text);
    if !(is_old || version == b"HTTP/1.1 ") || !text_is_fine {
        return Err(Wrong::Form);
    }
    let digits = status.iter().all(u8::is_ascii_digit);
    let status = status
        .iter()
        .fold(0, |status, digit| status * 10 + u16::from(digit & 15));
    // The 101 is for something else than HTTP, which only comes if one asks for it.
    if !digits || status < 100 || status == 101 {
        return Err(Wrong::Form);
    }

    let mut headers = Headers::new();
    let (mut lengths, mut codings) = (Vec::new(), Vec::new());
    let mut close = is_old;
    for line in lines {
        let (name, value) = header(line)?;
        match name.as_str() {
            "content-length" => lengths.push(value.clone()),
            "transfer-encoding" => codings.push(value.to_ascii_lowercase()),
            "connection" => close |= is_closing(&value),
            _ => {}
        }
        if !cns_vm::is_about_the_message(&name) {
            headers.push((name, value));
        }
    }
    let has_none = only_head || status < 200 || [204, 304].contains(&status);
    let body = match (&lengths[..], &codings[..]) {
        _ if has_none => Body::Length(0),
        // Some send a length as well. The chunks count then, but whoever sends that
        // could mean something else.
        (_, [coding]) if coding == "chunked" && !is_old => {
            close |= !lengths.is_empty();
            Body::Chunks(Chunks::default())
        }
        ([], []) => {
            close = true;
            Body::Rest
        }
        ([first, others @ ..], []) if others.iter().all(|other| other == first) => {
            Body::Length(length(first)?)
        }
        _ => return Err(Wrong::Form),
    };
    let mut response = Response::empty(status);
    response.headers = headers;
    Ok((Answer { response, close }, body))
}

/// The lines in what comes before a body, each of which has its line break. That is
/// always two bytes.
fn lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let lines = text.split_inclusive(|&byte| byte == b'\n');
    lines.map(|line| &line[..line.len() - 2])
}

/// Whether the header `connection` says that this message is the last one.
fn is_closing(value: &str) -> bool {
    let mut wishes = value.split(',').map(str::trim);
    wishes.any(|wish| wish.eq_ignore_ascii_case("close"))
}

fn length(value: &str) -> Result<usize> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Wrong::Form);
    }
    value.parse().map_err(|_| Wrong::BodyTooLarge)
}

/// The part of a URL from the path on. Proxies are sent all of it.
fn url(target: &str) -> Result<String> {
    if target.contains(|c: char| c.is_control() || c.is_whitespace() || c == '#') {
        return Err(Wrong::Form);
    }
    if target.starts_with('/') {
        return Ok(target.to_string());
    }
    let (scheme, rest) = target.split_once("://").ok_or(Wrong::Form)?;
    if !["http", "https"]
        .iter()
        .any(|known| scheme.eq_ignore_ascii_case(known))
    {
        return Err(Wrong::Form);
    }
    let start = rest.find(['/', '?']).unwrap_or(rest.len());
    let slash = if rest[start..].starts_with('/') {
        ""
    } else {
        "/"
    };
    Ok(format!("{slash}{}", &rest[start..]))
}

/// A request as it goes out.
pub fn request(request: &Request) -> Vec<u8> {
    let Request {
        method,
        url,
        headers,
        body,
    } = request;
    let mut text = format!("{method} {url} HTTP/1.1\r\n");
    for (name, value) in headers {
        text += &format!("{name}: {value}\r\n");
    }
    // Without a length there is no body. Some servers want to be sure of that where one
    // is usual.
    if !body.is_empty() || ["POST", "PUT", "PATCH"].contains(&method.as_str()) {
        text += &format!("content-length: {}\r\n", body.len());
    }
    text += "\r\n";
    let mut bytes = text.into_bytes();
    bytes.extend_from_slice(body);
    bytes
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
    let mut bytes = text.into_bytes();
    if !only_head {
        bytes.extend_from_slice(body);
    }
    bytes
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
