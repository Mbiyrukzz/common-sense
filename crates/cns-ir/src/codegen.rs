use std::collections::HashMap;

use cns_bytecode::{
    ArgsIdx, Collection, Const, ConstIdx, FuncIdx, Function, Instr, MAX_REGS, Module, Pos, Reg,
    Target, Ty,
};
use cns_sema::hir::{BinOp, FuncId, LocalId, UnOp};
use cns_syntax::{Diagnostic, Source, Sources, Span};

use crate::mir::*;

pub fn generate(
    bodies: &[Body],
    collections: Vec<Collection>,
    main: FuncId,
    sources: &Sources,
) -> Result<Module, Diagnostic> {
    if let Some(body) = bodies.get(usize::from(u16::MAX)) {
        return Err(too_large(body, "too many functions"));
    }
    if collections.len() > usize::from(u16::MAX) {
        return Err(too_large(&bodies[main], "too many types of List and Map"));
    }
    let mut consts = Consts::default();
    let lines: Vec<Lines> = sources.files().iter().map(Lines::new).collect();
    let funcs = bodies
        .iter()
        .map(|body| {
            let source = sources.index(body.name_span);
            function(body, source, &mut consts, &lines[source])
        })
        .collect::<Result<_, _>>()?;
    Ok(Module {
        sources: sources.files().iter().map(|s| s.name.clone()).collect(),
        collections,
        consts: consts.values,
        funcs,
        entry: FuncIdx(main as u16),
    })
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
}

impl Consts {
    fn add(&mut self, value: Const) -> ConstIdx {
        let next = ConstIdx(self.values.len() as u32);
        let idx = match &value {
            Const::Int(n) => *self.ints.entry(*n).or_insert(next),
            Const::Float(f) => *self.floats.entry(f.to_bits()).or_insert(next),
            Const::Str(s) => *self.strs.entry(s.clone()).or_insert(next),
        };
        if idx == next {
            self.values.push(value);
        }
        idx
    }
}

/// Turns positions in a file into line and column numbers.
struct Lines<'s> {
    source: &'s Source,
    starts: Vec<usize>,
}

impl<'s> Lines<'s> {
    fn new(source: &'s Source) -> Self {
        let breaks = source.text.match_indices('\n').map(|(i, _)| i + 1);
        Lines {
            source,
            starts: std::iter::once(0).chain(breaks).collect(),
        }
    }

    fn pos(&self, span: Span) -> Pos {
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
    Ok(Function {
        name: body.name.clone(),
        source: source as u32,
        params: body.params as u16,
        results: body.results.clone(),
        regs: body.locals.clone(),
        args: emitter.args,
        code: emitter.code,
        debug: emitter.debug,
    })
}

/// For each block, the block to jump to in its place: itself, or if it does
/// nothing but jump elsewhere, the end of that chain of jumps.
fn skip_empty(blocks: &[Block]) -> Vec<BlockId> {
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

fn redirect(end: &Terminator, next: &[BlockId]) -> Terminator {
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
fn reachable(blocks: &[Block], next: &[BlockId]) -> Vec<BlockId> {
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
            Terminator::Return(_) => {}
            Terminator::Open => unreachable!("reachable blocks are finished"),
        }
    }
    order.reverse();
    order
}

fn reg(local: LocalId) -> Reg {
    Reg(local as u16)
}

struct Emitter<'a> {
    body: &'a Body,
    consts: &'a mut Consts,
    lines: &'a Lines<'a>,
    args: Vec<Reg>,
    code: Vec<Instr>,
    debug: Vec<Pos>,
}

