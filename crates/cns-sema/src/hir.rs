//! The checked program: names are resolved to ids and every expression has a
//! type. Producing one means the program is well typed.

use std::collections::HashSet;
use std::rc::Rc;

pub use cns_bytecode::{Native, Whole, whole};
pub use cns_godot::{ClassId, Group, KindId};
use cns_syntax::Span;
pub use cns_syntax::ast::{BinOp, Decimal, Mode, UnOp};

use crate::effects::Effects;
use whole::CalcOp;

/// Index into `Program::structs`.
pub type StructId = usize;
/// Index into `Program::enums`.
pub type EnumId = usize;
/// Index into `Program::lists`.
pub type ListId = usize;
/// Index into `Program::arrays`.
pub type ArrayId = usize;
/// Index into `Program::maps`.
pub type MapId = usize;
/// Index into `Program::tasks`.
pub type TaskId = usize;
/// Index into `Program::channels`.
pub type ChannelId = usize;
/// Index into `Program::pointers`.
pub type PointerId = usize;
/// Index into `Program::functions`.
pub type FuncTypeId = usize;
/// Index into `Program::params`.
pub type ParamId = usize;
/// The number of a trait, or of one with certain types in it.
pub type TraitId = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Int,
    Float,
    /// All whole numbers except Int, which has its own. In an expression, this is an `Int`; for a UInt64, the one
    /// with the same bits.
    Small(Whole),
    /// Never has more digits than fit into 32 bits, but is a `Float` in an expression.
    Float32,
    Decimal,
    Bool,
    String,
    /// What is in a file: texts, images and all others.
    Bytes,
    Date,
    Time,
    Duration,
    Struct(StructId),
    Enum(EnumId),
    List(ListId),
    /// Always has the same number of elements, which is a part of the type.
    Array(ArrayId),
    Map(MapId),
    Task(TaskId),
    Channel(ChannelId),
    /// Where something is that C has made. In an expression, that is an `Int`: the address, which is never 0.
    Pointer(PointerId),
    /// A function as a value. In an expression, that is an `Int`: its position in `FuncType::named`.
    Func(FuncTypeId),
    /// What a program has of a database. Only the standard library can name this.
    Link,
    /// The same for a transaction. It has one owner.
    OwnLink,
    /// An object of Godot, which has this class or one that belongs to it. In an expression, that is an `Int`: the
    /// number that Godot has given it. If Godot counts who uses such objects, it is like a `Link`.
    Object(ClassId),
    /// A whole number that Godot has names for, such as a key of the keyboard. In an expression, that is an `Int`.
    Named(KindId),
    /// Something inside of Godot. In an expression, that is an `Int`: the number that Godot has given it, or 0.
    Rid,
    /// A type that a generic function or type leaves open.
    Param(ParamId),
    /// Only for what a type parameter asks for. No value has this type.
    Trait(TraitId),
    /// The result of a function that returns nothing.
    Unit,
    /// Stands in for a type that could not be determined, so that one mistake
    /// is reported once. Never present in a program that passed checking.
    Error,
}

impl Type {
    /// Which whole numbers these are.
    pub fn whole(self) -> Option<Whole> {
        match self {
            Type::Int => Some(Whole::Int),
            Type::Small(of) => Some(of),
            _ => None,
        }
    }
}

impl From<Whole> for Type {
    fn from(of: Whole) -> Self {
        match of {
            Whole::Int => Type::Int,
            of => Type::Small(of),
        }
    }
}

/// What an operator does with two whole numbers. The remaining ones are made of these.
pub fn calculation(op: BinOp) -> Option<CalcOp> {
    Some(match op {
        BinOp::Add => CalcOp::Add,
        BinOp::Sub => CalcOp::Sub,
        BinOp::Mul => CalcOp::Mul,
        BinOp::Div => CalcOp::Div,
        BinOp::Rem => CalcOp::Rem,
        BinOp::BitAnd => CalcOp::And,
        BinOp::BitOr => CalcOp::Or,
        BinOp::BitXor => CalcOp::Xor,
        BinOp::Shl => CalcOp::Left,
        BinOp::Shr => CalcOp::Right,
        BinOp::Lt => CalcOp::Lt,
        BinOp::Le => CalcOp::Le,
        _ => return None,
    })
}

/// The same for the methods whose names start with `wrapping`.
pub fn wrapping(op: BinOp) -> CalcOp {
    match op {
        BinOp::Add => CalcOp::AddAround,
        BinOp::Sub => CalcOp::SubAround,
        _ => CalcOp::MulAround,
    }
}

pub type FuncId = usize;
/// Index into `Func::locals`.
pub type LocalId = usize;

