//! Finds the locals that only look at an object, and so need no count of their own.
//!
//! Counting costs little as long as only one task has an object. Once several have it, each change of
//! the count has to wait for the other cores. But most counts say nothing new: in
//! `for name in names { print(name) }`, the List has each name for as long as somebody looks at it.
//!
//! - A *view* is a local that only ever gets a part of another object, a copy of another local, or
//!   something from the source. The locals that have what it is a part of are its *owners*. Nobody
//!   looks at it any more once one of these was changed, given away or written.
//! - A *lent* parameter is one that the function only looks at. The one that calls it still has the
//!   object, and frees it.
//!
//! Where a view is needed longer, or given to somebody else, it is counted as before.

use std::collections::{HashMap, HashSet};

use cns_bytecode::Ty;
use cns_sema::hir::{FuncId, LocalId};

use super::is_text;
use crate::layout::{Contents, Kind};
use crate::mir::*;

/// How large a function may be, in locals times blocks. In a larger one, only parameters are views. No
/// function that somebody wrote comes near this.
const TOO_MUCH: usize = 100_000_000;

/// What happens to an object in a local, in the order in which it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Somebody looks at it.
    Look(LocalId),
    /// Somebody else gets it. A String is shared for that, so this local still has it.
    Give(LocalId),
    /// The same for a parameter of a function, with its number.
    Pass(LocalId, FuncId, usize),
    /// It moves from here, also if it is a String.
    Move(LocalId),
    /// It is changed in its place.
    Change(LocalId),
    /// The local gets another object, which is a part of the one in this local.
    PartOf(LocalId, LocalId),
    /// The local gets the object of this one, which does not have it any more.
    MovedFrom(LocalId, LocalId),
    /// The local gets something from the source, or nothing.
    Constant(LocalId),
    /// The local gets an object that nobody else has counted for it.
    New(LocalId),
}

impl Step {
    /// The local that it is about.
    fn local(self) -> LocalId {
        match self {
            Step::Look(local)
            | Step::Give(local)
            | Step::Pass(local, ..)
            | Step::Move(local)
            | Step::Change(local)
            | Step::PartOf(local, _)
            | Step::MovedFrom(local, _)
            | Step::Constant(local)
            | Step::New(local) => local,
        }
    }
}

