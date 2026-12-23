use crate::Span;

#[derive(Debug, Default)]
pub struct Program {
    pub structs: Vec<Struct>,
    pub funcs: Vec<Func>,
}

#[derive(Clone, Debug)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Debug)]
pub struct Struct {
    pub name: Ident,
    pub fields: Vec<Field>,
}

#[derive(Debug)]
pub struct Field {
    pub name: Ident,
    pub ty: Ident,
}

#[derive(Debug)]
pub struct Func {
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: Option<Ident>,
    pub body: Block,
}

#[derive(Debug)]
pub struct Param {
    pub name: Ident,
    pub mode: Mode,
    pub ty: Ident,
}

/// What a function may do with an argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Look at it. This is the default.
    Read,
    /// Change the caller's variable.
    Mut,
    /// Keep it: the caller gives it up.
    Take,
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum StmtKind {
    Let {
        name: Ident,
        ty: Option<Ident>,
        mutable: bool,
        init: Expr,
    },
    /// `target = value`, or `target op= value` when `op` is set. The target is
    /// a variable or a field of one.
    Assign {
        target: Expr,
        op: Option<BinOp>,
        value: Expr,
    },
    Expr(Expr),
    Return(Option<Expr>),
    /// `if` / `else if` arms in order, then the optional `else`.
    If {
        arms: Vec<(Expr, Block)>,
        otherwise: Option<Block>,
    },
    While {
        cond: Expr,
        body: Block,
    },
    /// `for name in start..end`, end excluded.
    For {
        name: Ident,
        start: Expr,
        end: Expr,
        body: Block,
    },
    Break,
    Continue,
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
    /// Height of this subtree. The parser caps it so that later stages can
    /// recurse without risking the native stack.
    pub height: u32,
}

#[derive(Debug)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    /// A string literal; more than one part means it has `${...}` holes.
    Str(Vec<StrPart>),
    Name(String),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call {
        name: Ident,
        args: Vec<Arg>,
    },
    /// `base.name`
    Field {
        base: Box<Expr>,
        name: Ident,
    },
    /// `Name { field: value, ... }`
    Struct {
        name: Ident,
        fields: Vec<(Ident, Expr)>,
    },
}

#[derive(Debug)]
pub struct Arg {
    /// Written as `mut value`.
    pub mutable: bool,
    pub expr: Expr,
}

#[derive(Debug)]
pub enum StrPart {
    Text(String),
    Expr(Expr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
        }
    }
}
