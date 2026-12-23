use std::collections::HashSet;

use cns_bytecode::Ty;
use cns_sema::hir::{
    self, AliasId, Arg, ArmBody, BinOp, Binding, Effect, Expr, ExprKind, LocalId, Mode, Place,
    Type, UnOp,
};
use cns_syntax::Span;

use crate::layout::Layouts;
use crate::mir::*;

pub fn lower(program: &hir::Program, layouts: &Layouts, func: &hir::Func) -> Body {
    let mut lower = Lower {
        program,
        layouts,
        func,
        first_slots: Vec::new(),
        returned: Vec::new(),
        locals: Vec::new(),
        blocks: Vec::new(),
        current: 0,
        free_temps: Vec::new(),
        used_temps: Vec::new(),
        loops: Vec::new(),
        aliases: Vec::new(),
    };
    let mut params = 0;
    for (i, local) in func.locals.iter().enumerate() {
        let slots = lower.new_slots(local.ty);
        lower.first_slots.push(slots.first);
        if local.binding == Binding::Param(Mode::Mut) {
            lower.returned.extend(slots.iter());
        }
        if i < func.params {
            params += slots.count;
        }
    }
    let results = lower.returned.iter().map(|&slot| lower.locals[slot]);
    let results = results.chain(layouts.slots(func.ret).iter().copied());
    let results = results.collect();

    lower.current = lower.new_block();
    lower.stmts(&func.body);
    if func.ret == Type::Unit {
        lower.end(Terminator::Return(lower.returned.clone()), func.name_span);
    }
    Body {
        name: func.name.clone(),
        name_span: func.name_span,
        params,
        results,
        locals: lower.locals,
        blocks: lower.blocks,
    }
}

/// The run of locals that holds a value: several for a struct or enum, and
/// none for the result of a function that returns nothing.
#[derive(Clone, Copy)]
struct Slots {
    first: LocalId,
    count: usize,
}

impl Slots {
    fn iter(self) -> std::ops::Range<LocalId> {
        self.first..self.first + self.count
    }
}

struct Loop {
    on_continue: BlockId,
    on_break: BlockId,
}

struct Lower<'a> {
    program: &'a hir::Program,
    layouts: &'a Layouts,
    func: &'a hir::Func,
    /// Where each variable of the function starts.
    first_slots: Vec<LocalId>,
    /// The slots of `mut` parameters, which every return hands back.
    returned: Vec<LocalId>,
    locals: Vec<Ty>,
    blocks: Vec<Block>,
    current: BlockId,
    /// A temporary is reused once the instruction that reads it is emitted,
    /// or at the latest when its statement ends.
    free_temps: Vec<(Type, LocalId)>,
    used_temps: Vec<(Type, LocalId)>,
    loops: Vec<Loop>,
    /// The aliases of every `match` arm around the current statement.
    aliases: Vec<AliasId>,
}

