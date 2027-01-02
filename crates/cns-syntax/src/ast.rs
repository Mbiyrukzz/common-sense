use crate::Span;

/// What one source file contains.
#[derive(Debug, Default)]
pub struct File {
    pub imports: Vec<Import>,
    pub structs: Vec<Struct>,
    pub enums: Vec<Enum>,
    pub traits: Vec<Trait>,
    pub funcs: Vec<Func>,
    pub constants: Vec<Constant>,
    /// Only if somebody asked for them, see `Tests`.
    pub tests: Vec<Test>,
}

/// `const LIMIT = 10`, or `pub const LIMIT: Int = 10`
#[derive(Debug)]
pub struct Constant {
    /// True if other modules can use it.
    pub public: bool,
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    pub value: Expr,
}

/// `test "name" { ... }`, or `test "name" with faults { ... }`
#[derive(Debug)]
pub struct Test {
    pub name: String,
    /// True if requests and calls to databases go wrong in it.
    pub has_faults: bool,
    /// What it does. The name of this function has spaces in it, so nothing can call it.
    pub func: Func,
    /// Which tokens of the file it consists of.
    pub tokens: std::ops::Range<usize>,
}

#[derive(Clone, Debug)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

/// `import shop/orders` or `import shop/orders as o`.
#[derive(Debug)]
pub struct Import {
    /// Such as `shop/orders`.
    pub path: String,
    /// Where the path is written.
    pub span: Span,
    /// What the module is called in this file: the last part of the path, or
    /// the name after `as`.
    pub name: Ident,
}

/// A name, or a name in another module, such as `orders.Order`.
#[derive(Clone, Debug)]
pub struct Path {
    pub module: Option<Ident>,
    /// What it belongs to there, as in `godot.Node.ProcessMode`. Only classes of Godot have types in them.
    pub class: Option<Ident>,
    pub name: Ident,
}

impl Path {
    pub fn span(&self) -> Span {
        match &self.module {
            Some(module) => module.span.to(self.name.span),
            None => self.name.span,
        }
    }
}

impl std::fmt::Display for Path {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(module) = &self.module {
            write!(f, "{}.", module.name)?;
        }
        if let Some(class) = &self.class {
            write!(f, "{}.", class.name)?;
        }
        f.write_str(&self.name.name)
    }
}

/// A type as written, such as `Int` or `Option<User>`.
#[derive(Debug)]
pub struct TypeExpr {
    pub name: Path,
    pub args: Vec<TypeExpr>,
    /// Set if this is `fn(User, mut Int) -> Bool`: what such a function may do with each argument. Then
    /// `args` are the types of these, and of the result if there is one.
    pub func: Option<Vec<Mode>>,
    /// Set if this is no type but a number, as the size in `Array<Int, 80>`. Then it is also the name.
    pub number: Option<u64>,
    pub span: Span,
}

/// A type that is left open, such as `T` or `T: Key + Storable`.
#[derive(Debug)]
pub struct TypeParam {
    pub name: Ident,
    /// What the type has to be able to do: built-in constraints and traits.
    pub constraints: Vec<TypeExpr>,
}

/// A set of methods that a type can have.
#[derive(Debug)]
pub struct Trait {
    /// True if other modules can use it.
    pub public: bool,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    /// The traits and constraints that a type with this trait also has.
    pub requires: Vec<TypeExpr>,
    /// All have a receiver and no type parameters.
    pub funcs: Vec<Func>,
}

#[derive(Debug)]
pub struct Enum {
    /// True if other modules can use it.
    pub public: bool,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    /// What is written after the name, as in `enum Shape: Storable`.
    pub traits: Vec<TypeExpr>,
    pub variants: Vec<Variant>,
    pub funcs: Vec<Func>,
}

#[derive(Debug)]
pub struct Variant {
    pub name: Ident,
    /// The types of the values that come with this variant.
    pub payload: Vec<TypeExpr>,
    /// Where `from` is, as in `Disk(from FileError)`, if `?` may make this out of such an error.
    pub from: Option<Span>,
    /// Its name in JSON if that is another one, as in `Open as "open"`.
    pub in_json: Option<Ident>,
}

#[derive(Debug)]
pub struct Struct {
    /// True if other modules can use it.
    pub public: bool,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    /// What is written after the name, as in `struct User: Storable`.
    pub traits: Vec<TypeExpr>,
    pub fields: Vec<Field>,
    pub funcs: Vec<Func>,
    /// True for `type Window` in an `extern`: only C knows what is in it.
    pub in_c: bool,
}

#[derive(Debug)]
pub struct Field {
    /// True if only this file can use it, even if the struct is `pub`.
    pub private: bool,
    pub name: Ident,
    pub ty: TypeExpr,
    /// Its name in JSON if that is another one, as in `created_at: Time as "createdAt"`.
    pub in_json: Option<Ident>,
}