#[derive(Debug)]
pub struct Program {
    /// No type contains itself except by way of a List or Map, and each has at
    /// least one field or variant.
    pub structs: Vec<Struct>,
    pub enums: Vec<Enum>,
    pub lists: Vec<List>,
    pub arrays: Vec<Array>,
    pub maps: Vec<Map>,
    pub tasks: Vec<Task>,
    pub channels: Vec<Channel>,
    pub pointers: Vec<Pointer>,
    pub functions: Vec<FuncType>,
    pub params: Vec<Param>,
    /// A generic function is here once for each combination of types it is used
    /// with, so there is no `Param` in any of these.
    pub funcs: Vec<Func>,
    /// Each generic function as written. Only for checks that depend on what it
    /// may do with any type: calls in it do not lead to the right function.
    pub generic: Vec<Func>,
    /// Without a `main`, this is the first test.
    pub main: FuncId,
    /// In the order in which they are written. Empty if they were left out.
    pub tests: Vec<Test>,
    /// Whether Godot runs it. Then `main` is an empty function that nobody has written.
    pub is_for_godot: bool,
    /// What Godot makes and calls.
    pub scripts: Vec<Script>,
    pub effects: Effects,
}

/// A struct that is a kind of node in Godot.
#[derive(Debug)]
pub struct Script {
    /// What it is called in Godot.
    pub name: String,
    pub ty: StructId,
    /// Where it is declared.
    pub span: Span,
    /// The class that Godot makes an object of.
    pub class: ClassId,
    /// The fields that somebody can change in the editor, by their positions.
    pub fields: Vec<(usize, InEditor)>,
    /// The function that gets this object, and gives the struct.
    pub new: FuncId,
    /// What Godot calls: a function of its own, and the one here. That gets the struct first.
    pub calls: Vec<(&'static cns_godot::Function, FuncId)>,
    /// The functions in `new` and `calls`, by their positions in `Effects::funcs`.
    pub written: Vec<usize>,
    /// What others can call by its name, such as an object with a signal.
    pub shared: Vec<Shared>,
}

/// A function of a script that Godot knows by its name, and only calls if somebody asks for it.
#[derive(Debug)]
pub struct Shared {
    pub name: String,
    pub func: FuncId,
    /// Its position in `Effects::funcs`.
    pub written: usize,
    /// What Godot has for its parameters without the struct, and for its result.
    pub params: Vec<FromOthers>,
    pub gives: Option<FromOthers>,
}

#[derive(Clone, Copy, Debug)]
pub struct FromOthers {
    pub value: cns_godot::Value,
    /// False for an Option of an object.
    pub is_needed: bool,
}

/// What Godot's editor has for a field.
#[derive(Clone, Debug)]
pub enum InEditor {
    Whole(Whole),
    Float,
    /// The same with 32 bits.
    Float32,
    Bool,
    Text,
    /// Several numbers, such as a vector or a colour.
    Group(&'static Group),
    /// A variant of an enum without values, by these names.
    Choice(Vec<String>),
    /// A whole number that Godot has names for.
    Named(KindId),
}

#[derive(Debug)]
pub struct Test {
    pub name: String,
    pub has_faults: bool,
    /// The module that it is in, by its position in the source.
    pub module: usize,
    pub func: FuncId,
}

impl Program {
    pub fn compound(&self) -> Compound<'_> {
        Compound {
            structs: &self.structs,
            enums: &self.enums,
            lists: &self.lists,
            arrays: &self.arrays,
            maps: &self.maps,
            tasks: &self.tasks,
            channels: &self.channels,
            has_transactions: true,
        }
    }
}

#[derive(Debug)]
pub struct Struct {
    pub fields: Vec<Field>,
    /// True if it says that it is `Plain`, or has a `Layout`, so that it is copied and has `==`.
    pub plain: bool,
    /// True if only C knows what is in it. No value has such a type.
    pub in_c: bool,
}

impl Struct {
    /// False if it is `Plain`, or only a name for a Link, which is copied.
    pub fn moves(&self) -> bool {
        !self.plain && !matches!(self.fields[..], [Field { ty: Type::Link, .. }])
    }
}

#[derive(Debug)]
pub struct Field {
    pub name: String,
    /// For a field that only the file of the struct can use: where it is
    /// declared.
    pub private: Option<Span>,
    pub ty: Type,
}

#[derive(Debug)]
pub struct Enum {
    pub kind: EnumKind,
    /// `Option` and `Result` have their successful variant first.
    pub variants: Vec<Variant>,
    /// True if it contains something that moves, so that it moves as well.
    pub moves: bool,
}

#[derive(Debug)]
pub struct List {
    pub item: Type,
    /// True if it contains a parameter, so that no value has this type.
    pub is_open: bool,
}

#[derive(Debug)]
pub struct Array {
    /// Never contains a Task.
    pub item: Type,
    /// How many there are. At least 1.
    pub size: usize,
    /// As in `List`.
    pub is_open: bool,
}

#[derive(Debug)]
pub struct Map {
    pub key: Type,
    pub value: Type,
    /// As in `List`.
    pub is_open: bool,
}

/// A call that runs next to others.
#[derive(Debug)]
pub struct Task {
    /// What the function returns. `Unit` if that is nothing.
    pub result: Type,
    /// As in `List`.
    pub is_open: bool,
}

/// Hands values from one task to another.
#[derive(Debug)]
pub struct Channel {
    /// Never contains a Task, nor a Channel of the same type.
    pub item: Type,
    /// As in `List`.
    pub is_open: bool,
}

/// The address of something.
#[derive(Debug)]
pub struct Pointer {
    /// What is there: a type that only C knows, a number, a Bool, another Pointer, or something with a `Layout`.
    pub item: Type,
}

/// What functions have in common that can take the place of each other.
#[derive(Debug)]
pub struct FuncType {
    pub params: Vec<(Mode, Type)>,
    /// `Unit` if there is no result.
    pub ret: Type,
    /// All functions that the program uses as a value of this type.
    pub named: Vec<FuncId>,
}

/// All types that are made from others.
#[derive(Clone, Copy)]
pub struct Compound<'a> {
    pub structs: &'a [Struct],
    pub enums: &'a [Enum],
    pub lists: &'a [List],
    pub arrays: &'a [Array],
    pub maps: &'a [Map],
    pub tasks: &'a [Task],
    pub channels: &'a [Channel],
    /// False if no type has one, which saves looking for it.
    pub has_transactions: bool,
}

