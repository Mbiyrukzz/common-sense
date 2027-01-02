use std::collections::HashMap;
use std::rc::Rc;

use cns_bytecode::{
    self as bytecode, ArgsIdx, Collection, Const, ConstIdx, Files, FuncIdx, Function, Instr,
    MAX_REGS, Module, Pos, Reg, Target, Ty,
};
use cns_sema::hir::{BinOp, FuncId, LocalId, UnOp};
use cns_syntax::{Diagnostic, Source, Sources, Span};

use crate::layout::{Contents, Kind};
use crate::mir::*;

pub fn generate(
    bodies: &[Body],
    collections: Vec<Contents>,
    main: FuncId,
    sources: &Sources,
) -> Result<Module, Diagnostic> {
    if let Some(body) = bodies.get(usize::from(u16::MAX)) {
        return Err(too_large(body, "too many functions"));
    }
    if collections.len() > usize::from(u16::MAX) {
        return Err(too_large(
            &bodies[main],
            "too many types of List, Map, Task and Channel",
        ));
    }
    let mut consts = Consts::default();
    let lines: Vec<Lines> = sources.files().iter().map(Lines::new).collect();
    let funcs = bodies
        .iter()
        .map(|body| {
            let source = sources.index(body.name_span);
            function(body, source, &collections, &mut consts, &lines[source])
        })
        .collect::<Result<_, _>>()?;
    Ok(Module {
        sources: sources.files().iter().map(|s| s.name.clone()).collect(),
        collections: collections.into_iter().map(collection).collect(),
        consts: consts.values,
        funcs,
        entry: FuncIdx(main as u16),
    })
}

fn collection(contents: Contents) -> Collection {
    let value = Files::sort(contents.parts.iter().copied());
    match contents.kind {
        Kind::List(_) | Kind::Array(..) => Collection::List(value),
        Kind::Map(key) => Collection::Map {
            key: Files::sort(key.iter().copied()),
            value,
        },
        Kind::Task => Collection::Task(value),
        Kind::Channel => Collection::Channel(value),
        // Godot is only in native programs, so the VM never has more than an empty one.
        Kind::Link | Kind::Object => Collection::Link,
    }
}

/// Numbers registers for these types. Each file has numbers of its own.
fn number(types: &[Ty]) -> Vec<Reg> {
    let (mut words, mut objects) = (0.., 0..);
    let number = |ty: &Ty| match ty.is_object() {
        true => objects.next().map(Reg::object),
        false => words.next().map(Reg::word),
    };
    types.iter().filter_map(number).collect()
}

fn too_large(body: &Body, message: &str) -> Diagnostic {
    Diagnostic::new("E0401", body.name_span, message, "limit reached here")
        .help("split this into smaller parts")
}

#[derive(Default)]
struct Consts {
    values: Vec<Const>,
    /// Floats are keyed by their bits.
    ints: HashMap<i64, ConstIdx>,
    floats: HashMap<u64, ConstIdx>,
    strs: HashMap<String, ConstIdx>,
    /// By where they are.
    tables: HashMap<*const Table, ConstIdx>,
}

impl Consts {
    fn add(&mut self, value: Const) -> ConstIdx {
        let next = ConstIdx(self.values.len() as u32);
        let idx = match &value {
            Const::Int(n) => *self.ints.entry(*n).or_insert(next),
            Const::Float(f) => *self.floats.entry(f.to_bits()).or_insert(next),
            Const::Str(s) => *self.strs.entry(s.clone()).or_insert(next),
            Const::List(_) => next,
        };
        if idx == next {
            self.values.push(value);
        }
        idx
    }

    fn table(&mut self, table: &Rc<Table>) -> ConstIdx {
        if let Some(&known) = self.tables.get(&Rc::as_ptr(table)) {
            return known;
        }
        let (mut words, mut objects) = (Vec::new(), Vec::new());
        for value in &table.values {
            match value {
                Value::Int(n) => words.push(*n),
                Value::Float(n) => words.push(n.to_bits() as i64),
                Value::Bool(is) => words.push((*is).into()),
                Value::Str(text) => objects.push(self.add(Const::Str(text.clone()))),
                Value::Table(table) => objects.push(self.table(table)),
            }
        }
        let idx = self.add(Const::List(bytecode::Table {
            of: table.of,
            size: table.size as u32,
            words,
            objects,
        }));
        self.tables.insert(Rc::as_ptr(table), idx);
        idx
    }
}

/// Turns positions in a file into line and column numbers.
pub struct Lines<'s> {
    source: &'s Source,
    starts: Vec<usize>,
}

