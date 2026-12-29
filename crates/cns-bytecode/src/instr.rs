use std::fmt;

use crate::format::{DecodeError, Reader};
use crate::native::Native;
use crate::number::Number;
use crate::whole::{Calc, Convert};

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
int_operand!(u8, u16, u32, i32);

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

/// A register of the current function: a word, or an object if the highest bit
/// is set. Both are counted from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Reg(u16);

impl Reg {
    const OBJECT: u16 = 1 << 15;

    pub const fn word(index: u16) -> Reg {
        Reg(index)
    }

    pub const fn object(index: u16) -> Reg {
        Reg(index | Self::OBJECT)
    }

    pub fn is_object(self) -> bool {
        self.0 & Self::OBJECT != 0
    }

    /// The number of a word register. Too large for any if this is an object.
    #[inline(always)]
    pub fn w(self) -> usize {
        self.0.into()
    }

    /// The number of an object register.
    #[inline(always)]
    pub fn o(self) -> usize {
        (self.0 & !Self::OBJECT).into()
    }
}

impl fmt::Display for Reg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let prefix = if self.is_object() { 'o' } else { 'r' };
        write!(f, "{prefix}{}", self.o())
    }
}

impl Operand for Reg {
    fn write(self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Operand::read(r).map(Reg)
    }
}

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
    /// An index into `Module::collections`.
    CollectionIdx(u16),
    "c"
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
    /// `dst = src`, for words.
    0x01 Copy { dst: Reg, src: Reg }
    /// An Int or Float.
    0x02 LoadConst { dst: Reg, value: ConstIdx }
    /// An Int small enough to fit in the instruction.
    0x03 LoadInt { dst: Reg, value: i32 }
    0x04 LoadBool { dst: Reg, value: bool }
    /// A String, or a List that is there from the start.
    0x05 LoadObject { dst: Reg, value: ConstIdx }
    /// Makes `dst` refer to the same object as `src`.
    0x06 Share { dst: Reg, src: Reg }
    /// Like `Share`, but `src` counts as never written afterwards.
    0x07 Move { dst: Reg, src: Reg }
    /// Frees the object in a register. It counts as never written afterwards.
    0x08 Clear { reg: Reg }

    // Int arithmetic stops the program on overflow and division by zero.
    0x10 AddInt { dst: Reg, a: Reg, b: Reg }
    0x11 SubInt { dst: Reg, a: Reg, b: Reg }
    0x12 MulInt { dst: Reg, a: Reg, b: Reg }
    0x13 DivInt { dst: Reg, a: Reg, b: Reg }
    0x14 RemInt { dst: Reg, a: Reg, b: Reg }
    0x15 NegInt { dst: Reg, src: Reg }
    /// What an Int has no instruction for: all other whole numbers, and bits. It stops the
    /// program where Ints would, and if the bits cannot be moved this far.
    0x16 Calc { dst: Reg, a: Reg, b: Reg, op: Calc }
    /// The same for a single number, and what turns one type into another. A Float32 is a Float
    /// that was rounded.
    0x17 Convert { dst: Reg, src: Reg, op: Convert }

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
    /// Strings are compared character by character, by Unicode number.
    0x39 LtStr { dst: Reg, a: Reg, b: Reg }
    0x3a LeStr { dst: Reg, a: Reg, b: Reg }

    0x40 IntToFloat { dst: Reg, src: Reg }
    /// Drops the fraction; stops the program if the result does not fit.
    0x41 FloatToInt { dst: Reg, src: Reg }
    /// Joins the text form of `count` registers.
    0x42 Format { dst: Reg, args: ArgsIdx, count: u16 }

    0x50 Jump { to: Target }
    0x51 JumpIf { cond: Reg, to: Target }
    0x52 JumpIfNot { cond: Reg, to: Target }
    /// Collections among the arguments are moved, as with `Move`.
    ///
    /// The callee's signature gives the length of both lists, in which words
    /// come before objects. Results are written in order, so if a register is
    /// listed twice, the last one stays.
    0x53 Call { func: FuncIdx, args: ArgsIdx, results: ArgsIdx }
    0x54 Return { values: ArgsIdx }
    /// Stops the program, because the condition with this text is false.
    0x55 Fail { text: ConstIdx }
    /// Stops the program, because what has this text gives no value. `why` says what it gives
    /// instead.
    0x56 Stop { text: ConstIdx, why: Reg }

    // Tasks. A task belongs to the innermost open scope of the task that starts
    // it. Scopes are closed in the function that opened them.
    /// Opens a scope in which only this many tasks run at once. Stops the program if
    /// that is less than 1.
    0x57 OpenLimited { limit: Reg }
    /// Opens a scope without a limit.
    0x58 OpenScope {}
    /// Like `Call`, but in a new task. `dst` is the only reference to its results.
    /// If the scope has a limit, this waits until another task in it is done.
    0x59 Spawn { dst: Reg, func: FuncIdx, args: ArgsIdx }
    /// Waits until a task is done. It is moved, as with `Move`.
    0x5a Wait { task: Reg, results: ArgsIdx }
    /// Waits for all tasks in the innermost scope, and closes it.
    0x5b JoinScope {}
    /// Stops all tasks in the innermost scope, and closes it.
    0x5c CancelScope {}
    /// Stops a task, which is moved. Does nothing if it is done.
    0x5d Cancel { task: Reg }
    /// Waits until a task is done, or until this many microseconds have passed.
    /// `done` says which. The task stays where it is.
    0x5e WaitAtMost { done: Reg, task: Reg, duration: Reg }
    /// Waits for this many microseconds.
    0x5f Sleep { duration: Reg }

    0x60 Print { src: Reg }
    /// Calls a function of the VM. Its signature gives the length of both lists.
    /// Unlike with `Call`, collections among the arguments stay where they are.
    0x61 Native { func: Native, args: ArgsIdx, results: ArgsIdx }

    // Channels. Collections among the values are moved, as with `Call`.

    /// A Channel with room for this many values. Stops the program if that is less
    /// than 1.
    0x68 NewChannel { dst: Reg, size: Reg }
    /// Waits until there is room. Stops the program if the Channel is closed, also
    /// if that happens while it waits.
    0x69 Send { channel: Reg, values: ArgsIdx }
    /// Waits until there is something to receive, or the Channel is closed. The
    /// results are an Option: 0 and the values, or 1 and zeros, empty strings and
    /// the like.
    0x6a Receive { channel: Reg, results: ArgsIdx }
    /// Does nothing if the Channel is closed already.
    0x6b Close { channel: Reg }

    // Lists and maps. `at` is the position of an element, counted from 0, and
    // `part` is one of the words or one of the objects that make up each
    // element. Collections that are stored in another one are moved there, as
    // with `Move`.

    /// An empty List or Map, depending on the type of `dst`. Can also be a Task
    /// that never ends or a closed Channel, for a value that is not used.
    0x70 New { dst: Reg }
    0x71 Len { dst: Reg, src: Reg }
    /// The position of a key, or -1 if it is missing. The key of a List is the
    /// position itself. The type of a Map gives the number of values in a key.
    0x72 Find { dst: Reg, from: Reg, key: ArgsIdx }
    /// Like `Find`, but stops the program if a Map does not have the key.
    0x73 Locate { dst: Reg, map: Reg, key: ArgsIdx }
    0x74 Get { dst: Reg, from: Reg, at: Reg, part: u8 }
    0x75 GetObject { dst: Reg, from: Reg, at: Reg, part: u8 }
    /// Takes a collection out of an element and leaves an empty one there.
    0x76 Take { dst: Reg, from: Reg, at: Reg, part: u8 }
    0x77 Set { to: Reg, at: Reg, part: u8, src: Reg }
    0x78 SetObject { to: Reg, at: Reg, part: u8, src: Reg }
    /// Adds an element at the end. The type of the List gives the number of
    /// values.
    0x79 Push { list: Reg, values: ArgsIdx }
    /// Adds an element before the one at `at`.
    0x7a Insert { list: Reg, at: Reg, values: ArgsIdx }
    /// Adds an entry to a Map, or replaces the one with the same key.
    0x7b Put { map: Reg, key: ArgsIdx, values: ArgsIdx }
    0x7c Remove { from: Reg, at: Reg }
    /// The keys of a Map as a List, in the order they were added.
    0x7d Keys { dst: Reg, map: Reg }
    /// The values of a Map as a List, in the same order.
    0x7e Values { dst: Reg, map: Reg }
    /// Puts a List of Ints, Floats, Strings or Decimals in order, the lowest
    /// first. NaN goes last.
    ///
    /// With `unsigned`, the highest bit of an Int is no sign.
    0x7f Sort { list: Reg, unsigned: bool }
    /// A List of `count` elements that all consist of these values.
    0x80 Fill { dst: Reg, count: Reg, values: ArgsIdx }
    /// Reads a number from Bytes, starting at a position. All of it has to be there.
    0x81 Unpack { dst: Reg, from: Reg, at: Reg, form: Number }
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
        matches!(
            self,
            Instr::Jump { .. } | Instr::Return { .. } | Instr::Fail { .. } | Instr::Stop { .. }
        )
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