/// What cannot be copied, because it ends when its owner says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnlyOne {
    Task,
    Transaction,
}

impl OnlyOne {
    pub fn name(self) -> &'static str {
        match self {
            OnlyOne::Task => "a Task",
            OnlyOne::Transaction => "a Transaction",
        }
    }
}

impl Compound<'_> {
    /// Why a value of this type cannot be copied, if that is so.
    pub fn only_one(self, ty: Type) -> Option<OnlyOne> {
        let own = |ty| ty == Type::OwnLink;
        if self.holds_task(ty) {
            Some(OnlyOne::Task)
        } else if self.has_transactions && self.can_hold(ty, own) {
            Some(OnlyOne::Transaction)
        } else {
            None
        }
    }

    /// True if there can be a Task somewhere in a value of this type. Such a value
    /// has to stay in the scope of the task.
    pub fn holds_task(self, ty: Type) -> bool {
        !self.tasks.is_empty() && self.can_hold(ty, |ty| matches!(ty, Type::Task(_)))
    }

    /// True if a value of type `ty` is, or can have in it, one that is `wanted`.
    pub fn can_hold(self, ty: Type, wanted: impl Fn(Type) -> bool) -> bool {
        // A type can contain itself by way of a List or Map.
        let mut seen = HashSet::new();
        let mut left = vec![ty];
        while let Some(ty) = left.pop() {
            if !seen.insert(ty) {
                continue;
            }
            if wanted(ty) {
                return true;
            }
            match ty {
                Type::Struct(id) => left.extend(self.structs[id].fields.iter().map(|f| f.ty)),
                Type::Enum(id) => {
                    let variants = self.enums[id].variants.iter();
                    left.extend(variants.flat_map(|variant| &variant.payload));
                }
                Type::List(id) => left.push(self.lists[id].item),
                Type::Array(id) => left.push(self.arrays[id].item),
                Type::Map(id) => left.push(self.maps[id].value),
                Type::Task(id) => left.push(self.tasks[id].result),
                Type::Channel(id) => left.push(self.channels[id].item),
                _ => {}
            }
        }
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EnumKind {
    Declared,
    Option,
    Result,
    Json,
    FileError,
}

#[derive(Debug)]
pub struct Variant {
    pub name: String,
    pub payload: Vec<Type>,
    /// Whether `?` may make this out of an error of the type that is in it.
    pub from: bool,
}

impl Variant {
    pub fn new(name: &str, payload: Vec<Type>) -> Self {
        Variant {
            name: name.to_string(),
            payload,
            from: false,
        }
    }
}

#[derive(Debug)]
pub struct Param {
    pub name: String,
    pub constraints: Vec<Constraint>,
    /// Types of the kind `Trait`. No two are the same trait. After those that are
    /// written come those that they require.
    pub traits: Vec<Type>,
    /// How many of the traits are written.
    pub written: usize,
    /// The constraints that the traits require.
    pub implied: Vec<Constraint>,
}

/// What a type has to be able to do to take the place of a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Constraint {
    /// `==` and `!=`
    Equal,
    /// To be copied when it is used, and `Equal`. Declared structs say so themselves.
    Plain,
    /// To be kept in memory in the same way as C does it. Also `Plain`. Only declared structs can say this.
    Layout,
    /// To be the key of a Map. Also `Plain`.
    Key,
    /// `<` and the like, and sorting. Also `Plain`.
    Sortable,
    /// Arithmetic and comparisons. Also `Sortable` and `Text`.
    Number,
    /// To be shown as text.
    Text,
    /// To be turned into JSON. Declared types say so themselves.
    ToJson,
    /// The other way.
    FromJson,
    /// To be a row of a database: `sql.Row`. Declared structs say so themselves, and anything
    /// else can be the only column.
    Row,
    /// To be in a column. Only the standard library can ask for this.
    Column,
}

