//! Whole numbers of all sizes, and what can be calculated with them.
//!
//! In a register, each of them is an Int: the number itself, or for a UInt64 the Int with the same 64 bits. The
//! VM, the constants of the compiler and the tests of native programs all use what is here.

use std::fmt;

use crate::Ty;
use crate::format::{DecodeError, Reader};
use crate::instr::Operand;

/// A type of whole numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Whole {
    Int,
    Int8,
    Int16,
    Int32,
    UInt8,
    UInt16,
    UInt32,
    UInt64,
}

/// Why a calculation gives nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// The result does not fit into this type.
    Result(Whole),
    /// The number that should become one of this type does not fit.
    Number(Whole),
    DividedByZero,
    /// The bits cannot be moved this far.
    Moved {
        by: i64,
        of: Whole,
    },
}

impl Whole {
    pub const ALL: [Whole; 8] = [
        Whole::Int,
        Whole::Int8,
        Whole::Int16,
        Whole::Int32,
        Whole::UInt8,
        Whole::UInt16,
        Whole::UInt32,
        Whole::UInt64,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Whole::Int => "Int",
            Whole::Int8 => "Int8",
            Whole::Int16 => "Int16",
            Whole::Int32 => "Int32",
            Whole::UInt8 => "UInt8",
            Whole::UInt16 => "UInt16",
            Whole::UInt32 => "UInt32",
            Whole::UInt64 => "UInt64",
        }
    }

    /// As in a sentence: `an Int8`, but `a UInt8`.
    pub fn with_article(self) -> String {
        let article = if self.has_sign() { "an" } else { "a" };
        format!("{article} {}", self.name())
    }

    #[inline]
    pub fn bits(self) -> i64 {
        match self {
            Whole::Int8 | Whole::UInt8 => 8,
            Whole::Int16 | Whole::UInt16 => 16,
            Whole::Int32 | Whole::UInt32 => 32,
            Whole::Int | Whole::UInt64 => 64,
        }
    }

    pub fn has_sign(self) -> bool {
        use Whole::*;
        matches!(self, Int | Int8 | Int16 | Int32)
    }

    /// The lowest and the highest one that an Int can also be.
    #[inline]
    pub fn limits(self) -> (i64, i64) {
        match self {
            Whole::Int => (i64::MIN, i64::MAX),
            Whole::Int8 => (i8::MIN.into(), i8::MAX.into()),
            Whole::Int16 => (i16::MIN.into(), i16::MAX.into()),
            Whole::Int32 => (i32::MIN.into(), i32::MAX.into()),
            Whole::UInt8 => (0, u8::MAX.into()),
            Whole::UInt16 => (0, u16::MAX.into()),
            Whole::UInt32 => (0, u32::MAX.into()),
            Whole::UInt64 => (0, i64::MAX),
        }
    }

    /// Whether this type has all numbers of the other one.
    pub fn holds(self, other: Whole) -> bool {
        // For a UInt64, the highest number is not in `limits`.
        match (self, other) {
            (Whole::UInt64, _) => !other.has_sign(),
            (_, Whole::UInt64) => false,
            _ => {
                let (own, others) = (self.limits(), other.limits());
                own.0 <= others.0 && others.1 <= own.1
            }
        }
    }

    /// Whether this Int is also a number of this type.
    #[inline]
    pub fn has(self, value: i64) -> bool {
        let (lowest, highest) = self.limits();
        value >= lowest && value <= highest
    }

    /// The number that has the lowest bits of this one.
    #[inline]
    pub fn low(self, value: i64) -> i64 {
        match self {
            Whole::Int | Whole::UInt64 => value,
            Whole::Int8 => (value as i8).into(),
            Whole::Int16 => (value as i16).into(),
            Whole::Int32 => (value as i32).into(),
            Whole::UInt8 => (value as u8).into(),
            Whole::UInt16 => (value as u16).into(),
            Whole::UInt32 => (value as u32).into(),
        }
    }

    /// The number that has the bytes of this one in the other order. This is rare, and the VM
    /// runs all others faster without it in its main loop.
    #[inline(never)]
    fn swapped(self, value: i64) -> i64 {
        match self {
            Whole::Int | Whole::UInt64 => value.swap_bytes(),
            Whole::Int8 | Whole::UInt8 => value,
            Whole::Int16 => (value as i16).swap_bytes().into(),
            Whole::Int32 => (value as i32).swap_bytes().into(),
            Whole::UInt16 => (value as u16).swap_bytes().into(),
            Whole::UInt32 => (value as u32).swap_bytes().into(),
        }
    }

    /// Drops what is behind the point.
    #[inline]
    pub fn from_float(self, value: f64) -> Result<i64, Wrong> {
        let value = value.trunc();
        // All these limits are exact as Floats, except the highest Int and the highest UInt64. So the next number
        // after these is what must not be reached. NaN fails all comparisons.
        let fits = match self {
            Whole::Int => value >= i64::MIN as f64 && value < -(i64::MIN as f64),
            Whole::UInt64 => value >= 0.0 && value < -2.0 * (i64::MIN as f64),
            _ => {
                let (lowest, highest) = self.limits();
                value >= lowest as f64 && value <= highest as f64
            }
        };
        match (fits, self) {
            (false, _) => Err(Wrong::Number(self)),
            (true, Whole::UInt64) => Ok(value as u64 as i64),
            (true, _) => Ok(value as i64),
        }
    }

    pub fn text(self, value: i64) -> String {
        match self {
            Whole::UInt64 => (value as u64).to_string(),
            _ => value.to_string(),
        }
    }
}