impl Lower<'_> {
    fn new_block(&mut self) -> BlockId {
        self.blocks.push(Block {
            stmts: Vec::new(),
            events: Vec::new(),
            end: Terminator::Open,
            end_span: Span::default(),
        });
        self.blocks.len() - 1
    }

    fn emit(&mut self, kind: StmtKind, span: Span) {
        self.blocks[self.current].stmts.push(Stmt { kind, span });
    }

    fn assign(&mut self, dst: LocalId, value: Rvalue, span: Span) {
        self.emit(StmtKind::Assign(dst, value), span);
    }

    fn end(&mut self, end: Terminator, span: Span) {
        let block = &mut self.blocks[self.current];
        block.end = end;
        block.end_span = span;
    }

    /// Ends the current block with a jump to `next` and continues there.
    fn goto_and_enter(&mut self, next: BlockId, span: Span) {
        self.end(Terminator::Goto(next), span);
        self.current = next;
    }

    fn new_slots(&mut self, ty: Type) -> Slots {
        let types = self.layouts.slots(ty);
        let first = self.locals.len();
        self.locals.extend_from_slice(types);
        Slots {
            first,
            count: types.len(),
        }
    }

    fn temp(&mut self, ty: Type) -> Slots {
        let reusable = self.free_temps.iter().position(|temp| temp.0 == ty);
        let slots = match reusable {
            Some(i) => Slots {
                first: self.free_temps.swap_remove(i).1,
                count: self.layouts.slots(ty).len(),
            },
            None => self.new_slots(ty),
        };
        self.used_temps.push((ty, slots.first));
        slots
    }

    /// The slots of a variable or field.
    fn place(&self, place: &Place) -> Slots {
        let variable = self.func.locals[place.local].ty;
        let (offset, ty) = self.layouts.place(variable, place);
        Slots {
            first: self.first_slots[place.local] + offset,
            count: self.layouts.slots(ty).len(),
        }
    }

    /// Notes what happens to a place, for the ownership check.
    fn event(&mut self, kind: EventKind, place: &Place, span: Span) {
        let locals = &self.func.locals;
        // Nothing in other variables can move, so they are left out.
        if !self.layouts.moves(locals[place.local].ty) {
            return;
        }
        let Slots { first, count } = self.place(place);
        let aliases = &self.func.aliases;
        let name = place.name(&self.program.structs, locals, aliases);
        if let Some(alias) = place.alias {
            // The alias itself has to be valid as well.
            self.alias_event(EventKind::Use, alias, name.clone(), span);
        }
        self.blocks[self.current].events.push(Event {
            kind,
            first,
            count,
            name,
            span,
        });
    }

    fn alias_event(&mut self, kind: EventKind, alias: AliasId, name: String, span: Span) {
        self.blocks[self.current].events.push(Event {
            kind,
            first: ALIASES + alias,
            count: 1,
            name,
            span,
        });
    }

    /// Notes that a place was written, which ends all aliases into it.
    fn changed(&mut self, place: &Place, span: Span) {
        for alias in self.aliases.clone() {
            if self.func.aliases[alias].place.overlaps(place) {
                let func = self.func;
                let name = place.name(&self.program.structs, &func.locals, &func.aliases);
                self.alias_event(EventKind::Change, alias, name, span);
            }
        }
    }

    fn copy_slots(&mut self, from: Slots, to: LocalId, span: Span) {
        for (i, slot) in from.iter().enumerate() {
            self.assign(to + i, Rvalue::Copy(slot), span);
        }
    }

    fn release_temps(&mut self) {
        self.free_temps.append(&mut self.used_temps);
    }

    fn stmts(&mut self, stmts: &[hir::Stmt]) {
        for stmt in stmts {
            self.release_temps();
            self.stmt(stmt);
        }
        self.release_temps();
    }

    fn stmt(&mut self, stmt: &hir::Stmt) {
        let span = stmt.span;
        match &stmt.kind {
            hir::StmtKind::Set(place, value) => {
                let to = self.place(place).first;
                let mut needs_old = false;
                value.effects(&mut |effect| match effect {
                    Effect::Uses(used) | Effect::Changes(used) => {
                        needs_old |= used.local == place.local;
                    }
                    Effect::Leaves => needs_old = true,
                });
                let in_steps = matches!(
                    value.kind,
                    ExprKind::Struct(_) | ExprKind::Variant(..) | ExprKind::Match(_)
                );
                if in_steps && needs_old {
                    // These are written one part at a time. The old value must
                    // stay whole while it is still read, as in
                    // `p = Pair { a: p.b, b: p.a }`, or if `?` leaves halfway.
                    let new = self.operand(value);
                    self.copy_slots(new, to, span);
                } else {
                    self.expr_into(value, to);
                }
                self.event(EventKind::Set, place, span);
                self.changed(place, span);
            }
            hir::StmtKind::Expr(expr) => {
                self.operand(expr);
            }
            hir::StmtKind::Return(value) => {
                let value = value.as_ref().map(|v| self.operand(v));
                let mut values = self.returned.clone();
                values.extend(value.into_iter().flat_map(Slots::iter));
                self.end(Terminator::Return(values), span);
                // Whatever follows is unreachable, but still needs a block.
                self.current = self.new_block();
            }
            hir::StmtKind::If { arms, otherwise } => {
                let done = self.new_block();
                for (cond, body) in arms {
                    let yes = self.new_block();
                    let no = self.new_block();
                    self.branch(cond, yes, no);
                    self.current = yes;
                    self.stmts(body);
                    self.end(Terminator::Goto(done), span);
                    self.current = no;
                }
                self.stmts(otherwise);
                self.goto_and_enter(done, span);
            }
            hir::StmtKind::While { cond, body, .. } => {
                let test = self.new_block();
                let inside = self.new_block();
                let done = self.new_block();
                self.goto_and_enter(test, span);
                self.branch(cond, inside, done);
                self.current = inside;
                self.loop_body(body, test, done);
                self.end(Terminator::Goto(test), span);
                self.current = done;
            }
            hir::StmtKind::For {
                local,
                start,
                end,
                body,
            } => {
                let test = self.new_block();
                let inside = self.new_block();
                let step = self.new_block();
                let done = self.new_block();
                // The end is evaluated once, and needs to outlive the
                // statement's temporaries.
                let local = self.first_slots[*local];
                self.expr_into(start, local);
                let limit = self.new_slots(Type::Int).first;
                self.expr_into(end, limit);
                self.goto_and_enter(test, span);
                let more = self.temp(Type::Bool).first;
                self.assign(more, Rvalue::Binary(BinOp::Lt, local, limit), span);
                self.end(
                    Terminator::Branch {
                        cond: more,
                        yes: inside,
                        no: done,
                    },
                    span,
                );
                self.current = inside;
                self.loop_body(body, step, done);
                self.goto_and_enter(step, span);
                // Cannot overflow: the variable is below the limit here.
                let one = self.temp(Type::Int).first;
                self.assign(one, Rvalue::Int(1), span);
                self.assign(local, Rvalue::Binary(BinOp::Add, local, one), span);
                self.end(Terminator::Goto(test), span);
                self.current = done;
            }
            hir::StmtKind::Break | hir::StmtKind::Continue => {
                let target = self.loops.last().expect("checked to be inside a loop");
                let to = match stmt.kind {
                    hir::StmtKind::Break => target.on_break,
                    _ => target.on_continue,
                };
                self.end(Terminator::Goto(to), span);
                self.current = self.new_block();
            }
        }
    }

    fn loop_body(&mut self, body: &[hir::Stmt], on_continue: BlockId, on_break: BlockId) {
        self.loops.push(Loop {
            on_continue,
            on_break,
        });
        self.stmts(body);
        self.loops.pop();
    }

    /// Evaluates a condition and goes to `yes` or `no`.
    fn branch(&mut self, cond: &Expr, yes: BlockId, no: BlockId) {
        match &cond.kind {
            ExprKind::Bool(value) => {
                let to = if *value { yes } else { no };
                self.end(Terminator::Goto(to), cond.span);
            }
            ExprKind::Unary(UnOp::Not, inner) => self.branch(inner, no, yes),
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), a, b) => {
                let second = self.new_block();
                match op {
                    BinOp::And => self.branch(a, second, no),
                    _ => self.branch(a, yes, second),
                }
                self.current = second;
                self.branch(b, yes, no);
            }
            ExprKind::Binary(BinOp::Ne, a, b) => {
                let (a, b) = self.pair(a, b);
                let equal = self.temp(Type::Bool).first;
                self.assign(equal, Rvalue::Binary(BinOp::Eq, a, b), cond.span);
                self.end(
                    Terminator::Branch {
                        cond: equal,
                        yes: no,
                        no: yes,
                    },
                    cond.span,
                );
            }
            _ => {
                let value = self.operand(cond).first;
                self.end(
                    Terminator::Branch {
                        cond: value,
                        yes,
                        no,
                    },
                    cond.span,
                );
            }
        }
    }

    /// Evaluates `expr` and returns the slots that hold it. Variables are used
    /// in place, so the result is only good until the variable changes; see
    /// `operands`.
    fn operand(&mut self, expr: &Expr) -> Slots {
        match &expr.kind {
            ExprKind::Place(place) => {
                self.event(EventKind::Use, place, expr.span);
                self.place(place)
            }
            ExprKind::Move(place) => {
                self.event(EventKind::Move, place, expr.span);
                self.place(place)
            }
            ExprKind::Field(base, index) => {
                let slots = self.operand(base);
                let (offset, ty) = self.layouts.field(base.ty, *index);
                Slots {
                    first: slots.first + offset,
                    count: self.layouts.slots(ty).len(),
                }
            }
            ExprKind::Try(inner) => self.try_operand(inner, expr.span),
            _ => {
                let temp = self.temp(expr.ty);
                self.expr_into(expr, temp.first);
                temp
            }
        }
    }

    /// Evaluates several expressions from left to right. Where a call in a
    /// later one may change a variable, as in `n + next(mut n)`, the value from
    /// before the call is kept.
    fn operands(&mut self, exprs: &[&Expr]) -> Vec<Slots> {
        let mut changed_later = HashSet::new();
        let mut keep = vec![false; exprs.len()];
        for (expr, keep) in exprs.iter().zip(&mut keep).rev() {
            *keep = in_place(expr).is_some_and(|place| changed_later.contains(&place.local));
            expr.effects(&mut |effect| {
                if let Effect::Changes(place) = effect {
                    changed_later.insert(place.local);
                }
            });
        }
        exprs
            .iter()
            .zip(keep)
            .map(|(expr, keep)| {
                let slots = self.operand(expr);
                if !keep {
                    return slots;
                }
                let kept = self.temp(expr.ty);
                self.copy_slots(slots, kept.first, expr.span);
                kept
            })
            .collect()
    }

    /// Evaluates two expressions that `==` or arithmetic works on. For enums
    /// without values that leaves only the Int that tells the variant.
    fn pair(&mut self, a: &Expr, b: &Expr) -> (LocalId, LocalId) {
        let slots = self.operands(&[a, b]);
        (slots[0].first, slots[1].first)
    }

    fn call(&mut self, func: hir::FuncId, args: &[Arg], dst: Slots, span: Span) {
        let values: Vec<&Expr> = args
            .iter()
            .filter_map(|arg| match arg {
                Arg::Value(value) => Some(value),
                Arg::Mut(..) => None,
            })
            .collect();
        let mut values = self.operands(&values).into_iter();
        let mut inputs = Vec::new();
        let mut results = Vec::new();
        for arg in args {
            let slots = match arg {
                Arg::Value(_) => values.next().expect("one for each value"),
                // Passed as it is once the other arguments are evaluated.
                Arg::Mut(place, span) => {
                    self.event(EventKind::Use, place, *span);
                    let slots = self.place(place);
                    results.extend(slots.iter());
                    slots
                }
            };
            inputs.extend(slots.iter());
        }
        // Last, so that in `n = next(mut n)` the assignment wins.
        results.extend(dst.iter());
        let kind = StmtKind::Call {
            func,
            args: inputs,
            results,
        };
        self.emit(kind, span);
        for arg in args {
            if let Arg::Mut(place, span) = arg {
                self.changed(place, *span);
            }
        }
    }

    /// Writes which variant an enum is, and fills the slots this variant does
    /// not use. Its own values must have been written already.
    fn finish_variant(&mut self, ty: Type, variant: usize, dst: LocalId, span: Span) {
        let layouts = self.layouts;
        let slots = layouts.slots(ty);
        let mut used = vec![false; slots.len()];
        for &(start, ty) in layouts.payload(ty, variant) {
            let count = layouts.slots(ty).len();
            used[start..start + count].fill(true);
        }
        self.assign(dst, Rvalue::Int(variant as i64), span);
        for (i, slot) in slots.iter().enumerate().skip(1) {
            if used[i] {
                continue;
            }
            // Bytecode cannot copy a register that was never written.
            let empty = match slot {
                Ty::Int => Rvalue::Int(0),
                Ty::Float => Rvalue::Float(0.0),
                Ty::Bool => Rvalue::Bool(false),
                Ty::Str => Rvalue::Str(String::new()),
            };
            self.assign(dst + i, empty, span);
        }
    }

    /// Goes to `yes` if the enum starting at `tag` is the given variant.
    fn branch_on_variant(
        &mut self,
        tag: LocalId,
        variant: usize,
        yes: BlockId,
        no: BlockId,
        span: Span,
    ) {
        let outer_temps = self.used_temps.len();
        let wanted = self.temp(Type::Int).first;
        let cond = self.temp(Type::Bool).first;
        self.assign(wanted, Rvalue::Int(variant as i64), span);
        self.assign(cond, Rvalue::Binary(BinOp::Eq, tag, wanted), span);
        self.end(Terminator::Branch { cond, yes, no }, span);
        self.reuse_temps(outer_temps);
    }

    /// Evaluates `inner?`: returns from the function if it failed, and gives the
    /// slots of the value inside otherwise.
    fn try_operand(&mut self, inner: &Expr, span: Span) -> Slots {
        let whole = self.operand(inner);
        let (success, failure) = (self.new_block(), self.new_block());
        self.branch_on_variant(whole.first, 0, success, failure, span);

        // The error keeps its type, but the function may return another Result.
        self.current = failure;
        let outer_temps = self.used_temps.len();
        let ret = self.func.ret;
        let failed = self.temp(ret);
        let layouts = self.layouts;
        let errors = layouts.payload(inner.ty, 1);
        for (&(from, ty), &(to, _)) in errors.iter().zip(layouts.payload(ret, 1)) {
            let error = Slots {
                first: whole.first + from,
                count: layouts.slots(ty).len(),
            };
            self.copy_slots(error, failed.first + to, span);
        }
        self.finish_variant(ret, 1, failed.first, span);
        let values = self.returned.iter().copied().chain(failed.iter());
        self.end(Terminator::Return(values.collect()), span);
        self.reuse_temps(outer_temps);

        self.current = success;
        let (start, ty) = layouts.payload(inner.ty, 0)[0];
        Slots {
            first: whole.first + start,
            count: layouts.slots(ty).len(),
        }
    }

    /// Runs the arm that fits. If the `match` produces a value, it ends up in
    /// the slots starting at `dst`.
    fn match_into(&mut self, found: &hir::Match, dst: LocalId, span: Span) {
        if let Some(init) = &found.init {
            let to = self.place(&found.place).first;
            self.expr_into(init, to);
            self.event(EventKind::Set, &found.place, init.span);
        } else {
            self.event(EventKind::Use, &found.place, span);
        }
        let tag = self.place(&found.place).first;
        let done = self.new_block();
        for (i, arm) in found.arms.iter().enumerate() {
            let next = match arm.variant {
                // The arms cover everything, so the last one needs no test.
                Some(variant) if i + 1 < found.arms.len() => {
                    let (fits, next) = (self.new_block(), self.new_block());
                    self.branch_on_variant(tag, variant, fits, next, span);
                    self.current = fits;
                    Some(next)
                }
                _ => None,
            };
            for (variable, part) in &arm.copies {
                let from = self.place(part);
                self.copy_slots(from, self.first_slots[*variable], span);
            }
            for &alias in &arm.aliases {
                self.alias_event(EventKind::Set, alias, String::new(), span);
            }
            let outer_aliases = self.aliases.len();
            self.aliases.extend(&arm.aliases);
            match &arm.body {
                ArmBody::Value(value) => self.expr_into(value, dst),
                ArmBody::Block(body) => {
                    // Statements free all temporaries in use, but those of the
                    // expression around this `match` are still needed.
                    let outer_temps = std::mem::take(&mut self.used_temps);
                    self.stmts(body);
                    self.used_temps = outer_temps;
                }
            }
            self.aliases.truncate(outer_aliases);
            self.end(Terminator::Goto(done), span);
            match next {
                Some(next) => self.current = next,
                None => break,
            }
        }
        self.current = done;
    }

    /// Evaluates `expr` into the slots starting at `dst`. They may belong to a
    /// variable that `expr` reads, so they must not be written until all reads
    /// are done. New structs are the exception; `Set` takes care of those.
    fn expr_into(&mut self, expr: &Expr, dst: LocalId) {
        let span = expr.span;
        let outer_temps = self.used_temps.len();
        let value = match &expr.kind {
            ExprKind::Int(n) => Rvalue::Int(*n),
            ExprKind::Float(f) => Rvalue::Float(*f),
            ExprKind::Bool(b) => Rvalue::Bool(*b),
            ExprKind::Str(s) => Rvalue::Str(s.clone()),
            ExprKind::Place(_) | ExprKind::Move(_) | ExprKind::Field(..) | ExprKind::Try(_) => {
                let from = self.operand(expr);
                self.copy_slots(from, dst, span);
                return self.reuse_temps(outer_temps);
            }
            ExprKind::Copy(inner) => {
                let from = self.operand(inner);
                self.copy_slots(from, dst, span);
                return self.reuse_temps(outer_temps);
            }
            ExprKind::Struct(fields) => {
                for (index, value) in fields {
                    let (offset, _) = self.layouts.field(expr.ty, *index);
                    self.expr_into(value, dst + offset);
                }
                return;
            }
            ExprKind::Variant(variant, values) => {
                let layouts = self.layouts;
                for (value, &(start, _)) in values.iter().zip(layouts.payload(expr.ty, *variant)) {
                    self.expr_into(value, dst + start);
                }
                return self.finish_variant(expr.ty, *variant, dst, span);
            }
            ExprKind::Match(found) => return self.match_into(found, dst, span),
            ExprKind::Unary(op, operand) => Rvalue::Unary(*op, self.operand(operand).first),
            ExprKind::Binary(BinOp::And | BinOp::Or, ..) => {
                let (yes, no, done) = (self.new_block(), self.new_block(), self.new_block());
                self.branch(expr, yes, no);
                for (block, value) in [(yes, true), (no, false)] {
                    self.current = block;
                    self.assign(dst, Rvalue::Bool(value), span);
                    self.end(Terminator::Goto(done), span);
                }
                self.current = done;
                return;
            }
            ExprKind::Binary(op, a, b) => {
                let (a, b) = self.pair(a, b);
                match op {
                    BinOp::Ne => {
                        self.assign(dst, Rvalue::Binary(BinOp::Eq, a, b), span);
                        Rvalue::Unary(UnOp::Not, dst)
                    }
                    BinOp::Gt => Rvalue::Binary(BinOp::Lt, b, a),
                    BinOp::Ge => Rvalue::Binary(BinOp::Le, b, a),
                    _ => Rvalue::Binary(*op, a, b),
                }
            }
            ExprKind::Call(func, args) => {
                let count = self.layouts.slots(expr.ty).len();
                self.call(*func, args, Slots { first: dst, count }, span);
                return self.reuse_temps(outer_temps);
            }
            ExprKind::Print(value) => {
                let value = self.operand(value).first;
                self.emit(StmtKind::Print(value), span);
                return self.reuse_temps(outer_temps);
            }
            ExprKind::ToInt(value) => Rvalue::FloatToInt(self.operand(value).first),
            ExprKind::ToFloat(value) => Rvalue::IntToFloat(self.operand(value).first),
            ExprKind::Format(parts) => {
                let parts = self.operands(&parts.iter().collect::<Vec<_>>());
                Rvalue::Format(parts.iter().map(|part| part.first).collect())
            }
        };
        self.assign(dst, value, span);
        self.reuse_temps(outer_temps);
    }

    /// Once an expression is evaluated, the temporaries of its operands are
    /// free again: all those after the first `outer` in use.
    fn reuse_temps(&mut self, outer: usize) {
        self.free_temps.extend(self.used_temps.drain(outer..));
    }
}

/// The place whose slots `operand` would hand out directly, if any.
fn in_place(expr: &Expr) -> Option<&Place> {
    match &expr.kind {
        ExprKind::Place(place) | ExprKind::Move(place) => Some(place),
        ExprKind::Field(inner, _) | ExprKind::Try(inner) => in_place(inner),
        _ => None,
    }
}
