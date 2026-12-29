use std::fmt::Write;

use cns_bytecode::Ty;

/// The contents of a word register: an Int, Float or Bool as plain bits.
///
/// The bits do not tell which of these it is. Verification has settled that, so
/// there is nothing to check while running. Mistakes in the verifier would go
/// unnoticed that way, so when debug assertions are on, as in tests, each word
/// also knows what it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Word {
    bits: u64,
    #[cfg(debug_assertions)]
    kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Empty,
    Int,
    Float,
    Bool,
}

impl Word {
    /// Nothing. Verified code never reads this.
    pub const EMPTY: Word = Word::new(0, Kind::Empty);

    #[inline(always)]
    #[cfg_attr(not(debug_assertions), expect(unused_variables))]
    const fn new(bits: u64, kind: Kind) -> Word {
        Word {
            bits,
            #[cfg(debug_assertions)]
            kind,
        }
    }

    #[inline(always)]
    #[cfg_attr(not(debug_assertions), expect(unused_variables))]
    fn get(self, kind: Kind) -> u64 {
        #[cfg(debug_assertions)]
        assert_eq!(self.kind, kind, "verified bytecode used a wrong type");
        self.bits
    }

    /// What a List that is a constant has.
    pub fn constant(bits: i64, ty: Ty) -> Word {
        match ty {
            Ty::Int => bits.into(),
            Ty::Float => f64::from_bits(bits as u64).into(),
            Ty::Bool => (bits != 0).into(),
            Ty::Str | Ty::Bytes | Ty::Collection(_) => unreachable!("verified to be a word"),
        }
    }

    #[inline(always)]
    pub fn int(self) -> i64 {
        self.get(Kind::Int) as i64
    }

    #[inline(always)]
    pub fn float(self) -> f64 {
        f64::from_bits(self.get(Kind::Float))
    }

    #[inline(always)]
    pub fn bool(self) -> bool {
        self.get(Kind::Bool) != 0
    }

    /// Appends the text form used by `print` and string interpolation.
    pub fn append_to(self, ty: Ty, out: &mut String) {
        // Writing to a String cannot fail.
        let _ = match ty {
            Ty::Int => write!(out, "{}", self.int()),
            Ty::Float => {
                append_float(self.float(), out);
                Ok(())
            }
            Ty::Bool => write!(out, "{}", self.bool()),
            Ty::Str | Ty::Bytes | Ty::Collection(_) => unreachable!("verified to be a word"),
        };
    }
}

/// Appends the text form of a Float.
pub fn append_float(value: f64, out: &mut String) {
    // Debug keeps the point in `1.0`, so Floats never look like Ints. Writing to a String
    // cannot fail.
    let _ = write!(out, "{value:?}");
}

/// The same for a Float32, which has fewer digits.
pub fn append_float32(value: f64, out: &mut String) {
    let _ = write!(out, "{:?}", value as f32);
}

impl From<i64> for Word {
    #[inline(always)]
    fn from(n: i64) -> Word {
        Word::new(n as u64, Kind::Int)
    }
}

impl From<f64> for Word {
    #[inline(always)]
    fn from(f: f64) -> Word {
        Word::new(f.to_bits(), Kind::Float)
    }
}

impl From<bool> for Word {
    #[inline(always)]
    fn from(b: bool) -> Word {
        Word::new(b.into(), Kind::Bool)
    }
}