impl fmt::Display for Whole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl fmt::Display for Wrong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Wrong::Result(of) => write!(f, "the result does not fit in {}", of.with_article()),
            Wrong::Number(of) => write!(f, "this number does not fit in {}", of.with_article()),
            Wrong::DividedByZero => f.write_str("division by zero"),
            Wrong::Moved { by, of } => {
                let (one, bits) = (of.with_article(), of.bits());
                write!(
                    f,
                    "the bits of {one} can be moved by 0 to {bits}, not by {by}"
                )
            }
        }
    }
}

/// What to do with two whole numbers of a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalcOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    // These go around at the end instead of stopping the program.
    AddAround,
    SubAround,
    MulAround,
    And,
    Or,
    Xor,
    /// Moves the bits to higher places. The second number is an Int.
    Left,
    /// To lower places. If the type has a sign, it stays.
    Right,
    // Only a UInt64 needs these, as all others are in the order of Ints.
    Lt,
    Le,
}

impl CalcOp {
    const ALL: [CalcOp; 15] = [
        CalcOp::Add,
        CalcOp::Sub,
        CalcOp::Mul,
        CalcOp::Div,
        CalcOp::Rem,
        CalcOp::AddAround,
        CalcOp::SubAround,
        CalcOp::MulAround,
        CalcOp::And,
        CalcOp::Or,
        CalcOp::Xor,
        CalcOp::Left,
        CalcOp::Right,
        CalcOp::Lt,
        CalcOp::Le,
    ];
}

/// What to do with one number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvertOp {
    /// The number with the opposite sign.
    Neg,
    /// The opposite of each bit.
    Not,
    /// From an Int, which has to fit.
    FromInt,
    /// From a UInt64, which has to fit.
    FromUInt,
    /// Takes the lowest bits.
    Low,
    /// Puts the bytes in the opposite order.
    SwapBytes,
    /// Drops what is behind the point. The rest has to fit.
    FromFloat,
    // The type does not matter for these, and is Int.
    /// The nearest number that has 32 bits as a Float.
    Round,
    IntToFloat32,
    UIntToFloat,
    UIntToFloat32,
}

impl ConvertOp {
    /// How one whole number becomes another, which has to fit.
    pub fn from_whole(from: Whole) -> Self {
        match from {
            Whole::UInt64 => ConvertOp::FromUInt,
            _ => ConvertOp::FromInt,
        }
    }

    /// How a whole number becomes a Float, or a Float32 if `is_short`. There is nothing for an Int that becomes a
    /// Float, as that has an instruction of its own.
    pub fn to_float(from: Whole, is_short: bool) -> Option<Self> {
        match (from, is_short) {
            (Whole::UInt64, true) => Some(ConvertOp::UIntToFloat32),
            (Whole::UInt64, false) => Some(ConvertOp::UIntToFloat),
            (_, true) => Some(ConvertOp::IntToFloat32),
            (_, false) => None,
        }
    }

    const ALL: [ConvertOp; 11] = [
        ConvertOp::Neg,
        ConvertOp::Not,
        ConvertOp::FromInt,
        ConvertOp::FromUInt,
        ConvertOp::Low,
        ConvertOp::SwapBytes,
        ConvertOp::FromFloat,
        ConvertOp::Round,
        ConvertOp::IntToFloat32,
        ConvertOp::UIntToFloat,
        ConvertOp::UIntToFloat32,
    ];

    /// The types that go in and come out.
    pub fn types(self) -> (Ty, Ty) {
        use ConvertOp::*;
        match self {
            Neg | Not | FromInt | FromUInt | Low | SwapBytes => (Ty::Int, Ty::Int),
            FromFloat => (Ty::Float, Ty::Int),
            Round => (Ty::Float, Ty::Float),
            IntToFloat32 | UIntToFloat | UIntToFloat32 => (Ty::Int, Ty::Float),
        }
    }