impl<'s> Lines<'s> {
    pub fn new(source: &'s Source) -> Self {
        let breaks = source.text.match_indices('\n').map(|(i, _)| i + 1);
        Lines {
            source,
            starts: std::iter::once(0).chain(breaks).collect(),
        }
    }

    /// What the source says there. If that is more than one line, only the first.
    pub fn text(&self, span: Span) -> String {
        let at = |position: u32| (position - self.source.start) as usize;
        let text = &self.source.text[at(span.start)..at(span.end)];
        match text.split_once('\n') {
            Some((first, _)) => format!("{} ...", first.trim_end()),
            None => text.to_string(),
        }
    }

    pub fn pos(&self, span: Span) -> Pos {
        let offset = (span.start - self.source.start) as usize;
        let line = self.starts.partition_point(|&start| start <= offset);
        let column = self.source.text[self.starts[line - 1]..offset]
            .chars()
            .count()
            + 1;
        Pos {
            line: line as u32,
            col: column as u32,
        }
    }
}

fn function(
    body: &Body,
    source: usize,
    collections: &[Contents],
    consts: &mut Consts,
    lines: &Lines,
) -> Result<Function, Diagnostic> {
    if body.locals.len() > MAX_REGS {
        return Err(too_large(body, "function has too many variables"));
    }
    let next = skip_empty(&body.blocks);
    let order = reachable(&body.blocks, &next);
    let mut emitter = Emitter {
        body,
        regs: number(&body.locals),
        collections,
        consts,
        lines,
        args: Vec::new(),
        code: Vec::new(),
        debug: Vec::new(),
    };
    // Jumps are first emitted with block ids, then patched to addresses.
    let mut address = vec![0; body.blocks.len()];
    for (i, &id) in order.iter().enumerate() {
        address[id] = emitter.code.len();
        let end = redirect(&body.blocks[id].end, &next);
        emitter.block(&body.blocks[id], end, order.get(i + 1).copied());
    }
    if emitter.args.len() > usize::from(u16::MAX) {
        return Err(too_large(body, "function has too many call arguments"));
    }
    for instr in &mut emitter.code {
        if let Instr::Jump { to } | Instr::JumpIf { to, .. } | Instr::JumpIfNot { to, .. } = instr {
            *to = Target(address[to.idx()] as u32);
        }
    }
    let params = Files::sort(body.locals[..body.params].iter().copied()).count();
    Ok(Function {
        name: body.name.clone(),
        source: source as u32,
        params: Files {
            words: params.words as u16,
            objects: params.objects as u16,
        },
        results: Files::sort(body.results.iter().copied()),
        regs: Files::sort(body.locals.iter().copied()),
        args: emitter.args,
        code: emitter.code,
        debug: emitter.debug,
    })
}

/// For each block, the block to jump to in its place: itself, or if it does
/// nothing but jump elsewhere, the end of that chain of jumps.
pub fn skip_empty(blocks: &[Block]) -> Vec<BlockId> {
    let hop = |id: BlockId| match blocks[id].end {
        Terminator::Goto(next) if blocks[id].stmts.is_empty() => Some(next),
        _ => None,
    };
    let mut skip: Vec<Option<BlockId>> = vec![None; blocks.len()];
    for start in 0..blocks.len() {
        let mut chain = Vec::new();
        let mut id = start;
        // `while true {}` is a chain that never ends, so stop on a repeat:
        // the first visit marks a block as its own destination.
        while skip[id].is_none() {
            skip[id] = Some(id);
            chain.push(id);
            match hop(id) {
                Some(next) => id = next,
                None => break,
            }
        }
        let end = skip[id].unwrap_or(id);
        for id in chain {
            skip[id] = Some(end);
        }
    }
    skip.into_iter().flatten().collect()
}

pub fn redirect(end: &Terminator, next: &[BlockId]) -> Terminator {
    match *end {
        Terminator::Goto(id) => Terminator::Goto(next[id]),
        Terminator::Branch { cond, yes, no } => Terminator::Branch {
            cond,
            yes: next[yes],
            no: next[no],
        },
        _ => end.clone(),
    }
}