/// Calls `step` for all that a statement does with objects.
///
/// If it gives something away or changes it, that comes before what it looks at only afterwards.
fn steps(stmt: &StmtKind, step: &mut impl FnMut(Step)) {
    use Step::*;
    match stmt {
        StmtKind::Assign(dst, value) => {
            let dst = *dst;
            match value {
                Rvalue::Int(_)
                | Rvalue::Float(_)
                | Rvalue::Bool(_)
                | Rvalue::WithRoom(_)
                | Rvalue::Channel(_) => {}
                Rvalue::Str(_) | Rvalue::New | Rvalue::Table(_) => return step(Constant(dst)),
                Rvalue::Copy(src) => {
                    step(Look(*src));
                    return step(PartOf(dst, *src));
                }
                Rvalue::Move(src) => {
                    step(Move(*src));
                    return step(MovedFrom(dst, *src));
                }
                Rvalue::Part {
                    from, take: true, ..
                } => step(Change(*from)),
                Rvalue::Part { from, .. } => {
                    step(Look(*from));
                    return step(PartOf(dst, *from));
                }
                Rvalue::Unary(_, src)
                | Rvalue::Convert(_, src)
                | Rvalue::IntToFloat(src)
                | Rvalue::FloatToInt(src)
                | Rvalue::Len(src)
                | Rvalue::Number { from: src, .. }
                | Rvalue::Keys(src)
                | Rvalue::Values(src) => step(Look(*src)),
                Rvalue::Binary(_, a, b) | Rvalue::Calc(_, a, b) => {
                    step(Look(*a));
                    step(Look(*b));
                }
                Rvalue::Format(parts) => parts.iter().for_each(|&part| step(Look(part))),
                Rvalue::Find(from, key) | Rvalue::Locate(from, key) => {
                    step(Look(*from));
                    key.iter().for_each(|&key| step(Look(key)));
                }
                Rvalue::Filled(_, values) => values.iter().for_each(|&value| step(Give(value))),
            }
            step(New(dst));
        }
        StmtKind::Clear(local) => step(Constant(*local)),
        StmtKind::Print(src) => step(Look(*src)),
        StmtKind::CallC(call) => {
            for arg in &call.args {
                for slot in arg.value.first..arg.value.first + arg.value.count {
                    step(if arg.changes {
                        Change(slot)
                    } else {
                        Look(slot)
                    });
                }
            }
            let changed = call.args.iter().filter(|arg| arg.changes);
            for value in changed.map(|arg| &arg.value).chain(&call.result) {
                (value.first..value.first + value.count).for_each(|slot| step(New(slot)));
            }
        }
        StmtKind::Godot(asked) => {
            asked.looks_at().for_each(|slot| step(Look(slot)));
            asked.results.clone().for_each(|slot| step(New(slot)));
        }
        StmtKind::Call {
            func,
            args,
            results,
        } => {
            let passed = args.iter().enumerate();
            passed.for_each(|(i, &arg)| step(Pass(arg, *func, i)));
            // The function looks at what is lent to it when it has got all others.
            args.iter().for_each(|&arg| step(Look(arg)));
            results.iter().for_each(|&to| step(New(to)));
        }
        StmtKind::Native { args, results, .. } => {
            args.iter().for_each(|&arg| step(Look(arg)));
            results.iter().for_each(|&to| step(New(to)));
        }
        StmtKind::OpenScope { .. }
        | StmtKind::JoinScope
        | StmtKind::CancelScope
        | StmtKind::Sleep(_) => {}
        StmtKind::Spawn { task, args, .. } => {
            args.iter().for_each(|&arg| step(Give(arg)));
            step(New(*task));
        }
        StmtKind::Wait { task, results } => {
            step(Change(*task));
            results.iter().for_each(|&to| step(New(to)));
        }
        StmtKind::WaitAtMost { task, .. } => step(Look(*task)),
        StmtKind::Cancel(task) => step(Change(*task)),
        StmtKind::Send { channel, values } => {
            step(Look(*channel));
            values.iter().for_each(|&value| step(Give(value)));
        }
        StmtKind::Receive { channel, results } => {
            step(Look(*channel));
            results.iter().for_each(|&to| step(New(to)));
        }
        StmtKind::Close(channel) => step(Look(*channel)),
        // What gets in there may be a part of it, and is looked at when it has got another place.
        StmtKind::SetPart { to, src, .. } => {
            step(Change(*to));
            step(Give(*src));
        }
        StmtKind::Push { list, values, .. } | StmtKind::Insert { list, values, .. } => {
            step(Change(*list));
            values.iter().for_each(|&value| step(Give(value)));
        }
        StmtKind::Put { map, key, values } => {
            step(Change(*map));
            key.iter().for_each(|&key| step(Look(key)));
            values.iter().for_each(|&value| step(Give(value)));
        }
        StmtKind::Remove { from, .. } => step(Change(*from)),
        StmtKind::Sort { list, .. } => step(Change(*list)),
    }
}

/// The same for the end of a block.
fn last_steps(end: &Terminator, step: &mut impl FnMut(Step)) {
    if let Terminator::Return(values) = end {
        values.iter().for_each(|&value| step(Step::Move(value)));
    }
}

/// Whether locals of this type can be views. What is there only once cannot, and has its end when nobody
/// has it any more.
fn is_plain(ty: Ty, collections: &[Contents]) -> bool {
    match ty {
        Ty::Collection(idx) => !matches!(
            collections[idx.idx()].kind,
            Kind::Task | Kind::Channel | Kind::Link | Kind::Object
        ),
        _ => ty.is_object(),
    }
}

/// The parameters that are lent, for each function.
pub struct Lent(HashMap<FuncId, Vec<bool>>);