    /// Whether it depends on a type of whole numbers.
    fn has_type(self) -> bool {
        self.types().1 == Ty::Int
    }
}

/// An operation for one type, in a byte.
macro_rules! packed {
    ($(#[$doc:meta])* $name:ident($op:ident), $is_valid:expr) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub struct $name(u8);

        impl $name {
            pub fn new(op: $op, of: Whole) -> Self {
                $name((op as u8) << 3 | of as u8)
            }

            #[inline(always)]
            pub fn op(self) -> $op {
                $op::ALL[usize::from(self.0 >> 3)]
            }

            #[inline(always)]
            pub fn of(self) -> Whole {
                Whole::ALL[usize::from(self.0 & 7)]
            }
        }

        impl Operand for $name {
            fn write(self, out: &mut Vec<u8>) {
                self.0.write(out);
            }

            fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                let read = $name(r.u8()?);
                let is_valid: fn($op, Whole) -> bool = $is_valid;
                match $op::ALL.get(usize::from(read.0 >> 3)) {
                    Some(&op) if is_valid(op, read.of()) => Ok(read),
                    _ => Err(r.error("unknown calculation")),
                }
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{self}")
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{:?}.{}", self.op(), self.of())
            }
        }
    };
}

packed!(
    /// Something for two whole numbers.
    Calc(CalcOp),
    |_, _| true
);
packed!(
    /// Something for one number.
    Convert(ConvertOp),
    |op, of| op.has_type() || of == Whole::Int
);

impl Calc {
    /// Whether it gives a Bool, as 0 or 1.
    pub fn compares(self) -> bool {
        matches!(self.op(), CalcOp::Lt | CalcOp::Le)
    }

    #[inline]
    pub fn run(self, a: i64, b: i64) -> Result<i64, Wrong> {
        use CalcOp::*;
        let of = self.of();
        let fitting = |value: Option<i64>| match value {
            Some(value) if of.has(value) => Ok(value),
            _ => Err(Wrong::Result(of)),
        };
        let moved = || match (0..=of.bits()).contains(&b) {
            true => Ok(b as u32),
            false => Err(Wrong::Moved { by: b, of }),
        };
        if of == Whole::UInt64 {
            let (a, b) = (a as u64, b as u64);
            let value = match self.op() {
                Div | Rem if b == 0 => return Err(Wrong::DividedByZero),
                Add => a.checked_add(b),
                Sub => a.checked_sub(b),
                Mul => a.checked_mul(b),
                Div => Some(a / b),
                Rem => Some(a % b),
                Left => Some(a.checked_shl(moved()?).unwrap_or(0)),
                Right => Some(a.checked_shr(moved()?).unwrap_or(0)),
                Lt => Some((a < b).into()),
                Le => Some((a <= b).into()),
                op => return Calc::new(op, Whole::Int).run(a as i64, b as i64),
            };
            return value.map(|n| n as i64).ok_or(Wrong::Result(of));
        }
        match self.op() {
            Div | Rem if b == 0 => Err(Wrong::DividedByZero),
            Add => fitting(a.checked_add(b)),
            Sub => fitting(a.checked_sub(b)),
            Mul => fitting(a.checked_mul(b)),
            Div => fitting(a.checked_div(b)),
            // The lowest one % -1 is 0.
            Rem => Ok(a.wrapping_rem(b)),
            AddAround => Ok(of.low(a.wrapping_add(b))),
            SubAround => Ok(of.low(a.wrapping_sub(b))),
            MulAround => Ok(of.low(a.wrapping_mul(b))),
            And => Ok(a & b),
            Or => Ok(a | b),
            Xor => Ok(a ^ b),
            Left => Ok(of.low(a.checked_shl(moved()?).unwrap_or(0))),
            // Those without a sign have zeros up there.
            Right => Ok(a >> moved()?.min(63)),
            Lt => Ok((a < b).into()),
            Le => Ok((a <= b).into()),
        }
    }
}

impl Convert {
    /// For those that turn an Int into another one.
    #[inline]
    pub fn run(self, value: i64) -> Result<i64, Wrong> {
        let of = self.of();
        let fits = |fits: bool| match fits {
            true => Ok(value),
            false => Err(Wrong::Number(of)),
        };
        match self.op() {
            ConvertOp::Neg => Calc::new(CalcOp::Sub, of).run(0, value),
            ConvertOp::Not => Ok(of.low(!value)),
            ConvertOp::FromInt => fits(of.has(value)),
            ConvertOp::FromUInt => fits(of == Whole::UInt64 || value >= 0 && of.has(value)),
            ConvertOp::Low => Ok(of.low(value)),
            ConvertOp::SwapBytes => Ok(of.swapped(value)),
            op => unreachable!("{op:?} has a Float"),
        }
    }

