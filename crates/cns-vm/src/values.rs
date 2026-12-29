//! A Json in the registers and objects of the VM.
//!
//! It is an enum of the language, and here consists of what the compiler makes of it: which
//! variant it is, and the values of all variants. Those of the other variants are zeros and
//! empty objects.

use std::rc::Rc;

use cns_bytecode::{Decimal, Files, Reg};

use crate::TrapKind;
use crate::heap::{Given, Key, List, Map, Object, Slot, object};
use crate::json::{self, ARRAY, BOOL, MakeJson, NULL, NUMBER, OBJECT, STRING, Shown, Value};
use crate::native::Room;
use crate::text::MakeText;
use crate::word::Word;

type Result<T> = std::result::Result<T, TrapKind>;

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

/// Makes what `json` has read.
struct Maker<'a> {
    room: &'a Room<'a>,
    null: Json,
}

impl Maker<'_> {
    fn json(&self, value: Value<Self>) -> Json {
        let mut json = self.null.clone();
        let mut set = |variant: i64, object: Slot| {
            json.words[0] = variant.into();
            json.objects[(variant - STRING) as usize] = object;
        };
        match value {
            Value::Null => {}
            Value::Bool(value) => {
                json.words[..2].copy_from_slice(&[BOOL.into(), value.into()]);
            }
            Value::Number(number) => {
                let [high, low] = number.words();
                json.words = [NUMBER.into(), false.into(), high.into(), low.into()];
            }
            Value::Text(text) => set(STRING, text),
            Value::List(list) => set(ARRAY, Object::List(list).into()),
            Value::Object(map) => set(OBJECT, Object::Map(Box::new(map)).into()),
        }
        json
    }
}

impl MakeText for Maker<'_> {
    type Text = Slot;

    fn longest(&self) -> usize {
        self.room.longest()
    }

    fn left(&self) -> usize {
        self.room.left()
    }

    fn text(&self, size: usize, make: impl FnOnce() -> String) -> Result<Slot> {
        self.room.text(size, make)
    }

    fn copy(&self, text: &str) -> Result<Slot> {
        self.room.copy(text)
    }
}

fn key(name: &Slot) -> Key {
    let name = name.as_ref().expect("a string that was just made");
    Key::Text(Rc::clone(name))
}

impl MakeJson for Maker<'_> {
    type Items = List;
    type Fields = Map;

    fn items(&self) -> Result<List> {
        List::new(WIDTH, self.room.meter)
    }

    fn add(&self, items: &mut List, value: Value<Self>) -> Result<()> {
        self.json(value).give(|given| items.push(given))
    }

    fn fields(&self) -> Result<Map> {
        Map::new(WIDTH, self.room.meter)
    }

    fn has(&self, fields: &Map, name: &Slot) -> bool {
        fields.find(&key(name)).is_some()
    }

    fn put(&self, fields: &mut Map, name: Slot, value: Value<Self>) -> Result<()> {
        self.json(value).give(|given| fields.put(key(&name), given))
    }
}

/// Gives the Json that a text stands for, or what is wrong with it.
pub fn parse(text: &str, room: &Room) -> Result<std::result::Result<Json, String>> {
    let null = Json::null(room)?;
    let maker = Maker { room, null };
    let found = json::parse(text, &maker)?;
    Ok(found.map(|value| maker.json(value)))
}

/// The elements of a list or an object that are left.
struct Elements<'a> {
    of: &'a Object,
    at: usize,
}

impl<'a> Iterator for Elements<'a> {
    type Item = (Option<&'a str>, Shown<'a, Self>);

    fn next(&mut self) -> Option<Self::Item> {
        let element = self.of.next(self.at)?;
        self.at = element.after;
        let name = element.key.and_then(Key::text);
        Some((name, shown(element.words, element.objects)))
    }
}

fn shown<'a>(words: &[Word], objects: &'a [Slot]) -> Shown<'a, Elements<'a>> {
    let elements = |of: &'a Slot| Elements {
        of: object(of),
        at: 0,
    };
    match words[0].int() {
        BOOL => Shown::Bool(words[1].bool()),
        NUMBER => Shown::Number(Decimal::from_words([words[2].int(), words[3].int()])),
        STRING => Shown::Text(object(&objects[0]).str()),
        ARRAY => Shown::List(elements(&objects[1])),
        OBJECT => Shown::Object(elements(&objects[2])),
        // Only bytecode that no compiler made can have other variants.
        _ => Shown::Null,
    }
}

pub fn text(json: &Json, room: &Room) -> Result<Slot> {
    json::text(shown(&json.words, &json.objects), room)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::Meter;
    use crate::memory::Memory;

    fn room<T>(memory: usize, run: impl FnOnce(&Room) -> T) -> T {
        let meter = Meter::new(memory);
        let raw = Memory::new(&meter);
        let room = Room {
            meter: &meter,
            memory: &raw,
            max: 1_000,
            clock: &crate::SimulatedClock::new(0),
            disk: &crate::NoDisk,
            env: &|_| None,
            args: &[],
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