/// The blocks that can be reached from the first one, in reverse postorder:
/// except for loops, every block comes before the ones it leads to.
pub fn reachable(blocks: &[Block], next: &[BlockId]) -> Vec<BlockId> {
    let mut seen = vec![false; blocks.len()];
    let mut order = Vec::new();
    // The flag is set once everything after the block has been placed.
    let mut work = vec![(0, false)];
    while let Some((id, done)) = work.pop() {
        if done {
            order.push(id);
            continue;
        }
        if std::mem::replace(&mut seen[id], true) {
            continue;
        }
        work.push((id, true));
        match redirect(&blocks[id].end, next) {
            Terminator::Goto(next) => work.push((next, false)),
            // `no` is visited first so that `yes` ends up right after `id`.
            Terminator::Branch { yes, no, .. } => work.extend([(yes, false), (no, false)]),
            Terminator::Return(_) | Terminator::Fail(_) | Terminator::Stop { .. } => {}
            Terminator::Open => unreachable!("reachable blocks are finished"),
        }
    }
    order.reverse();
    order
}

struct Emitter<'a> {
    body: &'a Body,
    /// The register of each local.
    regs: Vec<Reg>,
    collections: &'a [Contents<'a>],
    consts: &'a mut Consts,
    lines: &'a Lines<'a>,
    args: Vec<Reg>,
    code: Vec<Instr>,
    debug: Vec<Pos>,
}

