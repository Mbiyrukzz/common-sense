//! The functions that are built into the VM, and what they take and give.

use std::fmt;

use crate::format::{DecodeError, Reader};
use crate::instr::Operand;

/// A type in the signature of a native function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Int,
    Float,
    Bool,
    Str,
    /// Any List with elements that are one String each.
    Strs,
}

impl Kind {
    pub fn is_object(self) -> bool {
        matches!(self, Kind::Str | Kind::Strs)
    }
}

/// Defines the native functions once: their numbers in bytecode, their names
/// and their signatures all come from this table.
macro_rules! natives {
    ($( $(#[$doc:meta])* $code:literal
        $name:ident ($($param:ident),*) -> ($($result:ident),*) )*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Native {
            $( $(#[$doc])* $name, )*
        }

        impl Native {
            pub const ALL: &[Native] = &[$( Native::$name ),*];

            /// The types of the arguments: first the words, then the objects.
            pub fn params(self) -> &'static [Kind] {
                match self {
                    $( Native::$name => &[$( Kind::$param ),*], )*
                }
            }

            /// The types of the results, in the same order.
            pub fn results(self) -> &'static [Kind] {
                match self {
                    $( Native::$name => &[$( Kind::$result ),*], )*
                }
            }
        }

        impl Operand for Native {
            fn write(self, out: &mut Vec<u8>) {
                out.push(match self {
                    $( Native::$name => $code, )*
                });
            }
            fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                match r.u8()? {
                    $( $code => Ok(Native::$name), )*
                    _ => Err(r.error("unknown native function")),
                }
            }
        }
    };
}

// Positions and lengths count characters. A result that may be missing is an
// Option: 0 and the value, or 1 and a zero. A Decimal is two Ints, see `Decimal`.
natives! {
    0x01 Length(Str) -> (Int)
    /// Whether the first String has the second one in it.
    0x02 Contains(Str, Str) -> (Bool)
    0x03 StartsWith(Str, Str) -> (Bool)
    0x04 EndsWith(Str, Str) -> (Bool)
    /// Where the second String first appears in the first one, if it does.
    0x05 Find(Str, Str) -> (Int, Int)
    /// The characters from one position up to another, which is left out. Stops
    /// the program if there are no such positions.
    0x06 Slice(Int, Int, Str) -> (Str)
    /// The parts of the first String between each appearance of the second one.
    /// Stops the program if that is empty.
    0x07 Split(Str, Str) -> (Strs)
    0x08 Chars(Str) -> (Strs)
    /// Puts Strings together, with another one between them.
    0x09 Join(Strs, Str) -> (Str)
    /// Leaves out white space at both ends.
    0x0a Trim(Str) -> (Str)
    0x0b ToUpper(Str) -> (Str)
    0x0c ToLower(Str) -> (Str)
    /// Puts the third String wherever the second one is in the first. Stops the
    /// program if the second one is empty.
    0x0d Replace(Str, Str, Str) -> (Str)
    /// The number that a String consists of, if it does and it fits.
    0x0e ParseInt(Str) -> (Int, Int)
    0x0f ParseFloat(Str) -> (Int, Float)
    0x10 ParseDecimal(Str) -> (Int, Int, Int)

    // These stop the program if the result has too many digits before the point,
    // and when dividing by 0.
    0x20 DecimalAdd(Int, Int, Int, Int) -> (Int, Int)
    0x21 DecimalSub(Int, Int, Int, Int) -> (Int, Int)
    0x22 DecimalMul(Int, Int, Int, Int) -> (Int, Int)
    0x23 DecimalDiv(Int, Int, Int, Int) -> (Int, Int)
    0x24 DecimalRem(Int, Int, Int, Int) -> (Int, Int)
    0x25 DecimalNeg(Int, Int) -> (Int, Int)
    0x26 DecimalEq(Int, Int, Int, Int) -> (Bool)
    0x27 DecimalLt(Int, Int, Int, Int) -> (Bool)
    0x28 DecimalLe(Int, Int, Int, Int) -> (Bool)
    0x29 DecimalToString(Int, Int) -> (Str)
    /// Drops the fraction. Stops the program if the rest does not fit.
    0x2a DecimalToInt(Int, Int) -> (Int)
    0x2b DecimalToFloat(Int, Int) -> (Float)
    0x2c IntToDecimal(Int) -> (Int, Int)
    /// The last argument says how many digits to keep behind the point. The
    /// program stops if a Decimal cannot have that many.
    0x2d DecimalRound(Int, Int, Int) -> (Int, Int)
    0x2e DecimalRoundEven(Int, Int, Int) -> (Int, Int)
    0x2f DecimalRoundDown(Int, Int, Int) -> (Int, Int)
}

impl fmt::Display for Native {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_have_words_before_objects() {
        for native in Native::ALL {
            for types in [native.params(), native.results()] {
                assert!(
                    types.is_sorted_by_key(|kind| kind.is_object()),
                    "{native}: {types:?}"
                );
            }
        }
    }
}
