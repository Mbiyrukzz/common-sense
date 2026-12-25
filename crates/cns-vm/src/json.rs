//! Reading and writing JSON.
//!
//! Native programs use this as well, and have other objects than the VM. So whoever uses it says
//! with `MakeJson` how to make what was read, and with `Shown` what there is to write.

use cns_bytecode::Decimal;

use crate::TrapKind;
use crate::decimal;
use crate::text::MakeText;

type Result<T> = std::result::Result<T, TrapKind>;

/// The variants, in the order of the enum of the language.
pub const NULL: i64 = 0;
pub const BOOL: i64 = 1;
pub const NUMBER: i64 = 2;
pub const STRING: i64 = 3;
pub const ARRAY: i64 = 4;
pub const OBJECT: i64 = 5;

/// How deeply lists and objects can be nested in text that is read. Programs go
/// through them with functions that call themselves, and text from outside should
/// not be able to stop those.
const MAX_DEPTH: usize = 128;

/// A value that was read. What is in it was made before.
pub enum Value<M: MakeJson + ?Sized> {
    Null,
    Bool(bool),
    Number(Decimal),
    Text(M::Text),
    List(M::Items),
    Object(M::Fields),
}

/// Makes the lists and objects of a Json.
pub trait MakeJson: MakeText {
    type Items;
    type Fields;

    /// A list with nothing in it.
    fn items(&self) -> Result<Self::Items>;

    fn add(&self, items: &mut Self::Items, value: Value<Self>) -> Result<()>;

    /// An object without fields.
    fn fields(&self) -> Result<Self::Fields>;

    fn has(&self, fields: &Self::Fields, name: &Self::Text) -> bool;

    /// Adds a field with a name that is not there yet.
    fn put(&self, fields: &mut Self::Fields, name: Self::Text, value: Value<Self>) -> Result<()>;
}

/// A Json to write. An `I` goes through a list or an object, and gives a name for each field.
pub enum Shown<'a, I> {
    Null,
    Bool(bool),
    Number(Decimal),
    Text(&'a str),
    List(I),
    Object(I),
}

/// Why text is not JSON, and the byte where that shows.
struct Mistake {
    at: usize,
    what: &'static str,
}

/// What stops reading: a mistake in the text, or a limit of the program.
enum Stop {
    Mistake(Mistake),
    Trap(TrapKind),
}

impl From<TrapKind> for Stop {
    fn from(kind: TrapKind) -> Stop {
        Stop::Trap(kind)
    }
}

/// Reads JSON as RFC 8259 describes it. If it is not, says where and why.
pub fn parse<M: MakeJson>(text: &str, make: &M) -> Result<std::result::Result<Value<M>, String>> {
    let mut reader = Reader { text, at: 0, make };
    let found = reader.value(0).and_then(|value| {
        reader.space();
        match reader.at == text.len() {
            true => Ok(value),
            false => Err(reader.mistake("nothing can follow the value")),
        }
    });
    match found {
        Ok(value) => Ok(Ok(value)),
        Err(Stop::Trap(kind)) => Err(kind),
        Err(Stop::Mistake(Mistake { at, what })) => {
            let before = &text[..at];
            let line = before.matches('\n').count() + 1;
            let start = before.rfind('\n').map_or(0, |at| at + 1);
            let column = before[start..].chars().count() + 1;
            Ok(Err(format!("line {line}, column {column}: {what}")))
        }
    }
}

struct Reader<'a, M> {
    text: &'a str,
    at: usize,
    make: &'a M,
}

impl<'a, M: MakeJson> Reader<'a, M> {
    fn mistake(&self, what: &'static str) -> Stop {
        Stop::Mistake(Mistake { at: self.at, what })
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// Goes past this character if it is the next one.
    fn take(&mut self, wanted: u8) -> bool {
        let found = self.peek() == Some(wanted);
        self.at += usize::from(found);
        found
    }

    fn space(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.at += 1;
        }
    }

    fn value(&mut self, depth: usize) -> std::result::Result<Value<M>, Stop> {
        self.space();
        match self.peek() {
            Some(b'[' | b'{') if depth == MAX_DEPTH => Err(self.mistake("nested too deeply")),
            Some(b'[') => Ok(Value::List(self.list(depth)?)),
            Some(b'{') => Ok(Value::Object(self.object(depth)?)),
            Some(b'"') => Ok(Value::Text(self.string()?)),
            Some(b'-' | b'0'..=b'9') => Ok(Value::Number(self.number()?)),
            _ => {
                let rest = &self.text[self.at..];
                let words = [("null", None), ("true", Some(true)), ("false", Some(false))];
                let found = words.iter().find(|(word, _)| rest.starts_with(word));
                let Some(&(word, value)) = found else {
                    return Err(self.mistake(match rest.is_empty() {
                        true => "the text ends where a value should be",
                        false => "expected a value",
                    }));
                };
                self.at += word.len();
                Ok(value.map_or(Value::Null, Value::Bool))
            }
        }
    }