impl Constraint {
    /// Those that every program can name.
    pub const ALL: [(&str, Constraint); 9] = [
        ("Equal", Constraint::Equal),
        ("Plain", Constraint::Plain),
        ("Layout", Constraint::Layout),
        ("Key", Constraint::Key),
        ("Sortable", Constraint::Sortable),
        ("Number", Constraint::Number),
        ("Text", Constraint::Text),
        ("ToJson", Constraint::ToJson),
        ("FromJson", Constraint::FromJson),
    ];

    /// True if a declared type can say that it has this.
    pub fn is_for_types(self) -> bool {
        matches!(
            self,
            Constraint::Plain
                | Constraint::Layout
                | Constraint::ToJson
                | Constraint::FromJson
                | Constraint::Row
        )
    }

    pub fn includes(self, other: Constraint) -> bool {
        use Constraint::*;
        self == other
            || matches!(
                (self, other),
                (Plain, Equal)
                    | (Key | Sortable | Layout, Plain | Equal)
                    | (Number, Sortable | Plain | Equal | Text)
            )
    }
}

impl Param {
    pub fn allows(&self, constraint: Constraint) -> bool {
        let mut all = self.constraints.iter().chain(&self.implied);
        all.any(|c| c.includes(constraint))
    }

    /// What is `Plain` never moves. Anything else might.
    pub fn moves(&self) -> bool {
        !self.allows(Constraint::Plain)
    }
}

#[derive(Debug)]
pub struct Func {
    /// Includes the types that a generic function was made for.
    pub name: String,
    /// True if it was made from a generic function.
    pub is_instance: bool,
    pub name_span: Span,
    /// The first `params` locals are the parameters.
    pub params: usize,
    pub locals: Vec<Local>,
    pub aliases: Vec<Alias>,
    pub ret: Type,
    /// Set if it is in C. Then there is nothing in `body`.
    pub in_c: Option<InC>,
    pub body: Vec<Stmt>,
}

/// Where a function in C is.
#[derive(Clone, Debug)]
pub struct InC {
    /// What it is called there.
    pub name: String,
    /// The name of a library, such as `SDL3`, or the path of a C file, such as `sound.c`.
    pub library: String,
    /// Where that is written.
    pub span: Span,
}

#[derive(Clone, Debug)]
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
    /// By a loop over a Channel. Unlike with `Loop`, the value belongs to the
    /// function.
    Received,
    Param(Mode),
    /// Holds an element of a List or Map, or a part of one, for a `match`. It
    /// is only there to look at, and still belongs to the collection.
    Item,
}

/// Index into `Func::aliases`.
pub type AliasId = usize;

/// A name that `match` gives to a value that moves inside the matched value. It is not a
/// variable of its own: using it uses that part of the value.
#[derive(Clone, Debug)]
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
        let (name, ty, start) = match self.alias {
            Some(id) => {
                let alias = &aliases[id];
                (alias.name.clone(), alias.ty, alias.place.path.len())
            }
            None => (locals[self.local].name.clone(), locals[self.local].ty, 0),
        };
        with_path(name, ty, &self.path[start..], structs)
    }
}

