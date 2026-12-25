//! Reading and writing JSON.
//!
//! A Json is an enum of the language, and here consists of what the compiler
//! makes of it: which variant it is, and the values of all variants. Those of the
//! other variants are zeros and empty objects.

use std::rc::Rc;

use cns_bytecode::{Decimal, Files, Reg};

use crate::TrapKind;
use crate::decimal;
use crate::heap::{Given, Key, List, Map, Object, Slot, Text, object};
use crate::native::Room;
use crate::text::MakeText;
use crate::word::Word;

type Result<T> = std::result::Result<T, TrapKind>;

/// The variants, in the order of the enum.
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

const WIDTH: Files<usize> = Files {
    words: 4,
    objects: 3,
};

#[derive(Clone)]
pub struct Json {
    /// The variant, a Bool, and the two halves of a Decimal.
    pub words: [Word; WIDTH.words],
    /// A String, a List and a Map.
    pub objects: [Slot; WIDTH.objects],
}

impl Json {
    /// `null`, with empty objects that others can share.
    pub fn null(room: &Room) -> Result<Json> {
        let list = List::new(WIDTH, room.meter)?;
        let map = Map::new(WIDTH, room.meter)?;
        Ok(Json {
            words: [NULL.into(), false.into(), 0.into(), 0.into()],
            objects: [
                room.copy("")?,
                Object::List(list).into(),
                Object::Map(Box::new(map)).into(),
            ],
        })
    }

    fn with_object(mut self, variant: i64, object: Slot) -> Json {
        self.words[0] = variant.into();
        self.objects[(variant - STRING) as usize] = object;
        self
    }

    fn with_number(mut self, number: Decimal) -> Json {
        let [high, low] = number.words();
        self.words = [NUMBER.into(), false.into(), high.into(), low.into()];
        self
    }

    fn with_bool(mut self, value: bool) -> Json {
        self.words[..2].copy_from_slice(&[BOOL.into(), value.into()]);
        self
    }

    /// Hands over the values for an element of a collection.
    fn give<T>(mut self, to: impl FnOnce(Given) -> T) -> T {
        const REGS: [Reg; 7] = [
            Reg::word(0),
            Reg::word(1),
            Reg::word(2),
            Reg::word(3),
            Reg::object(0),
            Reg::object(1),
            Reg::object(2),
        ];
        to(Given {
            words: &self.words,
            objects: &mut self.objects,
            regs: &REGS,
        })
    }
}