    /// For those that turn an Int into a Float.
    #[inline]
    pub fn to_float(self, value: i64) -> f64 {
        match self.op() {
            ConvertOp::IntToFloat32 => (value as f32).into(),
            ConvertOp::UIntToFloat => value as u64 as f64,
            ConvertOp::UIntToFloat32 => (value as u64 as f32).into(),
            op => unreachable!("{op:?} gives no Float"),
        }
    }
}

/// A Float32 is a Float that has nothing in the bits which only a Float has.
#[inline]
pub fn round(value: f64) -> f64 {
    (value as f32).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers at which something changes, and others.
    fn numbers() -> Vec<i64> {
        let mut all = vec![0, 1, -1, 2, 3, 7, 100, -100, i64::MIN, i64::MAX];
        for of in Whole::ALL {
            let (lowest, highest) = of.limits();
            for limit in [lowest, highest] {
                all.extend((-2..=2).map(|n| limit.wrapping_add(n)));
            }
        }
        let mut random = 0x9e37_79b9_7f4a_7c15_u64;
        for i in 0..60 {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            all.push(random as i64 >> (i % 64));
        }
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Compares each operation with what Rust does with such a number.
    macro_rules! compare {
        ($($of:ident $rust:ident),*) => {$(
            let of = Whole::$of;
            let run = |op, a: $rust, b: $rust| Calc::new(op, of).run(a as i64, b as i64);
            let fits = |value: Option<$rust>| value.map(|n| n as i64).ok_or(Wrong::Result(of));
            let divided = |b: $rust, value: Option<$rust>| match b {
                0 => Err(Wrong::DividedByZero),
                _ => fits(value),
            };
            for &a in &numbers() {
                let fitting = |fits: bool| match fits {
                    true => Ok(a as $rust as i64),
                    false => Err(Wrong::Number(of)),
                };
                let convert = |op| Convert::new(op, of).run(a);
                assert_eq!(convert(ConvertOp::Low), Ok(a as $rust as i64), "{of} {a}");
                assert_eq!(convert(ConvertOp::FromInt), fitting($rust::try_from(a).is_ok()));
                assert_eq!(convert(ConvertOp::FromUInt), fitting($rust::try_from(a as u64).is_ok()));
                assert_eq!(of.has(a), $rust::try_from(a).is_ok());

                let a = a as $rust;
                assert_eq!(of.text(a as i64), a.to_string());
                let convert = |op| Convert::new(op, of).run(a as i64);
                assert_eq!(convert(ConvertOp::Neg), fits(a.checked_neg()), "{of} {a}");
                assert_eq!(convert(ConvertOp::Not), Ok(!a as i64));
                assert_eq!(convert(ConvertOp::SwapBytes), Ok(a.swap_bytes() as i64));
                for &b in &numbers() {
                    let place = Calc::new(CalcOp::Left, of).run(a as i64, b);
                    let other = Calc::new(CalcOp::Right, of).run(a as i64, b);
                    if (0..of.bits()).contains(&b) {
                        assert_eq!(place, Ok((a << b) as i64), "{of} {a} {b}");
                        assert_eq!(other, Ok((a >> b) as i64), "{of} {a} {b}");
                    } else if b == of.bits() {
                        // Rust does not have this one.
                        assert_eq!(place, Ok(0));
                        assert_eq!(other, Ok((a >> (b - 1) >> 1) as i64));
                    } else {
                        let wrong = Err(Wrong::Moved { by: b, of });
                        assert_eq!((place, other), (wrong, wrong));
                    }

                    let b = b as $rust;
                    assert_eq!(run(CalcOp::Add, a, b), fits(a.checked_add(b)), "{of} {a} {b}");
                    assert_eq!(run(CalcOp::Sub, a, b), fits(a.checked_sub(b)), "{of} {a} {b}");
                    assert_eq!(run(CalcOp::Mul, a, b), fits(a.checked_mul(b)), "{of} {a} {b}");
                    assert_eq!(run(CalcOp::Div, a, b), divided(b, a.checked_div(b)), "{of} {a} {b}");
                    let rest = (b != 0).then(|| a.wrapping_rem(b));
                    assert_eq!(run(CalcOp::Rem, a, b), divided(b, rest), "{of} {a} {b}");
                    assert_eq!(run(CalcOp::AddAround, a, b), Ok(a.wrapping_add(b) as i64));
                    assert_eq!(run(CalcOp::SubAround, a, b), Ok(a.wrapping_sub(b) as i64));
                    assert_eq!(run(CalcOp::MulAround, a, b), Ok(a.wrapping_mul(b) as i64));
                    assert_eq!(run(CalcOp::And, a, b), Ok((a & b) as i64));
                    assert_eq!(run(CalcOp::Or, a, b), Ok((a | b) as i64));
                    assert_eq!(run(CalcOp::Xor, a, b), Ok((a ^ b) as i64));
                    assert_eq!(run(CalcOp::Lt, a, b), Ok((a < b).into()));
                    assert_eq!(run(CalcOp::Le, a, b), Ok((a <= b).into()));
                }
            }
        )*};
    }

    #[test]
    fn calculates_like_rust() {
        compare!(
            Int i64, Int8 i8, Int16 i16, Int32 i32, UInt8 u8, UInt16 u16, UInt32 u32, UInt64 u64
        );
    }

    /// Rust takes the nearest number if a Float does not fit. So it fits if that is not further away than what is
    /// behind the point.
    macro_rules! compare_floats {
        ($floats:expr, $($of:ident $rust:ident),*) => {$(
            for &value in $floats {
                let wide = value.trunc();
                let fits = wide >= $rust::MIN as f64
                    && (wide < $rust::MAX as f64 || wide == $rust::MAX as f64 && $rust::BITS < 64);
                let wanted = match fits {
                    true => Ok(value as $rust as i64),
                    false => Err(Wrong::Number(Whole::$of)),
                };
                assert_eq!(Whole::$of.from_float(value), wanted, "{value} as {}", Whole::$of);
            }
        )*};
    }

    #[test]
    fn floats_become_whole_numbers() {
        let mut floats = vec![0.0, -0.0, 0.5, -0.5, -0.99, 1e300, -1e300];
        floats.extend([f64::NAN, f64::INFINITY, f64::NEG_INFINITY]);
        for n in numbers() {
            for n in [n as f64, n as u64 as f64] {
                floats.extend([n, n.next_up(), n.next_down(), n + 0.5, n - 0.5]);
            }
        }
        compare_floats!(
            &floats, Int i64, Int8 i8, Int16 i16, Int32 i32, UInt8 u8, UInt16 u16, UInt32 u32, UInt64 u64
        );
        for n in numbers() {
            let to = |op| Convert::new(op, Whole::Int).to_float(n);
            assert_eq!(to(ConvertOp::IntToFloat32), f64::from(n as f32));
            assert_eq!(to(ConvertOp::UIntToFloat), n as u64 as f64);
            assert_eq!(to(ConvertOp::UIntToFloat32), f64::from(n as u64 as f32));
        }
    }

    /// A Float32 is calculated as a Float and then rounded. That gives what 32 bits alone would give.
    #[test]
    fn rounding_once_more_changes_nothing() {
        let mut random = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = || {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random
        };
        let special = [
            0.0,
            -0.0,
            1.0,
            f32::MAX,
            f32::MIN_POSITIVE,
            1e-45,
            f32::INFINITY,
            0.1,
            3.0,
        ];
        let same = |a: f32, b: f64| a.to_bits() == (b as f32).to_bits() || a.is_nan() && b.is_nan();
        for i in 0..200_000 {
            let mut pick = || match next() % 8 {
                0 => special[next() as usize % special.len()],
                1 | 2 => f32::from_bits(next() as u32),
                // Close to each other, where most is lost.
                _ => f32::from_bits((127 + (next() % 30) as u32 - 15) << 23 | next() as u32 >> 9),
            };
            let (a, b) = (pick(), pick());
            let (x, y) = (f64::from(a), f64::from(b));
            assert!(same(a + b, x + y), "{i}: {a} + {b}");
            assert!(same(a - b, x - y), "{i}: {a} - {b}");
            assert!(same(a * b, x * y), "{i}: {a} * {b}");
            assert!(same(a / b, x / y), "{i}: {a} / {b}");
            assert!(same(a % b, x % y), "{i}: {a} % {b}");
        }
    }

    #[test]
    fn a_byte_says_everything() {
        for of in Whole::ALL {
            for op in CalcOp::ALL {
                let calc = Calc::new(op, of);
                assert_eq!((calc.op(), calc.of()), (op, of));
            }
            for op in ConvertOp::ALL {
                let convert = Convert::new(op, of);
                assert_eq!((convert.op(), convert.of()), (op, of));
            }
        }
    }
}