    fn list(&mut self, depth: usize) -> std::result::Result<M::Items, Stop> {
        let mut list = self.make.items()?;
        self.at += 1;
        self.space();
        if self.take(b']') {
            return Ok(list);
        }
        loop {
            let value = self.value(depth + 1)?;
            self.make.add(&mut list, value)?;
            self.space();
            if self.take(b']') {
                return Ok(list);
            }
            if !self.take(b',') {
                return Err(self.mistake("expected `,` or `]`"));
            }
        }
    }

    fn object(&mut self, depth: usize) -> std::result::Result<M::Fields, Stop> {
        let mut fields = self.make.fields()?;
        self.at += 1;
        self.space();
        if self.take(b'}') {
            return Ok(fields);
        }
        loop {
            self.space();
            if self.peek() != Some(b'"') {
                return Err(self.mistake("expected a name in quotes"));
            }
            let start = self.at;
            let name = self.string()?;
            // Readers differ in which one counts, which has been used to get
            // things past checks.
            if self.make.has(&fields, &name) {
                self.at = start;
                return Err(self.mistake("this name appears twice"));
            }
            self.space();
            if !self.take(b':') {
                return Err(self.mistake("expected `:`"));
            }
            let value = self.value(depth + 1)?;
            self.make.put(&mut fields, name, value)?;
            self.space();
            if self.take(b'}') {
                return Ok(fields);
            }
            if !self.take(b',') {
                return Err(self.mistake("expected `,` or `}`"));
            }
        }
    }

    fn string(&mut self) -> std::result::Result<M::Text, Stop> {
        self.at += 1;
        let start = self.at;
        // The value is never longer than what stands for it.
        let end = self.text.as_bytes()[start..]
            .iter()
            .position(|&byte| byte == b'"' || byte == b'\\' || byte < b' ')
            .map_or(self.text.len(), |length| start + length);
        self.at = end;
        if self.take(b'"') {
            return Ok(self.make.copy(&self.text[start..end])?);
        }
        let mut value = self.text[start..end].to_string();
        loop {
            self.make.check(value.len())?;
            let start = self.at;
            let next = loop {
                match self.peek() {
                    Some(byte) if byte != b'"' && byte != b'\\' && byte >= b' ' => self.at += 1,
                    next => break next,
                }
            };
            value.push_str(&self.text[start..self.at]);
            match next {
                None => return Err(self.mistake("the text ends within quotes")),
                Some(b'"') => {
                    self.at += 1;
                    return Ok(self.make.text(value.len(), || value)?);
                }
                Some(b'\\') => value.push(self.escaped()?),
                Some(_) => {
                    let what = "this character has to be written as in `\\n` or `\\u0000`";
                    return Err(self.mistake(what));
                }
            }
        }
    }

