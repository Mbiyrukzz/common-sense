use std::fmt;

use crate::format::{DecodeError, Reader};

macro_rules! index {
    ($(#[$doc:meta])* $name:ident($int:ty), $prefix:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub struct $name(pub $int);

        impl $name {
            pub fn idx(self) -> usize {
                self.0 as usize
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "{}"), self.0)
            }
        }

        impl Operand for $name {
            fn write(self, out: &mut Vec<u8>) {
                self.0.write(out);
            }
            fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                Operand::read(r).map($name)
            }
        }
    };
}

/// A value stored inside an instruction, little-endian.
pub(crate) trait Operand: Sized {
    fn write(self, out: &mut Vec<u8>);
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

macro_rules! int_operand {
    ($($int:ty),*) => {$(
        impl Operand for $int {
            fn write(self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
            fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                r.array().map(<$int>::from_le_bytes)
            }
        }
    )*};
}
int_operand!(u16, u32, i32);

impl Operand for bool {
    fn write(self, out: &mut Vec<u8>) {
        out.push(self as u8);
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(r.error("invalid boolean")),
        }
    }
}

index!(
    /// A register of the current function.
    Reg(u16),
    "r"
);
index!(
    /// An index into `Module::consts`.
    ConstIdx(u32),
    "k"
);
index!(
    /// An index into `Module::funcs`.
    FuncIdx(u16),
    "f"
);
index!(
    /// The start of a range in `Function::args`.
    ArgsIdx(u16),
    "a"
);
index!(
    /// An index into `Function::code`.
    Target(u32),
    "@"
);

/// Defines the instruction set once: the enum, its binary encoding and its
/// text form all come from this table.
macro_rules! instructions {
    ($( $(#[$doc:meta])* $op:literal $name:ident { $($field:ident: $ty:ty),* } )*) => {
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub enum Instr {
            $( $(#[$doc])* $name { $($field: $ty),* }, )*
        }

        impl Instr {
            pub(crate) fn write(self, out: &mut Vec<u8>) {
                match self {
                    $( Instr::$name { $($field),* } => {
                        out.push($op);
                        $( $field.write(out); )*
                    } )*
                }
            }

            pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                match r.u8()? {
                    $( $op => Ok(Instr::$name { $($field: Operand::read(r)?),* }), )*
                    _ => Err(r.error("unknown instruction")),
                }
            }
        }

        impl fmt::Display for Instr {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    $( Instr::$name { $($field),* } => {
                        write!(f, "{:<12}", stringify!($name))?;
                        $( write!(f, " {}", $field)?; )*
                        Ok(())
                    } )*
                }
            }
        }
    };
}

instructions! {
    /// `dst = src`
    0x01 Copy { dst: Reg, src: Reg }
    0x02 LoadConst { dst: Reg, value: ConstIdx }
    /// An Int small enough to fit in the instruction.
    0x03 LoadInt { dst: Reg, value: i32 }
    0x04 LoadBool { dst: Reg, value: bool }

    // Int arithmetic stops the program on overflow and division by zero.
    0x10 AddInt { dst: Reg, a: Reg, b: Reg }
    0x11 SubInt { dst: Reg, a: Reg, b: Reg }
    0x12 MulInt { dst: Reg, a: Reg, b: Reg }
    0x13 DivInt { dst: Reg, a: Reg, b: Reg }
    0x14 RemInt { dst: Reg, a: Reg, b: Reg }
    0x15 NegInt { dst: Reg, src: Reg }

    0x20 AddFloat { dst: Reg, a: Reg, b: Reg }
    0x21 SubFloat { dst: Reg, a: Reg, b: Reg }
    0x22 MulFloat { dst: Reg, a: Reg, b: Reg }
    0x23 DivFloat { dst: Reg, a: Reg, b: Reg }
    0x24 RemFloat { dst: Reg, a: Reg, b: Reg }
    0x25 NegFloat { dst: Reg, src: Reg }

    0x30 EqInt { dst: Reg, a: Reg, b: Reg }
    0x31 LtInt { dst: Reg, a: Reg, b: Reg }
    0x32 LeInt { dst: Reg, a: Reg, b: Reg }
    0x33 EqFloat { dst: Reg, a: Reg, b: Reg }
    0x34 LtFloat { dst: Reg, a: Reg, b: Reg }
    0x35 LeFloat { dst: Reg, a: Reg, b: Reg }
    0x36 EqBool { dst: Reg, a: Reg, b: Reg }
    0x37 EqStr { dst: Reg, a: Reg, b: Reg }
    0x38 Not { dst: Reg, src: Reg }

    0x40 IntToFloat { dst: Reg, src: Reg }
    /// Drops the fraction; stops the program if the result does not fit.
    0x41 FloatToInt { dst: Reg, src: Reg }
    /// Joins the text form of `count` registers.
    0x42 Format { dst: Reg, args: ArgsIdx, count: u16 }

    0x50 Jump { to: Target }
    0x51 JumpIf { cond: Reg, to: Target }
    0x52 JumpIfNot { cond: Reg, to: Target }
    /// The callee's signature gives the length of both lists. Results are
    /// written in order, so if a register is listed twice, the last one stays.
    0x53 Call { func: FuncIdx, args: ArgsIdx, results: ArgsIdx }
    0x54 Return { values: ArgsIdx }

    0x60 Print { src: Reg }
}

impl Instr {
    /// Where this instruction may jump to.
    pub fn target(self) -> Option<Target> {
        match self {
            Instr::Jump { to } | Instr::JumpIf { to, .. } | Instr::JumpIfNot { to, .. } => Some(to),
            _ => None,
        }
    }

    /// True if execution never continues to the next instruction.
    pub fn ends_flow(self) -> bool {
        matches!(self, Instr::Jump { .. } | Instr::Return { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_stay_eight_bytes() {
        assert_eq!(size_of::<Instr>(), 8);
    }
}