#[derive(Debug)]
pub struct Func {
    /// True if other modules can use it.
    pub public: bool,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    /// Only for functions in a struct or enum: the value it is called on.
    pub receiver: Option<Receiver>,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    /// False for a function in a trait that each type has to write itself, and for
    /// one of the standard library that is part of the VM.
    pub has_body: bool,
    /// True if the compiler wrote this for a type that asks for it.
    pub is_derived: bool,
    /// For a function in C, which has no body: what stands behind `extern`, such as `SDL3` or `sound.c`.
    pub library: Option<Ident>,
    pub body: Block,
}

/// `self`, `mut self` or `take self`.
#[derive(Debug)]
pub struct Receiver {
    pub mode: Mode,
    /// Called `self`.
    pub name: Ident,
}

#[derive(Debug)]
pub struct Param {
    pub name: Ident,
    pub mode: Mode,
    pub ty: TypeExpr,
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
        ty: Option<TypeExpr>,
        mutable: bool,
        init: Expr,
    },
    /// `target = value`, or `target op= value` when `op` is set. The target is
    /// a variable, or a field or element somewhere inside one.
    Assign {
        target: Expr,
        op: Option<BinOp>,
        value: Expr,
    },
    Expr(Expr),
    Return(Option<Expr>),
    If(If),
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
    /// `for name in items`, with two names for a position or key as well.
    ForEach {
        names: Vec<Ident>,
        items: Expr,
        body: Block,
    },
    /// `scope { ... }`, or `scope limit 10 { ... }`
    Scope {
        limit: Option<Expr>,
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

/// `coefficient` / 10^`scale`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decimal {
    pub coefficient: u128,
    pub scale: u32,
}

impl Decimal {
    /// The most digits one can have, and also the most behind the point.
    pub const DIGITS: u32 = 34;
}

#[derive(Debug)]
pub enum ExprKind {
    Int(i64),
    /// A number that only a UInt64 can be.
    LargeInt(u64),
    Float(f64),
    Decimal(Decimal),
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
    /// `func(args)`, where `func` is more than a name, as in `actions[key](game)`.
    CallValue {
        func: Box<Expr>,
        args: Vec<Arg>,
    },
    /// `base.name(args)`. Also how a variant with values is written, in which
    /// case the base is the name of the enum.
    MethodCall {
        base: Box<Expr>,
        name: Ident,
        args: Vec<Arg>,
    },
    /// `value?`
    Try(Box<Expr>),
    /// `spawn call`
    Spawn(Box<Expr>),
    Match {
        value: Box<Expr>,
        arms: Vec<Arm>,
    },
    /// `if a { b } else { c }` where a value is needed.
    If(If),
    /// `unsafe { ... }`, as a statement or a value.
    Unsafe(Block),
    /// `base.name`, or a variant without values.
    Field {
        base: Box<Expr>,
        name: Ident,
    },
    /// `base[key]`
    Index {
        base: Box<Expr>,
        key: Box<Expr>,
    },
    /// `[item, ...]`
    List(Vec<Expr>),
    /// `[key: value, ...]`, or `[:]` if it is empty.
    Map(Vec<(Expr, Expr)>),
    /// `Name { field: value, ... }`
    Struct {
        name: Path,
        fields: Vec<(Ident, Expr)>,
    },
}

/// `if` / `else if` arms in order, then the optional `else`.
#[derive(Debug)]
pub struct If {
    pub arms: Vec<(Cond, Block)>,
    pub otherwise: Option<Block>,
}

#[derive(Debug)]
pub enum Cond {
    Is(Expr),
    /// `let pattern = value`
    Let {
        pattern: Pattern,
        value: Expr,
    },
}

#[derive(Debug)]
pub struct Arm {
    pub pattern: Pattern,
    pub body: ArmBody,
}

#[derive(Debug)]
pub enum Pattern {
    /// `Variant`, `Variant(name, ...)` or `_`.
    Variant { name: Ident, bindings: Vec<Ident> },
    /// An Int, `true`, `false`, a String without `${...}`, or a name in another module, such as `keys.UP` or
    /// `godot.Node.PROCESS_MODE_ALWAYS`.
    Value(Expr),
}

impl Pattern {
    pub fn span(&self) -> Span {
        match self {
            Pattern::Variant { name, .. } => name.span,
            Pattern::Value(value) => value.span,
        }
    }
}

#[derive(Debug)]
pub enum ArmBody {
    Value(Expr),
    Block(Block),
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
    /// `~`
    BitNot,
}

impl UnOp {
    pub fn symbol(self) -> &'static str {
        match self {
            UnOp::Neg => "-",
            UnOp::Not => "!",
            UnOp::BitNot => "~",
        }
    }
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
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    /// Whether it works with the bits of a number.
    pub fn is_bits(self) -> bool {
        self.is_shift() || matches!(self, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor)
    }

    pub fn is_shift(self) -> bool {
        matches!(self, BinOp::Shl | BinOp::Shr)
    }

    /// Whether it gives a Bool.
    pub fn is_question(self) -> bool {
        use BinOp::*;
        matches!(self, Eq | Ne | Lt | Le | Gt | Ge | And | Or)
    }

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
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        }
    }
}