    /// The character that a `\` and what follows stand for.
    fn escaped(&mut self) -> std::result::Result<char, Stop> {
        let start = self.at;
        let known = self.text.as_bytes().get(start + 1).and_then(|c| {
            Some(match c {
                b'"' | b'\\' | b'/' => char::from(*c),
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                _ => return None,
            })
        });
        if let Some(known) = known {
            self.at += 2;
            return Ok(known);
        }
        let Some(first) = self.unit() else {
            return Err(self.mistake("unknown escape"));
        };
        // Characters that need more than 16 bits are written as two halves.
        let code = match first {
            0xd800..0xdc00 => match self.unit() {
                Some(second @ 0xdc00..0xe000) => {
                    0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00)
                }
                _ => first,
            },
            _ => first,
        };
        char::from_u32(code).ok_or_else(|| {
            self.at = start;
            self.mistake("only half of a character")
        })
    }

    /// Goes past `\u` and four digits.
    fn unit(&mut self) -> Option<u32> {
        let rest = self.text.as_bytes()[self.at..].strip_prefix(b"\\u")?;
        let mut value = 0;
        for &digit in rest.get(..4)? {
            value = value * 16 + char::from(digit).to_digit(16)?;
        }
        self.at += 6;
        Some(value)
    }

    fn digits(&mut self) -> std::result::Result<&'a str, Stop> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        match self.at > start {
            true => Ok(&self.text[start..self.at]),
            false => Err(self.mistake("expected a digit")),
        }
    }

    fn number(&mut self) -> std::result::Result<Decimal, Stop> {
        let start = self.at;
        let negative = self.take(b'-');
        let whole = self.digits()?;
        if whole.len() > 1 && whole.starts_with('0') {
            self.at = start;
            return Err(self.mistake("a number cannot start with 0"));
        }
        let fraction = if self.take(b'.') { self.digits()? } else { "" };
        let mut exponent = 0_i64;
        if self.take(b'e') || self.take(b'E') {
            let down = self.take(b'-');
            if !down {
                self.take(b'+');
            }
            for digit in self.digits()?.bytes() {
                let digit = i64::from(digit - b'0');
                exponent = exponent.saturating_mul(10).saturating_add(digit);
            }
            exponent = if down { -exponent } else { exponent };
        }
        decimal::from_parts(negative, whole, fraction, exponent).ok_or_else(|| {
            self.at = start;
            self.mistake("this number has too many digits")
        })
    }
}

/// Text that is not finished yet.
struct Writer<'a, M> {
    text: String,
    make: &'a M,
}

impl<M: MakeText> Writer<'_, M> {
    fn add(&mut self, part: &str) -> Result<()> {
        let needed = self.text.len() + part.len();
        if needed > self.make.longest() {
            return Err(TrapKind::StringTooLong);
        }
        if needed > self.text.capacity() {
            let wanted = needed.max(2 * self.text.capacity()).max(64);
            self.make.check(wanted)?;
            self.text.reserve_exact(wanted - self.text.len());
        }
        self.text.push_str(part);
        Ok(())
    }

    fn add_string(&mut self, text: &str) -> Result<()> {
        self.add("\"")?;
        let mut rest = text;
        let special = |c: char| c == '"' || c == '\\' || c < ' ';
        while let Some(at) = rest.find(special) {
            self.add(&rest[..at])?;
            // All of these take up one byte.
            let (found, others) = rest[at..].split_at(1);
            match found {
                "\"" => self.add("\\\"")?,
                "\\" => self.add("\\\\")?,
                "\n" => self.add("\\n")?,
                "\r" => self.add("\\r")?,
                "\t" => self.add("\\t")?,
                _ => self.add(&format!("\\u{:04x}", found.as_bytes()[0]))?,
            }
            rest = others;
        }
        self.add(rest)?;
        self.add("\"")
    }
}

/// Writes JSON on one line, without spaces. Programs can nest values more
/// deeply than the native stack can go, so this keeps track of them itself.
pub fn text<'a, I, M>(json: Shown<'a, I>, make: &M) -> Result<M::Text>
where
    I: Iterator<Item = (Option<&'a str>, Shown<'a, I>)>,
    M: MakeText,
{
    /// A list or object that is being written.
    struct Open<I> {
        rest: I,
        is_empty: bool,
        end: &'static str,
    }
    let mut writer = Writer {
        text: String::new(),
        make,
    };
    let mut open: Vec<Open<I>> = Vec::new();
    let mut value = Some(json);
    loop {
        if let Some(value) = value.take() {
            let (start, rest, end) = match value {
                Shown::Null => ("null", None, ""),
                Shown::Bool(true) => ("true", None, ""),
                Shown::Bool(false) => ("false", None, ""),
                Shown::Number(number) => {
                    writer.add(&number.to_string())?;
                    ("", None, "")
                }
                Shown::Text(text) => {
                    writer.add_string(text)?;
                    ("", None, "")
                }
                Shown::List(items) => ("[", Some(items), "]"),
                Shown::Object(fields) => ("{", Some(fields), "}"),
            };
            writer.add(start)?;
            open.extend(rest.map(|rest| Open {
                rest,
                is_empty: true,
                end,
            }));
        }
        let Some(last) = open.last_mut() else {
            break;
        };
        let Some((name, next)) = last.rest.next() else {
            writer.add(last.end)?;
            open.pop();
            continue;
        };
        if !std::mem::replace(&mut last.is_empty, false) {
            writer.add(",")?;
        }
        if let Some(name) = name {
            writer.add_string(name)?;
            writer.add(":")?;
        }
        value = Some(next);
    }
    let text = writer.text;
    make.text(text.len(), || text)
}
