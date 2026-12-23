use cns_bytecode::Ty;
use cns_sema::hir::{BinOp, FuncId, LocalId, UnOp};
use cns_syntax::Span;

pub type BlockId = usize;

#[derive(Debug)]
pub struct Body {
    pub name: String,
    pub name_span: Span,
    pub params: usize,
    pub ret: Ty,
    /// The program's own variables first, then compiler temporaries.
    pub locals: Vec<Ty>,
    /// Execution starts at block 0. Some blocks may be unreachable.
    pub blocks: Vec<Block>,
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub end: Terminator,
    pub end_span: Span,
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
    Call(FuncId, Vec<LocalId>),
}

#[derive(Clone, Copy, Debug)]
pub enum Terminator {
    Goto(BlockId),
    Branch {
        cond: LocalId,
        yes: BlockId,
        no: BlockId,
    },
    Return(Option<LocalId>),
    /// The block is not finished. Only blocks that cannot be reached may keep
    /// this.
    Open,
}
