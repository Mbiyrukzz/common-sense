use cns_bytecode::Ty;
use cns_sema::hir::{BinOp, FuncId, LocalId, UnOp};
use cns_syntax::Span;

pub type BlockId = usize;

#[derive(Debug)]
pub struct Body {
    pub name: String,
    pub name_span: Span,
    pub params: usize,
    /// What the function hands back: its `mut` parameters, then its result.
    pub results: Vec<Ty>,
    /// The program's own variables first, then compiler temporaries. A struct
    /// takes up one local for each value in it.
    pub locals: Vec<Ty>,
    /// Execution starts at block 0. Some blocks may be unreachable.
    pub blocks: Vec<Block>,
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// What happens to structs, for the ownership check. Generates no code.
    pub events: Vec<Event>,
    pub end: Terminator,
    pub end_span: Span,
}

#[derive(Debug)]
pub struct Event {
    pub kind: EventKind,
    /// The locals involved, or `ALIASES` plus the number of an alias.
    pub first: LocalId,
    pub count: usize,
    /// The place as written in the source.
    pub name: String,
    pub span: Span,
}

/// Aliases are tracked like locals, but numbered from here on. An alias is
/// `Set` where the pattern makes it, and gone after a `Change` around it.
pub const ALIASES: LocalId = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Use,
    Move,
    Set,
    /// The value an alias refers to was replaced.
    Change,
}

impl Event {
    pub fn slots(&self) -> std::ops::Range<LocalId> {
        self.first..self.first + self.count
    }
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum StmtKind {
    Assign(LocalId, Rvalue),
    Print(LocalId),
    /// `results` receives what the function hands back, in order.
    Call {
        func: FuncId,
        args: Vec<LocalId>,
        results: Vec<LocalId>,
    },
}

#[derive(Debug)]
pub enum Rvalue {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Copy(LocalId),
    Unary(UnOp, LocalId),
    /// Never `Ne`, `Gt`, `Ge`, `And` or `Or`: lowering rewrites those.
    Binary(BinOp, LocalId, LocalId),
    IntToFloat(LocalId),
    FloatToInt(LocalId),
    Format(Vec<LocalId>),
}

#[derive(Clone, Debug)]
pub enum Terminator {
    Goto(BlockId),
    Branch {
        cond: LocalId,
        yes: BlockId,
        no: BlockId,
    },
    Return(Vec<LocalId>),
    /// The block is not finished. Only blocks that cannot be reached may keep
    /// this.
    Open,
}

impl Terminator {
    /// The blocks that may come next.
    pub fn targets(&self) -> impl Iterator<Item = BlockId> + use<> {
        let (first, second) = match *self {
            Terminator::Goto(next) => (Some(next), None),
            Terminator::Branch { yes, no, .. } => (Some(yes), Some(no)),
            Terminator::Return(_) | Terminator::Open => (None, None),
        };
        first.into_iter().chain(second)
    }
}