/// Adds the fields on `path` to a name, as in `user.address.city`.
pub fn with_path(mut name: String, mut ty: Type, path: &[Step], structs: &[Struct]) -> String {
    for step in path {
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

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    /// Both `let` and assignment: by now they mean the same thing.
    Set(Place, Expr),
    /// Assigns to an `Element` whose root is a place. In a Map, assigning to a
    /// whole element adds it if it is missing.
    SetElement {
        target: Expr,
        value: Expr,
    },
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
    /// Goes over the List, Array or Map as it is when the loop starts. With a Channel,
    /// receives values until it is closed.
    ForEach {
        items: Expr,
        /// The variable for the position in a List or Array, or the key in a Map.
        key: Option<LocalId>,
        item: Option<LocalId>,
        body: Vec<Stmt>,
    },
    /// Waits for the tasks that were started in it, or cancels them if it is left
    /// before its end.
    Scope {
        /// How many of its tasks may run at once.
        limit: Option<Expr>,
        body: Vec<Stmt>,
    },
    Break,
    Continue,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Type,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Decimal(Decimal),
    Bool(bool),
    Str(String),
    /// Reads a place and leaves it as it is.
    Place(Place),
    /// Takes a value that `moves` out of a place, which cannot be used afterwards.
    Move(Place),
    /// Reads an element of a List, Array or Map, or a part of one.
    Element(Box<Element>),
    /// What the target of a `SetElement` held before.
    Old,
    /// Duplicates a value.
    Copy(Box<Expr>),
    /// A field of a value that is not in a variable.
    Field(Box<Expr>, usize),
    /// A new struct: field positions and values, in evaluation order.
    Struct(Vec<(usize, Expr)>),
    /// A new enum: which variant, and the values that come with it.
    Variant(usize, Vec<Expr>),
    /// A new List, or an Array with as many elements as it has to have.
    List(Vec<Expr>),
    /// An Array in which each element is this, and how many there are.
    Filled(Box<Expr>, usize),
    /// An Array that is, or is in, a constant: a `List` or `Filled`, in which everything is calculated. Its
    /// uses share it, as it can be large.
    Fixed(Rc<Expr>),
    /// Keys and values, in evaluation order.
    Map(Vec<(Expr, Expr)>),
    /// A built-in method. If it changes the List or Map, its base has a `root`.
    Method {
        on: Method,
        base: Box<Expr>,
        args: Vec<Expr>,
    },
    /// Yields the first value of the first variant. For any other variant,
    /// makes the function return that variant in its own return type. If the function has another
    /// type of error, this says which variant of that the error goes into.
    Try(Box<Expr>, Option<usize>),
    /// The same in a test, which has nobody to return an error to. So it stops the program,
    /// and this String says what is there instead of the value.
    TryInTest {
        value: Box<Expr>,
        why: Box<Expr>,
    },
    /// The error that the `why` around this is about.
    Failure,
    Match(Box<Match>),
    /// `-` also works on a Duration.
    Unary(UnOp, Box<Expr>),
    /// Both operands have the same type, unless a Duration is multiplied with or
    /// divided by an Int.
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call(FuncId, Vec<Arg>),
    /// Calls the function in a new task.
    Spawn(FuncId, Vec<Expr>),
    /// Waits for a Task, and gives its result.
    Wait(Box<Expr>),
    /// The same as an Option, or as a Bool if the task gives nothing. If the task is
    /// not done after this Duration, it is stopped.
    WaitAtMost(Box<Expr>, Box<Expr>),
    /// Stops a Task.
    Cancel(Box<Expr>),
    /// Pauses for a Duration.
    Sleep(Box<Expr>),
    /// A new Channel with room for this many values.
    Channel(Box<Expr>),
    /// Stops the program if this is false.
    Assert(Box<Expr>),
    Print(Box<Expr>),
    /// From any other number to any whole number.
    ToInt(Box<Expr>),
    /// From any other number to a Float or Float32.
    ToFloat(Box<Expr>),
    /// The whole number that has the lowest bits of this one.
    Low(Box<Expr>),
    /// The whole number with the same bytes in the opposite order.
    SwapBytes(Box<Expr>),
    /// Adds, subtracts or multiplies two whole numbers of a type, of which only the lowest bits count.
    Wrapping(BinOp, Box<Expr>, Box<Expr>),
    /// The Bytes of a value that has a `Layout`.
    ToBytes(Box<Expr>),
    /// The other way: from these Bytes, starting at this position. Gives an Option.
    FromBytes(Box<Expr>, Box<Expr>),
    /// Calls a function of the VM. It only reads its arguments, and gives
    /// something new.
    Native(Native, Vec<Expr>),
    /// Does something with raw memory.
    Raw(RawOp, Vec<Expr>),
    /// Asks Godot for something.
    Godot(Asked, Vec<Expr>),
    /// The same object of Godot, as one of a class that its own belongs to. Also works on an Option of one, and between an Int and
    /// what is one in an expression.
    Up(Box<Expr>),
    /// Joins the text form of each part. Covers `"${...}"`, `to_string` and
    /// `+` on strings.
    Format(Vec<Expr>),
}

/// What Godot does.
#[derive(Clone, Copy, Debug)]
pub enum Asked {
    /// It calls this function of a class. If that is for an object, this comes before the other arguments. An object that can be
    /// missing is an Option, and so is one that it gives.
    Call(ClassId, &'static cns_godot::Function),
    /// It makes an object.
    New(ClassId),
    /// It says whether an object is there, and has this class. Gives an Option of the same one.
    From(ClassId),
    /// An object of this class becomes an `Object`, which can be anything. A program counts who uses that, also if Godot does not.
    Hold(ClassId),
    /// It makes a Callable, out of an object and the name of one of its functions.
    Callable,
    /// An empty list, Dictionary or Callable, or a Variant with nothing in it. This is only an argument, and stands for what a call
    /// leaves out.
    Nothing,
}

impl Asked {
    /// As a program would write it, such as `Node3D.rotate_y`.
    pub fn name(self) -> String {
        let (class, func) = match self {
            Asked::Call(class, func) => (class, func.name),
            Asked::New(class) => (class, "new"),
            Asked::From(class) => (class, "from"),
            Asked::Hold(class) => (class, "hold"),
            Asked::Callable => return "Callable.new".to_string(),
            Asked::Nothing => return "nothing".to_string(),
        };
        format!("{}.{func}", cns_godot::Classes::all().get(class).name)
    }
}

/// No class has two functions with the same name.
impl PartialEq for Asked {
    fn eq(&self, other: &Asked) -> bool {
        self.name() == other.name()
    }
}

impl Eq for Asked {}

#[derive(Clone, Debug)]
pub struct Element {
    /// The List, Array or Map.
    pub of: Expr,
    /// The position or key.
    pub key: Expr,
    /// The part of the element. Only has fields.
    pub path: Vec<Step>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Len,
    /// Gives an Option, to look at only if the element moves.
    Get,
    Has,
    Push,
    Insert,
    Pop,
    /// On a List: gives the element, which has to exist.
    RemoveAt,
    /// On a Map: gives an Option.
    RemoveKey,
    /// On a List: gives the element, and leaves an empty one there. Only `std/lists` has this.
    TakeOut,
    Keys,
    Values,
    /// On an Array.
    ToList,
    /// On a List of something that has `<`.
    Sort,
    /// On a List of String.
    Join,
    // On a List of Tasks, which is given away.
    /// Gives a List with the results, or nothing if the tasks do.
    WaitAll,
    /// Gives a Result: a List with all values, or the first error.
    WaitAllOk,
    // On a Channel. These wait if they have to.
    Send,
    /// Gives an Option.
    Receive,
    Close,
}

impl Method {
    /// True if it changes the List or Map.
    pub fn changes(self) -> bool {
        use Method::*;
        match self {
            Push | Insert | Pop | RemoveAt | RemoveKey | TakeOut | Sort => true,
            Len | Get | Has | Keys | Values | ToList | Join => false,
            WaitAll | WaitAllOk | Send | Receive | Close => false,
        }
    }

    /// True if calling it does more than giving a value.
    pub fn acts(self) -> bool {
        use Method::*;
        self.changes() || matches!(self, WaitAll | WaitAllOk | Send | Receive | Close)
    }
}

#[derive(Clone, Debug)]
pub struct Match {
    /// Where the matched value is.
    pub place: Place,
    /// If the value was not in a variable yet, it is first stored in `place`.
    pub init: Option<Expr>,
    /// The first arm that fits is used. Together they cover every value.
    pub arms: Vec<Arm>,
}

#[derive(Clone, Debug)]
pub struct Arm {
    pub fits: Fits,
    /// Values copied out of the variant into variables of the arm.
    pub copies: Vec<(LocalId, Place)>,
    /// Names for parts of the matched value itself.
    pub aliases: Vec<AliasId>,
    pub body: ArmBody,
}

impl Arm {
    /// One that needs nothing from the matched value.
    pub fn plain(fits: Fits, body: ArmBody) -> Self {
        Arm {
            fits,
            copies: Vec::new(),
            aliases: Vec::new(),
            body,
        }
    }
}

/// Which values an arm is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Fits {
    All,
    Variant(usize),
    Bool(bool),
    Int(i64),
    Text(String),
}

#[derive(Clone, Debug)]
pub enum ArmBody {
    Value(Expr),
    /// If the `match` produces a value, a block never runs to its end.
    Block(Vec<Stmt>),
}

/// Something an expression does besides computing a value.
pub enum Action<'e> {
    Uses(&'e Place),
    Moves(&'e Place),
    /// A call may change this place.
    Changes(&'e Place),
    /// Evaluation may stop halfway and leave the function or loop.
    Leaves,
}

impl Action<'_> {
    /// The variable whose value from before is gone after this.
    pub fn ends(&self) -> Option<LocalId> {
        match self {
            Action::Moves(place) | Action::Changes(place) => Some(place.local),
            Action::Uses(_) | Action::Leaves => None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Arg {
    /// For a parameter that is read or taken.
    Value(Expr),
    /// For a `mut` parameter: what the function may change. Has a `root`.
    Mut(Expr),
}

/// A piece of a function.
#[derive(Clone, Copy)]
pub enum Piece<'e> {
    Stmt(&'e Stmt),
    Expr(&'e Expr),
}

/// Calls `visit` for each statement and expression in here, in the order in which they are written, and
/// for those around others first.
pub fn walk<'e>(stmts: &'e [Stmt], visit: &mut dyn FnMut(Piece<'e>)) {
    for stmt in stmts {
        visit(Piece::Stmt(stmt));
        match &stmt.kind {
            StmtKind::Set(_, value) | StmtKind::Expr(value) => value.walk(visit),
            StmtKind::SetElement { target, value } => {
                target.walk(visit);
                value.walk(visit);
            }
            StmtKind::Return(value) => value.iter().for_each(|value| value.walk(visit)),
            StmtKind::If { arms, otherwise } => {
                for (cond, body) in arms {
                    cond.walk(visit);
                    walk(body, visit);
                }
                walk(otherwise, visit);
            }
            StmtKind::While { cond, body, .. } => {
                cond.walk(visit);
                walk(body, visit);
            }
            StmtKind::For {
                start, end, body, ..
            } => {
                start.walk(visit);
                end.walk(visit);
                walk(body, visit);
            }
            StmtKind::ForEach { items, body, .. } => {
                items.walk(visit);
                walk(body, visit);
            }
            StmtKind::Scope { limit, body } => {
                limit.iter().for_each(|limit| limit.walk(visit));
                walk(body, visit);
            }
            StmtKind::Break | StmtKind::Continue => {}
        }
    }
}

/// The function that is called here, if this is a call.
pub fn called(piece: Piece) -> Option<FuncId> {
    match piece {
        Piece::Expr(Expr {
            kind: ExprKind::Call(func, _) | ExprKind::Spawn(func, _),
            ..
        }) => Some(*func),
        _ => None,
    }
}

impl Func {
    /// The functions that this one calls itself, also in new tasks.
    pub fn calls(&self) -> Vec<FuncId> {
        let mut calls = Vec::new();
        walk(&self.body, &mut |piece| calls.extend(called(piece)));
        calls
    }
}

impl Program {
    /// For each function, whether it is one of these, or is called by one, however long the way is.
    pub fn needed(&self, first: impl IntoIterator<Item = FuncId>) -> Vec<bool> {
        let mut needed = vec![false; self.funcs.len()];
        let mut left: Vec<FuncId> = first.into_iter().collect();
        while let Some(id) = left.pop() {
            if !std::mem::replace(&mut needed[id], true) {
                left.extend(self.funcs[id].calls());
            }
        }
        needed
    }
}

/// What can be done with raw memory. If there is a Pointer, it comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawOp {
    /// The Pointer with an address.
    At,
    /// The address of a Pointer.
    Address,
    /// The Pointer that is so many elements away.
    Plus,
    /// The element that is so many away.
    Read,
    /// Which one, and the value.
    Write,
    ReadBytes,
    WriteBytes,
    /// From where, to where and how many.
    Copy,
    /// Where, the value and how many.
    Fill,
    Allocate,
    Free,
}

impl RawOp {
    /// What it calls, if that needs `unsafe`. It is the effect of whoever does this.
    pub fn reaches(self) -> Option<Native> {
        Some(match self {
            RawOp::At | RawOp::Address | RawOp::Plus => return None,
            RawOp::Read => Native::LoadWhole,
            RawOp::Write => Native::StoreWhole,
            RawOp::ReadBytes => Native::LoadBytes,
            RawOp::WriteBytes => Native::StoreBytes,
            RawOp::Copy => Native::CopyRaw,
            RawOp::Fill => Native::RepeatRaw,
            RawOp::Allocate => Native::AllocateRaw,
            RawOp::Free => Native::FreeRaw,
        })
    }
}

impl Expr {
    /// The function of the VM that this calls, if it is one that depends on more than its arguments, or
    /// changes something.
    pub fn calls_native(&self) -> Option<Native> {
        match self.kind {
            ExprKind::Native(func, _) => Some(func),
            ExprKind::Raw(op, _) => op.reaches(),
            _ => None,
        }
    }

    /// The same as `walk`, for this expression and all that is in it.
    pub fn walk<'e>(&'e self, visit: &mut dyn FnMut(Piece<'e>)) {
        visit(Piece::Expr(self));
        match &self.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Decimal(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Place(_)
            | ExprKind::Move(_)
            | ExprKind::Old
            | ExprKind::Failure => {}
            ExprKind::Element(element) => {
                element.of.walk(visit);
                element.key.walk(visit);
            }
            ExprKind::Copy(inner)
            | ExprKind::Field(inner, _)
            | ExprKind::Filled(inner, _)
            | ExprKind::SwapBytes(inner)
            | ExprKind::ToBytes(inner)
            | ExprKind::Try(inner, _)
            | ExprKind::Unary(_, inner)
            | ExprKind::Wait(inner)
            | ExprKind::Cancel(inner)
            | ExprKind::Sleep(inner)
            | ExprKind::Channel(inner)
            | ExprKind::Assert(inner)
            | ExprKind::Print(inner)
            | ExprKind::ToInt(inner)
            | ExprKind::ToFloat(inner)
            | ExprKind::Low(inner)
            | ExprKind::Up(inner) => inner.walk(visit),
            ExprKind::Fixed(inner) => inner.walk(visit),
            ExprKind::Struct(fields) => fields.iter().for_each(|(_, value)| value.walk(visit)),
            ExprKind::Variant(_, values)
            | ExprKind::List(values)
            | ExprKind::Spawn(_, values)
            | ExprKind::Native(_, values)
            | ExprKind::Raw(_, values)
            | ExprKind::Godot(_, values)
            | ExprKind::Format(values) => values.iter().for_each(|value| value.walk(visit)),
            ExprKind::Map(entries) => {
                for (key, value) in entries {
                    key.walk(visit);
                    value.walk(visit);
                }
            }
            ExprKind::Method { base, args, .. } => {
                base.walk(visit);
                args.iter().for_each(|arg| arg.walk(visit));
            }
            ExprKind::TryInTest {
                value: first,
                why: second,
            }
            | ExprKind::Binary(_, first, second)
            | ExprKind::Wrapping(_, first, second)
            | ExprKind::FromBytes(first, second)
            | ExprKind::WaitAtMost(first, second) => {
                first.walk(visit);
                second.walk(visit);
            }
            ExprKind::Match(found) => {
                found.init.iter().for_each(|init| init.walk(visit));
                for arm in &found.arms {
                    match &arm.body {
                        ArmBody::Value(value) => value.walk(visit),
                        ArmBody::Block(body) => walk(body, visit),
                    }
                }
            }
            ExprKind::Call(_, args) => {
                for arg in args {
                    let (Arg::Value(value) | Arg::Mut(value)) = arg;
                    value.walk(visit);
                }
            }
        }
    }

    /// The variable, or part of one, that this is or is an element of.
    pub fn root(&self) -> Option<&Place> {
        match &self.kind {
            ExprKind::Place(place) => Some(place),
            ExprKind::Element(element) => element.of.root(),
            _ => None,
        }
    }

    /// True for a value that still belongs to a List or Map.
    pub fn is_borrowed(&self) -> bool {
        match &self.kind {
            ExprKind::Element(_) => true,
            ExprKind::Method { on, .. } => *on == Method::Get,
            ExprKind::Field(inner, _) | ExprKind::Try(inner, _) => inner.is_borrowed(),
            ExprKind::TryInTest { value, .. } => value.is_borrowed(),
            _ => false,
        }
    }

    /// Like `actions`, for an expression that says what to change.
    fn target_actions(&self, visit: &mut dyn FnMut(Action)) {
        match &self.kind {
            ExprKind::Place(place) => visit(Action::Changes(place)),
            ExprKind::Element(element) => {
                element.of.target_actions(visit);
                element.key.actions(visit);
            }
            _ => self.actions(visit),
        }
    }

    /// Calls `visit` for every action in this expression. Blocks in it are not
    /// searched, because the expression is abandoned once one runs.
    pub fn actions(&self, visit: &mut dyn FnMut(Action)) {
        match &self.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Decimal(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Fixed(_)
            | ExprKind::Failure
            | ExprKind::Old => {}
            ExprKind::Element(element) => {
                element.of.actions(visit);
                element.key.actions(visit);
            }
            ExprKind::List(items) => items.iter().for_each(|item| item.actions(visit)),
            ExprKind::Map(entries) => {
                for (key, value) in entries {
                    key.actions(visit);
                    value.actions(visit);
                }
            }
            ExprKind::Method { on, base, args } => {
                if on.changes() {
                    base.target_actions(visit);
                } else {
                    base.actions(visit);
                }
                args.iter().for_each(|arg| arg.actions(visit));
            }
            ExprKind::Place(place) => visit(Action::Uses(place)),
            ExprKind::Move(place) => visit(Action::Moves(place)),
            ExprKind::Copy(inner)
            | ExprKind::Field(inner, _)
            | ExprKind::Filled(inner, _)
            | ExprKind::SwapBytes(inner)
            | ExprKind::ToBytes(inner)
            | ExprKind::Unary(_, inner)
            | ExprKind::Print(inner)
            | ExprKind::Wait(inner)
            | ExprKind::Cancel(inner)
            | ExprKind::Sleep(inner)
            | ExprKind::Channel(inner)
            | ExprKind::Assert(inner)
            | ExprKind::ToInt(inner)
            | ExprKind::ToFloat(inner)
            | ExprKind::Low(inner)
            | ExprKind::Up(inner) => inner.actions(visit),
            ExprKind::Binary(_, a, b)
            | ExprKind::Wrapping(_, a, b)
            | ExprKind::FromBytes(a, b)
            | ExprKind::WaitAtMost(a, b) => {
                a.actions(visit);
                b.actions(visit);
            }
            ExprKind::Try(inner, _) => {
                inner.actions(visit);
                visit(Action::Leaves);
            }
            // Nothing in the function runs after it has stopped the program.
            ExprKind::TryInTest { value, .. } => value.actions(visit),
            ExprKind::Variant(_, values)
            | ExprKind::Native(_, values)
            | ExprKind::Raw(_, values)
            | ExprKind::Godot(_, values)
            | ExprKind::Spawn(_, values) => values.iter().for_each(|value| value.actions(visit)),
            ExprKind::Match(found) => {
                visit(Action::Uses(&found.place));
                if let Some(init) = &found.init {
                    init.actions(visit);
                }
                for arm in &found.arms {
                    match &arm.body {
                        ArmBody::Value(value) => value.actions(visit),
                        ArmBody::Block(_) => visit(Action::Leaves),
                    }
                }
            }
            ExprKind::Struct(fields) => fields.iter().for_each(|(_, value)| value.actions(visit)),
            ExprKind::Format(parts) => parts.iter().for_each(|part| part.actions(visit)),
            ExprKind::Call(_, args) => {
                for arg in args {
                    match arg {
                        Arg::Value(value) => value.actions(visit),
                        Arg::Mut(target) => target.target_actions(visit),
                    }
                }
            }
        }
    }
}
