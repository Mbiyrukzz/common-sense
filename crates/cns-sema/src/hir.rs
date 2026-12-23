//! The checked program: names are resolved to ids and every expression has a
//! type. Producing one means the program is well typed.

use cns_syntax::Span;
pub use cns_syntax::ast::{BinOp, UnOp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    Int,
    Float,
    Bool,
    String,
    /// The result of a function that returns nothing.
    Unit,
    /// Stands in for a type that could not be determined, so that one mistake
    /// is reported once. Never present in a program that passed checking.
    Error,
}

impl Type {
    pub fn name(self) -> &'static str {
        match self {
            Type::Int => "Int",
            Type::Float => "Float",
            Type::Bool => "Bool",
            Type::String => "String",
            Type::Unit => "nothing",
            Type::Error => "unknown",
        }
    }
}

pub type FuncId = usize;
/// Index into `Func::locals`.
pub type LocalId = usize;

#[derive(Debug)]
pub struct Program {
    pub funcs: Vec<Func>,
    pub main: FuncId,
}

#[derive(Debug)]
pub struct Func {
    pub name: String,
    pub name_span: Span,
    /// The first `params` locals are the parameters.
    pub params: usize,
    pub locals: Vec<Local>,
    pub ret: Type,
    pub body: Vec<Stmt>,
}

#[derive(Debug)]
pub struct Local {
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
    pub span: Span,
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum StmtKind {
    /// Both `let` and assignment: by now they mean the same thing.
    Set(LocalId, Expr),
    Expr(Expr),
    Return(Option<Expr>),
    If {
        arms: Vec<(Expr, Vec<Stmt>)>,
        otherwise: Vec<Stmt>,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    For {
        local: LocalId,
        start: Expr,
        end: Expr,
        body: Vec<Stmt>,
    },
    Break,
    Continue,
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Local(LocalId),
    Unary(UnOp, Box<Expr>),
    /// Both operands have the same type.
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call(FuncId, Vec<Expr>),
    Print(Box<Expr>),
    ToInt(Box<Expr>),
    ToFloat(Box<Expr>),
    /// Joins the text form of each part. Covers `"${...}"`, `to_string` and
    /// `+` on strings.
    Format(Vec<Expr>),
}
