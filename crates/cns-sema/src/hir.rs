//! The checked program: names are resolved to ids and every expression has a
//! type. Producing one means the program is well typed.

use cns_syntax::Span;
pub use cns_syntax::ast::{BinOp, Mode, UnOp};

/// Index into `Program::structs`.
pub type StructId = usize;
/// Index into `Program::enums`.
pub type EnumId = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Int,
    Float,
    Bool,
    String,
    Struct(StructId),
    Enum(EnumId),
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
    /// No type contains itself, and each has at least one field or variant.
    pub structs: Vec<Struct>,
    pub enums: Vec<Enum>,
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
pub struct Enum {
    pub name: String,
    pub kind: EnumKind,
    /// `Option` and `Result` have their successful variant first.
    pub variants: Vec<Variant>,
    /// True if it contains a struct, so that it is moved and not copied.
    pub moves: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EnumKind {
    Declared,
    Option,
    Result,
}

#[derive(Debug)]
pub struct Variant {
    pub name: String,
    pub payload: Vec<Type>,
}

#[derive(Debug)]
pub struct Func {
    pub name: String,
    pub name_span: Span,
    /// The first `params` locals are the parameters.
    pub params: usize,
    pub locals: Vec<Local>,
    pub aliases: Vec<Alias>,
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

/// Index into `Func::aliases`.
pub type AliasId = usize;

/// A name that `match` gives to a struct inside the matched value. It is not a
/// variable of its own: using it uses that part of the value.
#[derive(Debug)]
pub struct Alias {
    pub name: String,
    pub ty: Type,
    pub place: Place,
    pub span: Span,
}

/// A variable, or a part somewhere inside one.
#[derive(Clone, Debug)]
pub struct Place {
    pub local: LocalId,
    /// How to get to the part, outermost step first.
    pub path: Vec<Step>,
    /// The name it was reached through, if that is not the variable's.
    pub alias: Option<AliasId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// A field of a struct, by position.
    Field(usize),
    /// A value that comes with a variant of an enum.
    Payload { variant: usize, index: usize },
}

impl Place {
    /// True if one of the two is the other, or is inside it.
    pub fn overlaps(&self, other: &Place) -> bool {
        self.local == other.local && self.path.iter().zip(&other.path).all(|(a, b)| a == b)
    }

    /// The place as written in the source, such as `user.address.city`.
    pub fn name(&self, structs: &[Struct], locals: &[Local], aliases: &[Alias]) -> String {
        let (mut name, mut ty, start) = match self.alias {
            Some(id) => {
                let alias = &aliases[id];
                (alias.name.clone(), alias.ty, alias.place.path.len())
            }
            None => (locals[self.local].name.clone(), locals[self.local].ty, 0),
        };
        for step in &self.path[start..] {
            let (Type::Struct(id), &Step::Field(index)) = (ty, step) else {
                // Only `match` looks inside an enum, and it makes an alias.
                unreachable!("values in a variant are reached by name");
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
        /// True if a `break` in the body belongs to this loop.
        breaks: bool,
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
    /// Takes a value that `moves` out of a place, which cannot be used afterwards.
    Move(Place),
    /// Duplicates a value.
    Copy(Box<Expr>),
    /// A field of a value that is not in a variable.
    Field(Box<Expr>, usize),
    /// A new struct: field positions and values, in evaluation order.
    Struct(Vec<(usize, Expr)>),
    /// A new enum: which variant, and the values that come with it.
    Variant(usize, Vec<Expr>),
    /// Yields the first value of the first variant. For any other variant,
    /// makes the function return that variant in its own return type.
    Try(Box<Expr>),
    Match(Box<Match>),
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
pub struct Match {
    /// Where the matched value is.
    pub place: Place,
    /// If the value was not in a variable yet, it is first stored in `place`.
    pub init: Option<Expr>,
    /// The first arm that fits is used. Together they cover every variant.
    pub arms: Vec<Arm>,
}

#[derive(Debug)]
pub struct Arm {
    /// `None` fits every variant.
    pub variant: Option<usize>,
    /// Values copied out of the variant into variables of the arm.
    pub copies: Vec<(LocalId, Place)>,
    /// Names for parts of the matched value itself.
    pub aliases: Vec<AliasId>,
    pub body: ArmBody,
}

#[derive(Debug)]
pub enum ArmBody {
    Value(Expr),
    /// If the `match` produces a value, a block never runs to its end.
    Block(Vec<Stmt>),
}

/// Something an expression does besides computing a value.
pub enum Effect<'e> {
    Uses(&'e Place),
    /// A call may change this place.
    Changes(&'e Place),
    /// Evaluation may stop halfway and leave the function or loop.
    Leaves,
}

#[derive(Debug)]
pub enum Arg {
    /// For a parameter that is read or taken.
    Value(Expr),
    /// For a `mut` parameter: the place that the function may change.
    Mut(Place, Span),
}

impl Expr {
    /// Calls `visit` for every effect in this expression. Blocks in it are not
    /// searched, because the expression is abandoned once one runs.
    pub fn effects(&self, visit: &mut dyn FnMut(Effect)) {
        match &self.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => {}
            ExprKind::Place(place) | ExprKind::Move(place) => visit(Effect::Uses(place)),
            ExprKind::Copy(inner)
            | ExprKind::Field(inner, _)
            | ExprKind::Unary(_, inner)
            | ExprKind::Print(inner)
            | ExprKind::ToInt(inner)
            | ExprKind::ToFloat(inner) => inner.effects(visit),
            ExprKind::Binary(_, a, b) => {
                a.effects(visit);
                b.effects(visit);
            }
            ExprKind::Try(inner) => {
                inner.effects(visit);
                visit(Effect::Leaves);
            }
            ExprKind::Variant(_, values) => values.iter().for_each(|value| value.effects(visit)),
            ExprKind::Match(found) => {
                visit(Effect::Uses(&found.place));
                if let Some(init) = &found.init {
                    init.effects(visit);
                }
                for arm in &found.arms {
                    match &arm.body {
                        ArmBody::Value(value) => value.effects(visit),
                        ArmBody::Block(_) => visit(Effect::Leaves),
                    }
                }
            }
            ExprKind::Struct(fields) => fields.iter().for_each(|(_, value)| value.effects(visit)),
            ExprKind::Format(parts) => parts.iter().for_each(|part| part.effects(visit)),
            ExprKind::Call(_, args) => {
                for arg in args {
                    match arg {
                        Arg::Value(value) => value.effects(visit),
                        Arg::Mut(place, _) => visit(Effect::Changes(place)),
                    }
                }
            }
        }
    }
}
