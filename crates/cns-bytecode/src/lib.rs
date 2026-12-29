//! CSBC, the bytecode run by CSVM: its data model, binary encoding, verifier
//! and disassembler. See `docs/bytecode.md`.
//!
//! This crate is the only contract between the compiler and the VM.

use std::fmt;

mod decimal;
mod disasm;
mod format;
mod instr;
mod native;
mod number;
mod verify;
pub mod whole;

pub use decimal::Decimal;
pub use disasm::disassemble;
pub use format::{DecodeError, MAGIC, VERSION, decode, encode};
pub use instr::{ArgsIdx, CollectionIdx, ConstIdx, FuncIdx, Instr, Reg, Target};
pub use native::{Effect, Kind, Native};
pub use number::Number;
pub use verify::{VerifiedModule, VerifyError, verify};
pub use whole::Whole;

/// Something for words, and the same for objects.
///
/// Numbers and Bools are words: 64 bits that mean nothing by themselves.
/// Strings, lists and maps are objects in memory. They are kept apart, so that
/// words can be copied and overwritten without looking at them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Files<T> {
    pub words: T,
    pub objects: T,
}

impl Files<Vec<Ty>> {
    /// Sorts types by file, but otherwise keeps their order.
    pub fn sort(types: impl IntoIterator<Item = Ty>) -> Self {
        let (objects, words) = types.into_iter().partition(|ty| ty.is_object());
        Files { words, objects }
    }

    /// The words, then the objects.
    pub fn iter(&self) -> impl Iterator<Item = Ty> {
        self.words.iter().chain(&self.objects).copied()
    }

    pub fn count(&self) -> Files<usize> {
        Files {
            words: self.words.len(),
            objects: self.objects.len(),
        }
    }
}

impl Files<usize> {
    pub fn total(self) -> usize {
        self.words + self.objects
    }
}

/// Most registers a function may have, words and objects together.
pub const MAX_REGS: usize = 4096;

/// Most values one element of a collection may consist of.
pub const MAX_PARTS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Int,
    Float,
    Bool,
    Str,
    Bytes,
    /// A List, Map, Task, Channel or Link. Two of them are the same type if the index is
    /// the same.
    Collection(CollectionIdx),
}

impl Ty {
    pub fn is_object(self) -> bool {
        matches!(self, Ty::Str | Ty::Bytes | Ty::Collection(_))
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Collection(idx) => idx.fmt(f),
            other => write!(f, "{other:?}"),
        }
    }
}

/// What a List or Map holds, a Task gives or a Channel carries. An element that is a
/// struct or enum consists of several values.
#[derive(Clone, Debug, PartialEq)]
pub enum Collection {
    List(Files<Vec<Ty>>),
    Map {
        /// Ints, Bools, Strings and Bytes. There are several if the key is a struct.
        key: Files<Vec<Ty>>,
        value: Files<Vec<Ty>>,
    },
    /// The results of the function that the task runs. There may be none.
    Task(Files<Vec<Ty>>),
    /// Unlike the others, all references to a Channel see the same one change. Its
    /// values never have a Channel of the same type in them.
    Channel(Files<Vec<Ty>>),
    /// A database. All references to one lead to the same, and it is gone with the last.
    Link,
}

static NOTHING: Files<Vec<Ty>> = Files {
    words: Vec::new(),
    objects: Vec::new(),
};

impl Collection {
    /// The types of the values that make up one element, or the result of a Task.
    /// For a Map this leaves out the key.
    pub fn parts(&self) -> &Files<Vec<Ty>> {
        match self {
            Collection::List(parts)
            | Collection::Map { value: parts, .. }
            | Collection::Task(parts)
            | Collection::Channel(parts) => parts,
            Collection::Link => &NOTHING,
        }
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Collection::List(_) => "List",
            Collection::Map { .. } => "Map",
            Collection::Task(_) => "Task",
            Collection::Channel(_) => "Channel",
            Collection::Link => "Link",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Const {
    Int(i64),
    Float(f64),
    Str(String),
    List(Table),
}

/// A List that is there from the start.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub of: CollectionIdx,
    /// How many elements it has.
    pub size: u32,
    /// The words of all elements, one element after another; or of a single one, which all are the same as. A Bool
    /// is 0 or 1, and a Float is its bits.
    pub words: Vec<i64>,
    /// The same for the objects, which are Strings and Lists. Those come before this one.
    pub objects: Vec<ConstIdx>,
}

/// A source position, counted from 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Function {
    pub name: String,
    /// The file it was written in: an index into `Module::sources`.
    pub source: u32,
    /// The first registers in each file receive the arguments: this many.
    pub params: Files<u16>,
    /// The types of the values handed back to the caller.
    pub results: Files<Vec<Ty>>,
    /// The type of each register. It never changes.
    pub regs: Files<Vec<Ty>>,
    /// Register lists for `Call`, `Return` and others, which refer to ranges of
    /// it.
    pub args: Vec<Reg>,
    pub code: Vec<Instr>,
    /// One position per instruction, or empty if there is no debug info.
    pub debug: Vec<Pos>,
}

impl Function {
    /// The type of a register, if there is such a register.
    pub fn ty(&self, reg: Reg) -> Option<Ty> {
        match reg.is_object() {
            true => self.regs.objects.get(reg.o()),
            false => self.regs.words.get(reg.w()),
        }
        .copied()
    }
}

/// Bytecode that has not been checked. The VM only accepts the
/// [`VerifiedModule`] that [`verify`] makes from it.
#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    /// The names of the source files.
    pub sources: Vec<String>,
    pub collections: Vec<Collection>,
    pub consts: Vec<Const>,
    pub funcs: Vec<Function>,
    pub entry: FuncIdx,
}
