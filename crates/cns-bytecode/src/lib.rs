//! CSBC, the bytecode run by CSVM: its data model, binary encoding, verifier
//! and disassembler. See `docs/bytecode.md`.
//!
//! This crate is the only contract between the compiler and the VM.

use std::fmt;

mod disasm;
mod format;
mod instr;
mod verify;

pub use disasm::disassemble;
pub use format::{DecodeError, MAGIC, VERSION, decode, encode};
pub use instr::{ArgsIdx, CollectionIdx, ConstIdx, FuncIdx, Instr, Reg, Target};
pub use verify::{VerifiedModule, VerifyError, verify};

/// Most registers a function may have.
pub const MAX_REGS: usize = 4096;

/// Most values one element of a collection may consist of.
pub const MAX_PARTS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Int,
    Float,
    Bool,
    Str,
    /// A List or Map. Two of them are the same type if the index is the same.
    Collection(CollectionIdx),
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Collection(idx) => idx.fmt(f),
            other => write!(f, "{other:?}"),
        }
    }
}

/// What a List or Map holds. An element that is a struct or enum consists of
/// several values.
#[derive(Clone, Debug, PartialEq)]
pub enum Collection {
    List(Vec<Ty>),
    Map { key: Ty, value: Vec<Ty> },
}

impl Collection {
    /// The types of the values that make up one element. For a Map this leaves
    /// out the key.
    pub fn parts(&self) -> &[Ty] {
        match self {
            Collection::List(parts) | Collection::Map { value: parts, .. } => parts,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Const {
    Int(i64),
    Float(f64),
    Str(String),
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
    /// The first `params` registers receive the arguments.
    pub params: u16,
    /// The types of the values handed back to the caller.
    pub results: Vec<Ty>,
    /// The type of each register. It never changes.
    pub regs: Vec<Ty>,
    /// Register lists for `Call`, `Return` and others, which refer to ranges of
    /// it.
    pub args: Vec<Reg>,
    pub code: Vec<Instr>,
    /// One position per instruction, or empty if there is no debug info.
    pub debug: Vec<Pos>,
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