impl Lent {
    /// `first` are the functions with which the program begins, and `show` is the one that the library calls to print, if there
    /// is one.
    pub fn of(
        bodies: &[Body],
        collections: &[Contents],
        used: &[FuncId],
        first: &[FuncId],
        show: Option<FuncId>,
    ) -> Self {
        // These are not only called by the program, but also by Godot, by what starts a task, by C and by the
        // library. None of them has a place to keep the object in.
        let mut others: HashSet<FuncId> = show.into_iter().chain(first.iter().copied()).collect();
        // A collection that a parameter hands on to another one, which has to be lent too.
        let mut passed: Vec<((FuncId, usize), (FuncId, usize))> = Vec::new();
        let mut lent = HashMap::new();
        for &func in used {
            let body = &bodies[func];
            let params = &body.locals[..body.params];
            let plain = params.iter().map(|&ty| is_plain(ty, collections));
            let mut is_lent: Vec<bool> = plain.collect();
            let mut look = |step: Step| match step {
                Step::Look(_) => {}
                // This is counted anyway, no matter who has the String until then.
                Step::Give(local) | Step::Move(local) | Step::Pass(local, ..)
                    if is_text(body.locals[local]) => {}
                Step::Pass(local, to, i) => {
                    if is_lent.get(local) == Some(&true) {
                        passed.push(((func, local), (to, i)));
                    }
                }
                // A List that is given away moves there without being counted, if nobody else has it.
                _ => {
                    if let Some(is_lent) = is_lent.get_mut(step.local()) {
                        *is_lent = false;
                    }
                }
            };
            for block in &body.blocks {
                for stmt in &block.stmts {
                    steps(&stmt.kind, &mut look);
                    match &stmt.kind {
                        StmtKind::Spawn { func, .. } => others.extend([*func]),
                        StmtKind::CallC(call) => others.extend(call.functions()),
                        _ => {}
                    }
                }
                last_steps(&block.end, &mut look);
            }
            lent.insert(func, is_lent);
        }
        for func in others {
            if let Some(params) = lent.get_mut(&func) {
                params.fill(false);
            }
        }
        // Functions can call each other in a circle, so this starts with all that could be lent.
        loop {
            let before = passed.len();
            passed.retain(|&((func, param), (to, i))| {
                let stays = lent[&to][i];
                if !stays {
                    lent.get_mut(&func).expect("it is used")[param] = false;
                }
                stays
            });
            if passed.len() == before {
                return Lent(lent);
            }
        }
    }

    pub fn is(&self, func: FuncId, param: usize) -> bool {
        self.0[&func][param]
    }
}

/// Which locals of a function are views. Lent parameters are too. `order` has the blocks that can
/// be reached.
pub fn views(
    bodies: &[Body],
    collections: &[Contents],
    func: FuncId,
    order: &[BlockId],
    lent: &Lent,
) -> Vec<bool> {
    let body = &bodies[func];
    let mut is_view: Vec<bool> = (body.locals.iter().enumerate())
        .map(|(local, &ty)| match local < body.params {
            true => lent.is(func, local),
            false => is_plain(ty, collections),
        })
        .collect();
    let mut blocks: Vec<Vec<Step>> = vec![Vec::new(); body.blocks.len()];
    for &id in order {
        let mut add = |step: Step| {
            match step {
                Step::Change(local) | Step::New(local) => is_view[local] = false,
                _ => {}
            }
            if body.locals[step.local()].is_object() {
                blocks[id].push(step);
            }
        };
        for stmt in &body.blocks[id].stmts {
            steps(&stmt.kind, &mut add);
        }
        last_steps(&body.blocks[id].end, &mut add);
    }
    if body.locals.len() * order.len() > TOO_MUCH {
        for (local, is_view) in is_view.iter_mut().enumerate() {
            *is_view &= local < body.params;
        }
        return is_view;
    }
    let search = Search {
        body,
        order,
        blocks,
    };
    while search.leave_out(&mut is_view) {}
    is_view
}

struct Search<'a> {
    body: &'a Body,
    order: &'a [BlockId],
    /// What happens in each block.
    blocks: Vec<Vec<Step>>,
}

