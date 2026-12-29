//! Values with a `Layout` as bytes.
//!
//! What such a value looks like in memory is written as a short text, as for Python's `struct`: `HH512Bi` are
//! two numbers of 2 bytes without a sign, 512 of a single byte, and one of 4 bytes that has one. Parentheses
//! repeat several: `25(HB)`. Nothing lies between the numbers. Native programs use this too.

use cns_bytecode::Number;

/// What is behind a text. Anything that is none has no numbers at all, which only bytecode by hand can have.
#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    parts: Vec<Part>,
    /// How many bytes it takes up.
    size: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct Part {
    times: usize,
    what: What,
}

#[derive(Clone, Debug, PartialEq)]
enum What {
    One(Number),
    Several(Form),
}

/// The most groups in each other.
const MAX_DEPTH: usize = 64;

impl Form {
    pub fn read(text: &str) -> Form {
        let mut rest = text.as_bytes();
        match Form::group(&mut rest, 0) {
            Some(form) if rest.is_empty() => form,
            _ => Form {
                parts: Vec::new(),
                size: 0,
            },
        }
    }

    /// `None` if there are too many to count.
    fn new(parts: Vec<Part>) -> Option<Form> {
        let mut size = 0_usize;
        for Part { times, what } in &parts {
            let each = match what {
                What::One(number) => number.size(),
                What::Several(form) => form.size,
            };
            size = size.checked_add(times.checked_mul(each)?)?;
        }
        Some(Form { parts, size })
    }

    /// Reads up to the end, or up to the parenthesis that closes this group.
    fn group(rest: &mut &[u8], depth: usize) -> Option<Form> {
        let mut parts = Vec::new();
        while let Some((&first, after)) = rest.split_first()
            && first != b')'
        {
            let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
            let times = match digits {
                0 => 1,
                _ => str::from_utf8(&rest[..digits]).ok()?.parse().ok()?,
            };
            let (&kind, after) = match digits {
                0 => (&first, after),
                _ => rest[digits..].split_first()?,
            };
            *rest = after;
            let what = if kind == b'(' {
                if depth == MAX_DEPTH {
                    return None;
                }
                let form = Form::group(rest, depth + 1)?;
                *rest = rest.strip_prefix(b")")?;
                What::Several(form)
            } else {
                What::One(Number::from_letter(kind)?)
            };
            if times == 0 {
                return None;
            }
            parts.push(Part { times, what });
        }
        // Without this, an empty group could be repeated for ages.
        if parts.is_empty() {
            return None;
        }
        Form::new(parts)
    }

    /// How many bytes such a value has.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The bytes of these numbers. A missing one is 0.
    pub fn pack(&self, numbers: impl IntoIterator<Item = i64>) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.size);
        self.add(&mut numbers.into_iter(), &mut bytes);
        bytes
    }

    fn add(&self, numbers: &mut impl Iterator<Item = i64>, bytes: &mut Vec<u8>) {
        for Part { times, what } in &self.parts {
            for _ in 0..*times {
                match what {
                    What::One(number) => number.to_bytes(numbers.next().unwrap_or(0), bytes),
                    What::Several(form) => form.add(numbers, bytes),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_follow_each_other() {
        let bits = |n: f64| n.to_bits() as i64;
        let numbers = [
            -2,
            65535,
            1,
            255,
            2,
            254,
            i64::MIN,
            -1,
            bits(0.1),
            bits(0.5),
        ];
        let form = Form::read("hH2(Bb)qQdf");
        let bytes = form.pack(numbers);
        assert_eq!((form.size(), bytes.len()), (36, 36));
        assert_eq!(bytes[..8], [254, 255, 255, 255, 1, 255, 2, 254]);
        assert_eq!(
            bytes[8..24],
            [
                0, 0, 0, 0, 0, 0, 0, 128, 255, 255, 255, 255, 255, 255, 255, 255
            ]
        );
        assert_eq!(bytes[24..32], 0.1_f64.to_le_bytes());
        assert_eq!(bytes[32..], 0.5_f32.to_le_bytes());
    }

    #[test]
    fn counts_come_in_front() {
        assert_eq!(Form::read("512B3(H2(i))").size(), 512 + 30);
        assert_eq!(Form::read("3I").pack([1, 2, 3])[4], 2);
        // Those that are missing are 0.
        assert_eq!(Form::read("2I").pack([7]), [7, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_wrong_text_has_nothing() {
        let deep = "(".repeat(100) + "B" + &")".repeat(100);
        let deepest = "(".repeat(MAX_DEPTH) + "B" + &")".repeat(MAX_DEPTH);
        assert_eq!(Form::read(&deepest).size(), 1);
        let wrong = [
            "",
            "x",
            "D",
            "F",
            "0B",
            "3",
            "()",
            "3()",
            "(B",
            "B)",
            "(B))",
            "é",
            "B B",
            "-1B",
            "99999999999999999999B",
            "9223372036854775807Q",
            "4294967296(4294967296(B))",
            &deep,
        ];
        for text in wrong {
            let form = Form::read(text);
            assert_eq!(form.size(), 0, "{text}");
            assert!(form.pack([1, 2]).is_empty());
        }
    }
}