impl Emitter<'_> {
    fn reg(&self, local: LocalId) -> Reg {
        self.regs[local]
    }

    /// The number of a part of an element in `from`, among the words or among
    /// the objects.
    fn part(&self, from: LocalId, part: usize) -> u8 {
        let Ty::Collection(idx) = self.body.locals[from] else {
            unreachable!("only collections have elements");
        };
        let parts = self.collections[idx.idx()].parts;
        let same = |ty: &&Ty| ty.is_object() == parts[part].is_object();
        parts[..part].iter().filter(same).count() as u8
    }

    fn emit(&mut self, instr: Instr, span: Span) {
        self.code.push(instr);
        self.debug.push(self.lines.pos(span));
    }

    fn block(&mut self, block: &Block, end: Terminator, next: Option<BlockId>) {
        for stmt in &block.stmts {
            let instr = match &stmt.kind {
                // The program is stopped before that.
                StmtKind::CallC(_) | StmtKind::Godot(_) => continue,
                StmtKind::Assign(dst, value) => self.rvalue(self.reg(*dst), value),
                StmtKind::Print(src) => Instr::Print {
                    src: self.reg(*src),
                },
                StmtKind::Clear(local) => Instr::Clear {
                    reg: self.reg(*local),
                },
                StmtKind::SetPart { to, at, part, src } => {
                    let part = self.part(*to, *part);
                    let (to, at, src) = (self.reg(*to), self.reg(*at), self.reg(*src));
                    match src.is_object() {
                        true => Instr::SetObject { to, at, part, src },
                        false => Instr::Set { to, at, part, src },
                    }
                }
                StmtKind::Push { list, values, .. } => Instr::Push {
                    list: self.reg(*list),
                    values: self.arg_list(values),
                },
                StmtKind::Insert { list, at, values } => Instr::Insert {
                    list: self.reg(*list),
                    at: self.reg(*at),
                    values: self.arg_list(values),
                },
                StmtKind::Put { map, key, values } => Instr::Put {
                    map: self.reg(*map),
                    key: self.arg_list(key),
                    values: self.arg_list(values),
                },
                StmtKind::Remove { from, at } => Instr::Remove {
                    from: self.reg(*from),
                    at: self.reg(*at),
                },
                StmtKind::OpenScope { limit: None } => Instr::OpenScope {},
                StmtKind::OpenScope { limit: Some(limit) } => Instr::OpenLimited {
                    limit: self.reg(*limit),
                },
                StmtKind::JoinScope => Instr::JoinScope {},
                StmtKind::CancelScope => Instr::CancelScope {},
                StmtKind::Cancel(task) => Instr::Cancel {
                    task: self.reg(*task),
                },
                StmtKind::WaitAtMost {
                    done,
                    task,
                    duration,
                } => Instr::WaitAtMost {
                    done: self.reg(*done),
                    task: self.reg(*task),
                    duration: self.reg(*duration),
                },
                StmtKind::Sleep(duration) => Instr::Sleep {
                    duration: self.reg(*duration),
                },
                StmtKind::Send { channel, values } => Instr::Send {
                    channel: self.reg(*channel),
                    values: self.arg_list(values),
                },
                StmtKind::Receive { channel, results } => Instr::Receive {
                    channel: self.reg(*channel),
                    results: self.arg_list(results),
                },
                StmtKind::Close(channel) => Instr::Close {
                    channel: self.reg(*channel),
                },
                StmtKind::Spawn { task, func, args } => Instr::Spawn {
                    dst: self.reg(*task),
                    func: FuncIdx(*func as u16),
                    args: self.arg_list(args),
                },
                StmtKind::Wait { task, results } => Instr::Wait {
                    task: self.reg(*task),
                    results: self.arg_list(results),
                },
                StmtKind::Sort { list, unsigned } => Instr::Sort {
                    list: self.reg(*list),
                    unsigned: *unsigned,
                },
                StmtKind::Native {
                    func,
                    args,
                    results,
                } => Instr::Native {
                    func: *func,
                    args: self.arg_list(args),
                    results: self.arg_list(results),
                },
                StmtKind::Call {
                    func,
                    args,
                    results,
                } => Instr::Call {
                    func: FuncIdx(*func as u16),
                    args: self.arg_list(args),
                    results: self.arg_list(results),
                },
            };
            self.emit(instr, stmt.span);
        }
        let span = block.end_span;
        let to = |id: BlockId| Target(id as u32);
        match end {
            Terminator::Goto(id) => {
                if next != Some(id) {
                    self.emit(Instr::Jump { to: to(id) }, span);
                }
            }
            Terminator::Branch { cond, yes, no } => {
                let cond = self.reg(cond);
                if next == Some(yes) {
                    self.emit(Instr::JumpIfNot { cond, to: to(no) }, span);
                } else {
                    self.emit(Instr::JumpIf { cond, to: to(yes) }, span);
                    if next != Some(no) {
                        self.emit(Instr::Jump { to: to(no) }, span);
                    }
                }
            }
            Terminator::Return(values) => {
                let values = self.arg_list(&values);
                self.emit(Instr::Return { values }, span);
            }
            Terminator::Fail(condition) => {
                let text = self.consts.add(Const::Str(self.lines.text(condition)));
                self.emit(Instr::Fail { text }, span);
            }
            Terminator::Stop { what, why } => {
                let text = self.consts.add(Const::Str(self.lines.text(what)));
                let why = self.reg(why);
                self.emit(Instr::Stop { text, why }, span);
            }
            Terminator::Open => unreachable!("reachable blocks are finished"),
        }
    }

    fn arg_list(&mut self, args: &[LocalId]) -> ArgsIdx {
        if args.is_empty() {
            return ArgsIdx(0);
        }
        // Words come first.
        let regs = args.iter().map(|&arg| self.reg(arg));
        let (mut args, words): (Vec<Reg>, _) = regs.partition(|reg| reg.is_object());
        args.splice(0..0, words);
        self.add_args(&args)
    }

    fn add_args(&mut self, args: &[Reg]) -> ArgsIdx {
        // A long list literal names the same registers over and over.
        let last = self.args.len().saturating_sub(args.len());
        let start = if self.args[last..] == *args {
            last
        } else {
            let end = self.args.len();
            self.args.extend_from_slice(args);
            end
        };
        // May wrap; `function` rejects the result in that case.
        ArgsIdx(start as u16)
    }

    fn rvalue(&mut self, dst: Reg, value: &Rvalue) -> Instr {
        match value {
            Rvalue::Int(n) => match i32::try_from(*n) {
                Ok(value) => Instr::LoadInt { dst, value },
                Err(_) => self.constant(dst, Const::Int(*n)),
            },
            Rvalue::Float(f) => self.constant(dst, Const::Float(*f)),
            Rvalue::Bool(value) => Instr::LoadBool { dst, value: *value },
            Rvalue::Str(s) => Instr::LoadObject {
                dst,
                value: self.consts.add(Const::Str(s.clone())),
            },
            Rvalue::Copy(src) | Rvalue::Move(src) => {
                let src = self.reg(*src);
                match (dst.is_object(), value) {
                    (false, _) => Instr::Copy { dst, src },
                    (true, Rvalue::Move(_)) => Instr::Move { dst, src },
                    (true, _) => Instr::Share { dst, src },
                }
            }
            Rvalue::Table(table) => Instr::LoadObject {
                dst,
                value: self.consts.table(table),
            },
            Rvalue::New | Rvalue::WithRoom(_) => Instr::New { dst },
            Rvalue::Filled(count, values) => Instr::Fill {
                dst,
                count: self.reg(*count),
                values: self.arg_list(values),
            },
            Rvalue::Channel(size) => Instr::NewChannel {
                dst,
                size: self.reg(*size),
            },
            Rvalue::Len(src) => Instr::Len {
                dst,
                src: self.reg(*src),
            },
            Rvalue::Number { from, at, form } => Instr::Unpack {
                dst,
                from: self.reg(*from),
                at: self.reg(*at),
                form: *form,
            },
            Rvalue::Find(from, key) => Instr::Find {
                dst,
                from: self.reg(*from),
                key: self.arg_list(key),
            },
            Rvalue::Locate(map, key) => Instr::Locate {
                dst,
                map: self.reg(*map),
                key: self.arg_list(key),
            },
            Rvalue::Part {
                from,
                at,
                part,
                take,
            } => {
                let part = self.part(*from, *part);
                let (from, at) = (self.reg(*from), self.reg(*at));
                match (dst.is_object(), take) {
                    (true, true) => Instr::Take {
                        dst,
                        from,
                        at,
                        part,
                    },
                    (true, false) => Instr::GetObject {
                        dst,
                        from,
                        at,
                        part,
                    },
                    (false, _) => Instr::Get {
                        dst,
                        from,
                        at,
                        part,
                    },
                }
            }
            Rvalue::Keys(map) => Instr::Keys {
                dst,
                map: self.reg(*map),
            },
            Rvalue::Values(map) => Instr::Values {
                dst,
                map: self.reg(*map),
            },
            Rvalue::Calc(op, a, b) => Instr::Calc {
                dst,
                a: self.reg(*a),
                b: self.reg(*b),
                op: *op,
            },
            Rvalue::Convert(op, src) => Instr::Convert {
                dst,
                src: self.reg(*src),
                op: *op,
            },
            Rvalue::Unary(op, src) => {
                let float = self.body.locals[*src] == Ty::Float;
                let src = self.reg(*src);
                match op {
                    UnOp::Not => Instr::Not { dst, src },
                    UnOp::Neg if float => Instr::NegFloat { dst, src },
                    UnOp::Neg => Instr::NegInt { dst, src },
                    UnOp::BitNot => unreachable!("lowering makes a `Convert` of it"),
                }
            }
            Rvalue::Binary(op, a, b) => {
                binary(*op, self.body.locals[*a], dst, self.reg(*a), self.reg(*b))
            }
            Rvalue::IntToFloat(src) => Instr::IntToFloat {
                dst,
                src: self.reg(*src),
            },
            Rvalue::FloatToInt(src) => Instr::FloatToInt {
                dst,
                src: self.reg(*src),
            },
            Rvalue::Format(parts) => {
                let regs: Vec<Reg> = parts.iter().map(|&part| self.reg(part)).collect();
                Instr::Format {
                    dst,
                    args: self.add_args(&regs),
                    count: parts.len() as u16,
                }
            }
        }
    }

    fn constant(&mut self, dst: Reg, value: Const) -> Instr {
        Instr::LoadConst {
            dst,
            value: self.consts.add(value),
        }
    }
}

