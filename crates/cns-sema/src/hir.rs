//! The checked program: names are resolved to ids and every expression has a
//! type. Producing one means the program is well typed.

use cns_syntax::Span;
pub use cns_syntax::ast::{BinOp, Mode, UnOp};

/// Index into `Program::structs`.
pub type StructId = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    Int,
    Float,
    Bool,
    String,
    Struct(StructId),
    /// The result of a function that returns nothing.
    Unit,
    /// Stands in for a type that could not be determined, so that one mistake
    /// is reported once. Never present in a program that passed checking.
    Error,
}

pub type FuncId = usize;
/// Index into `Func::locals`.
pub type LocalId = usize;

#[derive(Debug)]
pub struct Program {
    /// No struct contains itself, and each has at least one field.
    pub structs: Vec<Struct>,
    pub funcs: Vec<Func>,
    pub main: FuncId,
}

#[derive(Debug)]
pub struct Struct {
    pub name: String,
    pub fields: Vec<Field>,
}

#[derive(Debug)]
pub struct Field {
    pub name: String,
    pub ty: Type,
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
    pub binding: Binding,
    pub span: Span,
}

/// How a local was introduced, which decides what may be done with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    Let,
    Var,
    Loop,
    Param(Mode),
}

/// A variable, or a field somewhere inside one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub local: LocalId,
    /// Field positions, outermost first.
    pub path: Vec<usize>,
}

impl Place {
    /// True if one of the two is the other, or is inside it.
    pub fn overlaps(&self, other: &Place) -> bool {
        self.local == other.local && self.path.iter().zip(&other.path).all(|(a, b)| a == b)
    }

    /// The place as written in the source, such as `user.address.city`.
    pub fn name(&self, structs: &[Struct], locals: &[Local]) -> String {
        let local = &locals[self.local];
        let mut name = local.name.clone();
        let mut ty = local.ty;
        for &index in &self.path {
            let Type::Struct(id) = ty else {
                unreachable!("only structs have fields");
            };
            let field = &structs[id].fields[index];
            name.push('.');
            name.push_str(&field.name);
            ty = field.ty;
        }
        name
    }
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum StmtKind {
    /// Both `let` and assignment: by now they mean the same thing.
    Set(Place, Expr),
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
    /// Reads a place and leaves it as it is.
    Place(Place),
    /// Takes a struct out of a place, which cannot be used afterwards.
    Move(Place),
    /// Duplicates a value.
    Copy(Box<Expr>),
    /// A field of a value that is not in a variable.
    Field(Box<Expr>, usize),
    /// A new struct: field positions and values, in evaluation order.
    Struct(Vec<(usize, Expr)>),
    Unary(UnOp, Box<Expr>),
    /// Both operands have the same type.
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call(FuncId, Vec<Arg>),
    Print(Box<Expr>),
    ToInt(Box<Expr>),
    ToFloat(Box<Expr>),
    /// Joins the text form of each part. Covers `"${...}"`, `to_string` and
    /// `+` on strings.
    Format(Vec<Expr>),
}

#[derive(Debug)]
pub enum Arg {
    /// For a parameter that is read or taken.
    Value(Expr),
    /// For a `mut` parameter: the place that the function may change.
    Mut(Place, Span),
}

impl Expr {
    /// Calls `visit` for every place used in this expression, with true for
    /// those that a call may change.
    pub fn places(&self, visit: &mut dyn FnMut(&Place, bool)) {
        match &self.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => {}
            ExprKind::Place(place) | ExprKind::Move(place) => visit(place, false),
            ExprKind::Copy(inner)
            | ExprKind::Field(inner, _)
            | ExprKind::Unary(_, inner)
            | ExprKind::Print(inner)
            | ExprKind::ToInt(inner)
            | ExprKind::ToFloat(inner) => inner.places(visit),
            ExprKind::Binary(_, a, b) => {
                a.places(visit);
                b.places(visit);
            }
            ExprKind::Struct(fields) => fields.iter().for_each(|(_, value)| value.places(visit)),
            ExprKind::Format(parts) => parts.iter().for_each(|part| part.places(visit)),
            ExprKind::Call(_, args) => {
                for arg in args {
                    match arg {
                        Arg::Value(value) => value.places(visit),
                        Arg::Mut(place, _) => visit(place, true),
                    }
                }
            }
        }
    }
}