/// The field of an object with this name.
pub fn get(map: &Slot, name: &Slot) -> Option<Json> {
    let name = Key::Text(Rc::clone(name.as_ref()?));
    let map = object(map);
    let field = map.next(map.map().find(&name)?)?;
    Some(Json {
        words: std::array::from_fn(|i| field.words[i]),
        objects: std::array::from_fn(|i| field.objects[i].clone()),
    })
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
pub fn parse(text: &str, room: &Room) -> Result<std::result::Result<Json, String>> {
    let mut reader = Reader {
        text,
        at: 0,
        room,
        null: Json::null(room)?,
    };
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

struct Reader<'a> {
    text: &'a str,
    at: usize,
    room: &'a Room<'a>,
    null: Json,
}

impl<'a> Reader<'a> {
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

    fn value(&mut self, depth: usize) -> std::result::Result<Json, Stop> {
        self.space();
        let null = self.null.clone();
        match self.peek() {
            Some(b'[' | b'{') if depth == MAX_DEPTH => Err(self.mistake("nested too deeply")),
            Some(b'[') => {
                let list = self.list(depth)?;
                Ok(null.with_object(ARRAY, Object::List(list).into()))
            }
            Some(b'{') => {
                let map = self.map(depth)?;
                Ok(null.with_object(OBJECT, Object::Map(Box::new(map)).into()))
            }
            Some(b'"') => {
                let text = self.string()?;
                Ok(null.with_object(STRING, Object::Text(text).into()))
            }
            Some(b'-' | b'0'..=b'9') => Ok(null.with_number(self.number()?)),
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
                Ok(match value {
                    Some(value) => null.with_bool(value),
                    None => null,
                })
            }
        }
    }

    fn list(&mut self, depth: usize) -> std::result::Result<List, Stop> {
        let mut list = List::new(WIDTH, self.room.meter)?;
        self.at += 1;
        self.space();
        if self.take(b']') {
            return Ok(list);
        }
        loop {
            let value = self.value(depth + 1)?;
            value.give(|given| list.push(given))?;
            self.space();
            if self.take(b']') {
                return Ok(list);
            }
            if !self.take(b',') {
                return Err(self.mistake("expected `,` or `]`"));
            }
        }
    }

    fn map(&mut self, depth: usize) -> std::result::Result<Map, Stop> {
        let mut map = Map::new(WIDTH, self.room.meter)?;
        self.at += 1;
        self.space();
        if self.take(b'}') {
            return Ok(map);
        }
        loop {
            self.space();
            if self.peek() != Some(b'"') {
                return Err(self.mistake("expected a name in quotes"));
            }
            let start = self.at;
            let key = Key::Text(Rc::new(Object::Text(self.string()?)));
            // Readers differ in which one counts, which has been used to get
            // things past checks.
            if map.find(&key).is_some() {
                self.at = start;
                return Err(self.mistake("this name appears twice"));
            }
            self.space();
            if !self.take(b':') {
                return Err(self.mistake("expected `:`"));
            }
            let value = self.value(depth + 1)?;
            value.give(|given| map.put(key, given))?;
            self.space();
            if self.take(b'}') {
                return Ok(map);
            }
            if !self.take(b',') {
                return Err(self.mistake("expected `,` or `}`"));
            }
        }
    }

    fn string(&mut self) -> std::result::Result<Text, Stop> {
        self.at += 1;
        let start = self.at;
        // The value is never longer than what stands for it.
        let end = self.text.as_bytes()[start..]
            .iter()
            .position(|&byte| byte == b'"' || byte == b'\\' || byte < b' ')
            .map_or(self.text.len(), |length| start + length);
        self.at = end;
        if self.take(b'"') {
            let text = &self.text[start..end];
            self.room.meter.check(text.len())?;
            return Ok(Text::new(text.to_string(), self.room.meter)?);
        }
        let mut value = self.text[start..end].to_string();
        loop {
            self.room.meter.check(value.len())?;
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
                    return Ok(Text::new(value, self.room.meter)?);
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
struct Writer<'a> {
    text: String,
    room: &'a Room<'a>,
}

impl Writer<'_> {
    fn add(&mut self, part: &str) -> Result<()> {
        let needed = self.text.len() + part.len();
        if needed > self.room.max {
            return Err(TrapKind::StringTooLong);
        }
        if needed > self.text.capacity() {
            let wanted = needed.max(2 * self.text.capacity()).max(64);
            self.room.meter.check(wanted)?;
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
pub fn text(json: &Json, room: &Room) -> Result<Slot> {
    /// A list or object that is being written.
    struct Open<'a> {
        of: &'a Object,
        /// Where to look for the next element.
        at: usize,
        end: &'static str,
    }
    let mut writer = Writer {
        text: String::new(),
        room,
    };
    let mut open: Vec<Open> = Vec::new();
    let mut value = Some((&json.words[..], &json.objects[..]));
    loop {
        if let Some((words, objects)) = value.take() {
            match words[0].int() {
                BOOL if words[1].bool() => writer.add("true")?,
                BOOL => writer.add("false")?,
                NUMBER => {
                    let number = Decimal::from_words([words[2].int(), words[3].int()]);
                    writer.add(&number.to_string())?;
                }
                STRING => writer.add_string(object(&objects[0]).str())?,
                variant @ (ARRAY | OBJECT) => {
                    let (index, start, end) = match variant {
                        ARRAY => (1, "[", "]"),
                        _ => (2, "{", "}"),
                    };
                    writer.add(start)?;
                    let of = object(&objects[index]);
                    open.push(Open { of, at: 0, end });
                }
                // Only bytecode that no compiler made can have other variants.
                _ => writer.add("null")?,
            }
        }
        let Some(last) = open.last_mut() else {
            break;
        };
        let Some(element) = last.of.next(last.at) else {
            writer.add(last.end)?;
            open.pop();
            continue;
        };
        if last.at > 0 {
            writer.add(",")?;
        }
        last.at = element.after;
        if let Some(Key::Text(name)) = element.key {
            writer.add_string(name.str())?;
            writer.add(":")?;
        }
        value = Some((element.words, element.objects));
    }
    let text = writer.text;
    Ok(Object::Text(Text::new(text, room.meter)?).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::Meter;

    fn room<T>(memory: usize, run: impl FnOnce(&Room) -> T) -> T {
        let meter = Meter::new(memory);
        let room = Room {
            meter: &meter,
            max: 1_000,
            clock: &crate::SimulatedClock::new(0),
            disk: &crate::NoDisk,
        };
        let result = run(&room);
        assert_eq!(meter.used(), 0, "something was not freed");
        result
    }

    /// What reading and writing makes of some text.
    fn again(source: &str) -> String {
        room(1 << 20, |room| match parse(source, room).unwrap() {
            Ok(json) => object(&text(&json, room).unwrap()).str().to_string(),
            Err(message) => message,
        })
    }

    #[test]
    fn numbers() {
        for (source, expected) in [
            ("0", "0"),
            ("-0", "0"),
            ("0.00", "0.00"),
            ("0e999999999999999999999", "0"),
            ("0e-999999999999999999999", &format!("0.{}", "0".repeat(34))),
            ("-1.50", "-1.50"),
            ("12e2", "1200"),
            ("1.5E+1", "15"),
            ("150e-1", "15.0"),
            ("1e33", &format!("1{}", "0".repeat(33))),
            (
                "9999999999999999999999999999999999",
                "9999999999999999999999999999999999",
            ),
            // Rounded, and to an even digit in the middle.
            (
                "0.33333333333333333333333333333333333333",
                &format!("0.{}", "3".repeat(34)),
            ),
            (
                "1.0000000000000000000000000000000005",
                "1.000000000000000000000000000000000",
            ),
            (
                "1.0000000000000000000000000000000015",
                "1.000000000000000000000000000000002",
            ),
            (
                "1.00000000000000000000000000000000050000000001",
                "1.000000000000000000000000000000001",
            ),
            (
                "99999999999999999999999999999999995e-5",
                "1000000000000000000000000000000.000",
            ),
            ("5e-35", &format!("0.{}", "0".repeat(34))),
            ("6e-35", &format!("0.{}1", "0".repeat(33))),
            ("1e-999999999999999999999", &format!("0.{}", "0".repeat(34))),
        ] {
            assert_eq!(again(source), expected, "{source}");
        }
        for source in [
            "1e34",
            "10000000000000000000000000000000000",
            "1e999999999999999999999",
        ] {
            let expected = "line 1, column 1: this number has too many digits";
            assert_eq!(again(source), expected, "{source}");
        }
        for source in [
            "01", "+1", ".5", "1.", "1.e1", "1e", "-", "0x1", "1_000", "NaN",
        ] {
            assert!(again(source).starts_with("line 1"), "{source}");
        }
    }

    #[test]
    fn strings() {
        for source in [
            r#""""#,
            r#""a\"b\\c\n\r\t""#,
            "\"é→😀\u{7f}\u{2028}\"",
            r#"{"":[],"a b":{"\n":null}}"#,
        ] {
            assert_eq!(again(source), source);
        }
        assert_eq!(
            again(r#""\u0041\u00e9\uD83D\uDE00\/\b""#),
            "\"Aé😀/\\u0008\""
        );
        for source in [
            "\"\n\"",
            r#""\x""#,
            r#""\u12""#,
            r#""\u12é4""#,
            r#""\ud83d""#,
            r#""\ud83d\u0041""#,
            r#""\ude00""#,
            r#"""#,
            r#""\"#,
        ] {
            assert!(again(source).starts_with("line 1"), "{source}");
        }
    }

    #[test]
    fn reading_stays_within_the_memory() {
        let source = format!("[{}1]", "{\"a\": \"some text\"}, ".repeat(1_000));
        for memory in (0..200_000).step_by(997) {
            room(memory, |room| {
                assert!(matches!(parse(&source, room), Err(TrapKind::OutOfMemory)))
            });
        }
        room(1 << 20, |room| {
            assert!(parse(&source, room).unwrap().is_ok())
        });
    }
}