impl Search<'_> {
    fn steps(&self) -> impl Iterator<Item = Step> {
        self.order.iter().flat_map(|&id| &self.blocks[id]).copied()
    }

    /// Makes those owners that cannot be views, given these. Then, others may not be either.
    fn leave_out(&self, is_view: &mut [bool]) -> bool {
        // What moves out of an owner has a count, and somebody has to have it.
        loop {
            let moved = self.steps().filter_map(|step| match step {
                Step::MovedFrom(to, from) => (is_view[to] && !is_view[from]).then_some(to),
                _ => None,
            });
            let moved: Vec<LocalId> = moved.collect();
            if moved.is_empty() {
                break;
            }
            moved.iter().for_each(|&to| is_view[to] = false);
        }
        let late = self.looked_at_late(is_view);
        late.iter().for_each(|&view| is_view[view] = false);
        !late.is_empty()
    }

    /// The views that somebody looks at when their owners may be gone.
    fn looked_at_late(&self, is_view: &[bool]) -> Vec<LocalId> {
        let parts = self.parts(is_view);
        if parts.is_empty() {
            return Vec::new();
        }
        // The views that are over when each block starts, or nothing if it was not reached yet. Sets
        // only ever grow, so this reaches a fixed point.
        let mut starts: Vec<Option<Set>> = vec![None; self.blocks.len()];
        starts[0] = Some(Set::new(is_view.len()));
        let mut work: Vec<BlockId> = vec![0];
        let mut late = Vec::new();
        while let Some(id) = work.pop() {
            let mut over = starts[id].clone().expect("set before being queued");
            self.follow(id, is_view, &parts, &mut over, &mut |_| {});
            for next in self.body.blocks[id].end.targets() {
                let changed = match &mut starts[next] {
                    Some(known) => known.add_all(&over),
                    unknown => {
                        *unknown = Some(over.clone());
                        true
                    }
                };
                if changed {
                    work.push(next);
                }
            }
        }
        for (id, start) in starts.into_iter().enumerate() {
            if let Some(mut over) = start {
                self.follow(id, is_view, &parts, &mut over, &mut |view| late.push(view));
            }
        }
        late
    }

    /// The views that may be a part of what is in each owner.
    fn parts(&self, is_view: &[bool]) -> HashMap<LocalId, Vec<LocalId>> {
        let mut next: HashMap<LocalId, Vec<LocalId>> = HashMap::new();
        for step in self.steps() {
            if let Step::PartOf(to, from) | Step::MovedFrom(to, from) = step
                && is_view[to]
                && to != from
            {
                next.entry(from).or_default().push(to);
            }
        }
        let mut parts = HashMap::new();
        for &owner in next.keys().filter(|&&local| !is_view[local]) {
            let mut seen = HashSet::new();
            let mut work = vec![owner];
            while let Some(from) = work.pop() {
                let next = next.get(&from).into_iter().flatten();
                work.extend(next.filter(|&&to| seen.insert(to)));
            }
            parts.insert(owner, seen.into_iter().collect());
        }
        parts
    }

    /// Follows a block. `over` has the views whose owners are gone, and `late` gets those that somebody
    /// looks at nevertheless.
    fn follow(
        &self,
        id: BlockId,
        is_view: &[bool],
        parts: &HashMap<LocalId, Vec<LocalId>>,
        over: &mut Set,
        late: &mut impl FnMut(LocalId),
    ) {
        let end = |owner: LocalId, over: &mut Set| {
            let parts = parts.get(&owner).into_iter().flatten();
            parts.for_each(|&view| over.add(view));
        };
        let steps = &self.blocks[id];
        for &step in steps {
            match step {
                Step::Look(local)
                | Step::Give(local)
                | Step::Pass(local, ..)
                | Step::Move(local)
                    if is_view[local] =>
                {
                    if over.has(local) {
                        late(local);
                    }
                }
                Step::Look(_) => {}
                // An owner still has a String that it gave away.
                Step::Give(owner) | Step::Pass(owner, ..) if is_text(self.body.locals[owner]) => {}
                Step::Give(owner) | Step::Pass(owner, ..) => end(owner, over),
                Step::Move(owner) | Step::Change(owner) => end(owner, over),
                Step::PartOf(to, _)
                | Step::MovedFrom(to, _)
                | Step::Constant(to)
                | Step::New(to) => match is_view[to] {
                    true => over.remove(to),
                    false => end(to, over),
                },
            }
        }
    }
}

/// Some of the locals.
#[derive(Clone)]
struct Set(Vec<u64>);

impl Set {
    fn new(locals: usize) -> Self {
        Set(vec![0; locals.div_ceil(64)])
    }

    fn has(&self, local: LocalId) -> bool {
        self.0[local / 64] >> (local % 64) & 1 == 1
    }

    fn add(&mut self, local: LocalId) {
        self.0[local / 64] |= 1 << (local % 64);
    }

    fn remove(&mut self, local: LocalId) {
        self.0[local / 64] &= !(1 << (local % 64));
    }

    /// Whether any of them is new.
    fn add_all(&mut self, others: &Set) -> bool {
        let mut is_new = false;
        for (known, others) in self.0.iter_mut().zip(&others.0) {
            is_new |= others & !*known != 0;
            *known |= others;
        }
        is_new
    }
}