fn binary(op: BinOp, ty: Ty, dst: Reg, a: Reg, b: Reg) -> Instr {
    match (op, ty) {
        (BinOp::Add, Ty::Int) => Instr::AddInt { dst, a, b },
        (BinOp::Sub, Ty::Int) => Instr::SubInt { dst, a, b },
        (BinOp::Mul, Ty::Int) => Instr::MulInt { dst, a, b },
        (BinOp::Div, Ty::Int) => Instr::DivInt { dst, a, b },
        (BinOp::Rem, Ty::Int) => Instr::RemInt { dst, a, b },
        (BinOp::Add, Ty::Float) => Instr::AddFloat { dst, a, b },
        (BinOp::Sub, Ty::Float) => Instr::SubFloat { dst, a, b },
        (BinOp::Mul, Ty::Float) => Instr::MulFloat { dst, a, b },
        (BinOp::Div, Ty::Float) => Instr::DivFloat { dst, a, b },
        (BinOp::Rem, Ty::Float) => Instr::RemFloat { dst, a, b },
        (BinOp::Eq, Ty::Int) => Instr::EqInt { dst, a, b },
        (BinOp::Lt, Ty::Int) => Instr::LtInt { dst, a, b },
        (BinOp::Le, Ty::Int) => Instr::LeInt { dst, a, b },
        (BinOp::Eq, Ty::Float) => Instr::EqFloat { dst, a, b },
        (BinOp::Lt, Ty::Float) => Instr::LtFloat { dst, a, b },
        (BinOp::Le, Ty::Float) => Instr::LeFloat { dst, a, b },
        (BinOp::Eq, Ty::Bool) => Instr::EqBool { dst, a, b },
        (BinOp::Eq, Ty::Str | Ty::Bytes) => Instr::EqStr { dst, a, b },
        (BinOp::Lt, Ty::Str) => Instr::LtStr { dst, a, b },
        (BinOp::Le, Ty::Str) => Instr::LeStr { dst, a, b },
        _ => unreachable!("lowering does not produce {op:?} on {ty:?}"),
    }
}