impl Emitter<'_> {
    fn emit(&mut self, instr: Instr, span: Span) {
        self.code.push(instr);
        self.debug.push(self.lines.pos(span));
    }

    fn block(&mut self, block: &Block, end: Terminator, next: Option<BlockId>) {
        for stmt in &block.stmts {
            let instr = match &stmt.kind {
                StmtKind::Assign(dst, value) => self.rvalue(reg(*dst), value),
                StmtKind::Print(src) => Instr::Print { src: reg(*src) },
                StmtKind::Clear(local) => Instr::Clear { reg: reg(*local) },
                StmtKind::SetPart { to, at, part, src } => Instr::Set {
                    to: reg(*to),
                    at: reg(*at),
                    part: *part as u8,
                    src: reg(*src),
                },
                StmtKind::Push { list, values } => Instr::Push {
                    list: reg(*list),
                    values: self.arg_list(values),
                },
                StmtKind::Insert { list, at, values } => Instr::Insert {
                    list: reg(*list),
                    at: reg(*at),
                    values: self.arg_list(values),
                },
                StmtKind::Put { map, key, values } => Instr::Put {
                    map: reg(*map),
                    key: reg(*key),
                    values: self.arg_list(values),
                },
                StmtKind::Remove { from, at } => Instr::Remove {
                    from: reg(*from),
                    at: reg(*at),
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
                let cond = reg(cond);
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
            Terminator::Open => unreachable!("reachable blocks are finished"),
        }
    }

    fn arg_list(&mut self, args: &[LocalId]) -> ArgsIdx {
        if args.is_empty() {
            return ArgsIdx(0);
        }
        let args = args.iter().map(|&arg| reg(arg));
        // A long list literal names the same registers over and over.
        let last = self.args.len().saturating_sub(args.len());
        let start = if self.args[last..].iter().copied().eq(args.clone()) {
            last
        } else {
            let end = self.args.len();
            self.args.extend(args);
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
            Rvalue::Str(s) => self.constant(dst, Const::Str(s.clone())),
            Rvalue::Copy(src) => Instr::Copy {
                dst,
                src: reg(*src),
            },
            Rvalue::Move(src) => Instr::Move {
                dst,
                src: reg(*src),
            },
            Rvalue::New => Instr::New { dst },
            Rvalue::Len(src) => Instr::Len {
                dst,
                src: reg(*src),
            },
            Rvalue::Find(from, key) => Instr::Find {
                dst,
                from: reg(*from),
                key: reg(*key),
            },
            Rvalue::Locate(map, key) => Instr::Locate {
                dst,
                map: reg(*map),
                key: reg(*key),
            },
            Rvalue::Part {
                from,
                at,
                part,
                take,
            } => {
                let (from, at, part) = (reg(*from), reg(*at), *part as u8);
                match take {
                    true => Instr::Take {
                        dst,
                        from,
                        at,
                        part,
                    },
                    false => Instr::Get {
                        dst,
                        from,
                        at,
                        part,
                    },
                }
            }
            Rvalue::Keys(map) => Instr::Keys {
                dst,
                map: reg(*map),
            },
            Rvalue::Values(map) => Instr::Values {
                dst,
                map: reg(*map),
            },
            Rvalue::Unary(op, src) => {
                let float = self.body.locals[*src] == Ty::Float;
                let src = reg(*src);
                match op {
                    UnOp::Not => Instr::Not { dst, src },
                    UnOp::Neg if float => Instr::NegFloat { dst, src },
                    UnOp::Neg => Instr::NegInt { dst, src },
                }
            }
            Rvalue::Binary(op, a, b) => binary(*op, self.body.locals[*a], dst, reg(*a), reg(*b)),
            Rvalue::IntToFloat(src) => Instr::IntToFloat {
                dst,
                src: reg(*src),
            },
            Rvalue::FloatToInt(src) => Instr::FloatToInt {
                dst,
                src: reg(*src),
            },
            Rvalue::Format(parts) => Instr::Format {
                dst,
                args: self.arg_list(parts),
                count: parts.len() as u16,
            },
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
        (BinOp::Eq, Ty::Str) => Instr::EqStr { dst, a, b },
        _ => unreachable!("lowering does not produce {op:?} on {ty:?}"),
    }
}
