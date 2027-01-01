use std::rc::Rc;

use cns_bytecode::whole::{Calc, Convert};
use cns_bytecode::{CollectionIdx, Native, Number, Ty};
use cns_sema::hir::{BinOp, FuncId, LocalId, OnlyOne, UnOp};
use cns_syntax::Span;

use crate::externals::InC;
use crate::godot::ToGodot;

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
    /// What happens to values that move, for the ownership check. Generates no code.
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
    /// Why the value cannot be copied, if that is so.
    pub only_one: Option<OnlyOne>,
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
    /// Frees the collection in a local.
    Clear(LocalId),
    Print(LocalId),
    /// Calls a function in C. This is only for native programs. The parameters stay where they are.
    CallC(Rc<InC>),
    /// Asks Godot for something. This is also only for native programs, and everything stays where it is.
    Godot(Rc<ToGodot>),
    /// `results` receives what the function hands back, in order.
    Call {
        func: FuncId,
        args: Vec<LocalId>,
        results: Vec<LocalId>,
    },
    /// Unlike with `Call`, nothing is moved.
    Native {
        func: Native,
        args: Vec<LocalId>,
        results: Vec<LocalId>,
    },
    /// With a limit, only so many of its tasks run at once.
    OpenScope {
        limit: Option<LocalId>,
    },
    /// Waits for the tasks in the innermost scope, and closes it.
    JoinScope,
    /// Stops the tasks in the innermost scope, and closes it.
    CancelScope,
    /// Like `Call`, but `task` receives something to wait for.
    Spawn {
        task: LocalId,
        func: FuncId,
        args: Vec<LocalId>,
    },
    Wait {
        task: LocalId,
        results: Vec<LocalId>,
    },
    /// Waits for a Duration at most. `done` receives whether the task is done,
    /// and the task stays where it is.
    WaitAtMost {
        done: LocalId,
        task: LocalId,
        duration: LocalId,
    },
    /// Stops a task.
    Cancel(LocalId),
    Sleep(LocalId),
    Send {
        channel: LocalId,
        values: Vec<LocalId>,
    },
    /// `results` receives an Option.
    Receive {
        channel: LocalId,
        results: Vec<LocalId>,
    },
    Close(LocalId),
    // These change a collection. Other collections are moved into it.
    SetPart {
        to: LocalId,
        at: LocalId,
        part: usize,
        src: LocalId,
    },
    Push {
        list: LocalId,
        values: Vec<LocalId>,
        /// Whether it comes from `WithRoom`, and has not got all elements yet.
        has_room: bool,
    },
    Insert {
        list: LocalId,
        at: LocalId,
        values: Vec<LocalId>,
    },
    Put {
        map: LocalId,
        /// Several if the key is a struct.
        key: Vec<LocalId>,
        values: Vec<LocalId>,
    },
    Remove {
        from: LocalId,
        at: LocalId,
    },
    /// If `unsigned`, the highest bit of an Int is no sign.
    Sort {
        list: LocalId,
        unsigned: bool,
    },
}

impl StmtKind {
    /// True if this moves a collection out of `local`.
    pub fn moves(&self, local: LocalId) -> bool {
        match self {
            StmtKind::Assign(_, Rvalue::Move(src)) => *src == local,
            StmtKind::Assign(_, Rvalue::Filled(_, values)) => values.contains(&local),
            StmtKind::Clear(src) | StmtKind::Cancel(src) | StmtKind::SetPart { src, .. } => {
                *src == local
            }
            StmtKind::Call { args, .. } | StmtKind::Spawn { args, .. } => args.contains(&local),
            StmtKind::Wait { task, .. } => *task == local,
            StmtKind::Push { values, .. }
            | StmtKind::Send { values, .. }
            | StmtKind::Insert { values, .. }
            | StmtKind::Put { values, .. } => values.contains(&local),
            _ => false,
        }
    }

    pub fn writes(&self, local: LocalId) -> bool {
        match self {
            StmtKind::Assign(dst, _)
            | StmtKind::Spawn { task: dst, .. }
            | StmtKind::WaitAtMost { done: dst, .. } => *dst == local,
            StmtKind::Call { results, .. }
            | StmtKind::Native { results, .. }
            | StmtKind::Wait { results, .. }
            | StmtKind::Receive { results, .. } => results.contains(&local),
            StmtKind::CallC(call) => call.writes(local),
            StmtKind::Godot(asked) => asked.results.contains(&local),
            _ => false,
        }
    }
}

#[derive(Debug)]
pub enum Rvalue {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Copy(LocalId),
    /// Like `Copy`, but the source is not used again until it is written.
    Move(LocalId),
    Unary(UnOp, LocalId),
    /// Never `Ne`, `Gt`, `Ge`, `And` or `Or`: lowering rewrites those.
    Binary(BinOp, LocalId, LocalId),
    /// What an Int has no operator for: other whole numbers, and bits.
    Calc(Calc, LocalId, LocalId),
    /// The same for a single number.
    Convert(Convert, LocalId),
    IntToFloat(LocalId),
    FloatToInt(LocalId),
    Format(Vec<LocalId>),
    /// An empty collection.
    New,
    /// An Array that is there from the start.
    Table(Rc<Table>),
    /// An empty List or Array with room for this many elements, which are pushed next.
    WithRoom(usize),
    /// An Array of this many elements, which all are these values. Collections are moved into it.
    Filled(LocalId, Vec<LocalId>),
    /// A Channel of this size.
    Channel(LocalId),
    Len(LocalId),
    /// The position of a key in a collection, or -1. The key of a List is one Int.
    Find(LocalId, Vec<LocalId>),
    /// The position of a key in a Map, which has to exist.
    Locate(LocalId, Vec<LocalId>),
    /// The number at a position in Bytes, where all of it is there.
    Number {
        from: LocalId,
        at: LocalId,
        form: Number,
    },
    /// Part of the element at a position. If it is a collection, `take` moves
    /// it out and leaves an empty one.
    Part {
        from: LocalId,
        at: LocalId,
        part: usize,
        take: bool,
    },
    Keys(LocalId),
    Values(LocalId),
}

/// An Array of which everything is known.
#[derive(Debug)]
pub struct Table {
    pub of: CollectionIdx,
    pub size: usize,
    /// The slots of all elements, one element after another, or of a single one that all are the same as.
    pub values: Vec<Value>,
}

#[derive(Clone, Debug)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Table(Rc<Table>),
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
    /// Stops the program, because the condition here is false.
    Fail(Span),
    /// Stops the program, because what is written here has no value. The String says what is
    /// there instead. Only tests have this.
    Stop {
        what: Span,
        why: LocalId,
    },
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
            Terminator::Return(_)
            | Terminator::Fail(_)
            | Terminator::Stop { .. }
            | Terminator::Open => (None, None),
        };
        first.into_iter().chain(second)
    }
}
