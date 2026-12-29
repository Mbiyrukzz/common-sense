//! Numbers as they are in memory and in files.

use std::fmt;

use crate::format::{DecodeError, Reader};
use crate::instr::Operand;
use crate::{Ty, Whole};

/// What some bytes in a row are, with the lowest one first. Each has a letter, which is that of Python's
/// `struct`: `b`, `h`, `i` and `q` have 1, 2, 4 and 8 bytes, and no sign as capital letters; `f` and `d` are
/// Floats with 4 and 8 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Number {
    Whole(Whole),
    Float32,
    Float,
}

const LETTERS: [(u8, Number); 10] = [
    (b'b', Number::Whole(Whole::Int8)),
    (b'B', Number::Whole(Whole::UInt8)),
    (b'h', Number::Whole(Whole::Int16)),
    (b'H', Number::Whole(Whole::UInt16)),
    (b'i', Number::Whole(Whole::Int32)),
    (b'I', Number::Whole(Whole::UInt32)),
    (b'q', Number::Whole(Whole::Int)),
    (b'Q', Number::Whole(Whole::UInt64)),
    (b'f', Number::Float32),
    (b'd', Number::Float),
];

impl Number {
    pub fn from_letter(letter: u8) -> Option<Number> {
        let found = LETTERS.iter().find(|(known, _)| *known == letter);
        found.map(|(_, number)| *number)
    }

    pub fn letter(self) -> char {
        let found = LETTERS.iter().find(|(_, number)| *number == self);
        found.map_or('?', |(letter, _)| char::from(*letter))
    }

    /// How many bytes it has.
    #[inline(always)]
    pub fn size(self) -> usize {
        match self {
            Number::Whole(of) => of.bits() as usize / 8,
            Number::Float32 => 4,
            Number::Float => 8,
        }
    }

    /// The type of a register with this.
    pub fn ty(self) -> Ty {
        match self {
            Number::Whole(_) => Ty::Int,
            Number::Float32 | Number::Float => Ty::Float,
        }
    }

    /// Reads one from exactly as many bytes as it has: an Int, or the bits of a Float.
    #[inline(always)]
    pub fn of_bytes(self, bytes: &[u8]) -> i64 {
        let mut all = [0; 8];
        all[..bytes.len()].copy_from_slice(bytes);
        let number = i64::from_le_bytes(all);
        match self {
            Number::Whole(of) if of.has_sign() => {
                let unused = 64 - of.bits();
                number << unused >> unused
            }
            Number::Whole(_) | Number::Float => number,
            Number::Float32 => f64::from(f32::from_bits(number as u32)).to_bits() as i64,
        }
    }

    /// The other way. Only the lowest bits of an Int count.
    pub fn to_bytes(self, number: i64, out: &mut Vec<u8>) {
        match self {
            Number::Float32 => {
                let rounded = f64::from_bits(number as u64) as f32;
                out.extend(rounded.to_le_bytes());
            }
            _ => out.extend(&number.to_le_bytes()[..self.size()]),
        }
    }
}

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.letter())
    }
}

impl Operand for Number {
    fn write(self, out: &mut Vec<u8>) {
        out.push(self.letter() as u8);
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let letter = r.u8()?;
        Number::from_letter(letter).ok_or_else(|| r.error("unknown form of a number"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_number_comes_back() {
        for (letter, number) in LETTERS {
            assert_eq!(Number::from_letter(letter), Some(number));
            assert_eq!(number.letter(), char::from(letter));
            let values = match number {
                Number::Whole(of) => {
                    let (lowest, highest) = of.limits();
                    [lowest, highest, 0, 1]
                }
                _ => [0.5_f64, -1.25, 0.0, 2e10].map(|value| value.to_bits() as i64),
            };
            for value in values {
                let mut bytes = Vec::new();
                number.to_bytes(value, &mut bytes);
                assert_eq!(bytes.len(), number.size());
                assert_eq!(number.of_bytes(&bytes), value, "{letter} {value}");
            }
        }
        assert_eq!(Number::from_letter(b'x'), None);
        // Bits that do not fit are left out, and the lowest byte comes first.
        let mut bytes = Vec::new();
        Number::Whole(Whole::UInt16).to_bytes(0x12345, &mut bytes);
        assert_eq!(bytes, [0x45, 0x23]);
    }
}
