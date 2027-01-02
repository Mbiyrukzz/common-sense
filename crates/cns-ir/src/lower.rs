use std::collections::HashSet;

use cns_bytecode::whole::{Calc, Convert, ConvertOp};
use cns_bytecode::{Decimal, Native, Ty, Whole};
use cns_sema::hir::{
    self, Action, AliasId, Arg, ArmBody, BinOp, Binding, Expr, ExprKind, Fits, LocalId, Method,
    Mode, Place, RawOp, Type, UnOp,
};
use cns_syntax::Span;

use crate::collections::{Opened, Target, steps};
use crate::layout::Layouts;
use crate::mir::*;

// The lexer has made sure that literals fit.
const _: () = assert!(hir::Decimal::DIGITS == Decimal::DIGITS);

/// `is_native` says who it is for. Only native programs can ask Godot for anything.
pub fn lower(program: &hir::Program, layouts: &Layouts, func: &hir::Func, is_native: bool) -> Body {
    let mut lower = Lower {
        program,
        layouts,
        func,
        is_native,
        first_slots: Vec::new(),
        returned: Vec::new(),
        locals: Vec::new(),
        blocks: Vec::new(),
        current: 0,
        free_temps: Vec::new(),
        used_temps: Vec::new(),
        loops: Vec::new(),
        scopes: 0,
        aliases: Vec::new(),
        old: None,
        failure: None,
        declared: (0..func.locals.len()).map(|i| i < func.params).collect(),
        open: Vec::new(),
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
    if let Some(place) = &func.in_c {
        lower.call_c(func, place);
    }
    for stmt in &func.body {
        lower.stmt(stmt);
        lower.reuse_temps(0, stmt.span);
    }
    if func.ret == Type::Unit && func.in_c.is_none() {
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

/// What happens to a `?` without a value.
enum Failed<'e> {
    /// The function returns that, with the error in this variant of its own error if there is one.
    Return(Option<usize>),
    /// In a test, the program stops with this.
    Stop(&'e Expr),
}

/// The run of locals that holds a value: several for a struct or enum, and
/// none for the result of a function that returns nothing.
#[derive(Clone, Copy)]
pub struct Slots {
    pub first: LocalId,
    pub count: usize,
    /// True if whoever has these may move collections out of them. False if
    /// they belong to a variable that keeps its value.
    pub owned: bool,
}

impl Slots {
    /// One that belongs to somebody else.
    pub fn one(first: LocalId) -> Slots {
        Slots {
            first,
            count: 1,
            owned: false,
        }
    }

    pub fn iter(self) -> std::ops::Range<LocalId> {
        self.first..self.first + self.count
    }
}

struct Loop {
    /// How many variables were in `open` before the loop.
    outer: usize,
    /// How many scopes were open before the loop.
    scopes: usize,
    on_continue: BlockId,
    on_break: BlockId,
}

pub struct Lower<'a> {
    pub program: &'a hir::Program,
    pub layouts: &'a Layouts<'a>,
    func: &'a hir::Func,
    pub is_native: bool,
    /// Where each variable of the function starts.
    first_slots: Vec<LocalId>,
    /// The slots of `mut` parameters, which every return hands back.
    returned: Vec<LocalId>,
    pub locals: Vec<Ty>,
    pub blocks: Vec<Block>,
    pub current: BlockId,
    /// A temporary is reused once the instruction that reads it is emitted,
    /// or at the latest when its statement ends.
    free_temps: Vec<(Type, LocalId)>,
    pub used_temps: Vec<(Type, LocalId)>,
    loops: Vec<Loop>,
    /// How many scopes are open.
    scopes: usize,
    /// The aliases of every `match` arm around the current statement.
    aliases: Vec<AliasId>,
    /// The element that is being assigned to, for reading its old value.
    pub old: Option<Target>,
    /// The error that `?` in a test is just turning into text.
    failure: Option<Slots>,
    /// Which variables have been given their first value.
    declared: Vec<bool>,
    /// The variables of all blocks around the current statement.
    open: Vec<LocalId>,
}

impl Lower<'_> {
    pub fn returned(&self) -> Vec<LocalId> {
        self.returned.clone()
    }

    pub fn new_block(&mut self) -> BlockId {
        self.blocks.push(Block {
            stmts: Vec::new(),
            events: Vec::new(),
            end: Terminator::Open,
            end_span: Span::default(),
        });
        self.blocks.len() - 1
    }

    pub fn emit(&mut self, kind: StmtKind, span: Span) {
        self.blocks[self.current].stmts.push(Stmt { kind, span });
    }

    pub fn assign(&mut self, dst: LocalId, value: Rvalue, span: Span) {
        self.emit(StmtKind::Assign(dst, value), span);
    }

    pub fn end(&mut self, end: Terminator, span: Span) {
        let block = &mut self.blocks[self.current];
        block.end = end;
        block.end_span = span;
    }

    /// Ends the current block with a jump to `next` and continues there.
    pub fn goto_and_enter(&mut self, next: BlockId, span: Span) {
        self.end(Terminator::Goto(next), span);
        self.current = next;
    }

    pub fn new_slots(&mut self, ty: Type) -> Slots {
        let types = self.layouts.slots(ty);
        let first = self.locals.len();
        self.locals.extend_from_slice(types);
        Slots {
            first,
            count: types.len(),
            owned: true,
        }
    }

    pub fn temp(&mut self, ty: Type) -> Slots {
        let reusable = self.free_temps.iter().position(|temp| temp.0 == ty);
        let slots = match reusable {
            Some(i) => Slots {
                first: self.free_temps.swap_remove(i).1,
                count: self.layouts.slots(ty).len(),
                owned: true,
            },
            None => self.new_slots(ty),
        };
        self.used_temps.push((ty, slots.first));
        slots
    }

    /// The slots of a variable or field.
    pub fn place(&self, place: &Place) -> Slots {
        let variable = self.func.locals[place.local].ty;
        let (offset, ty) = self.layouts.place(variable, place);
        Slots {
            first: self.first_slots[place.local] + offset,
            count: self.layouts.slots(ty).len(),
            owned: false,
        }
    }

    pub fn variable(&self, local: LocalId) -> Slots {
        Slots {
            first: self.first_slots[local],
            count: self.layouts.slots(self.func.locals[local].ty).len(),
            owned: false,
        }
    }

    /// Notes what happens to a place, for the ownership check.
    pub fn event(&mut self, kind: EventKind, place: &Place, span: Span) {
        let locals = &self.func.locals;
        // Nothing in other variables can move, so they are left out.
        if !self.layouts.moves(locals[place.local].ty) {
            return;
        }
        let Slots { first, count, .. } = self.place(place);
        let aliases = &self.func.aliases;
        let name = place.name(&self.program.structs, locals, aliases);
        if let Some(alias) = place.alias {
            // The alias itself has to be valid as well.
            self.alias_event(EventKind::Use, alias, name.clone(), span);
        }
        let (_, ty) = self.layouts.place(locals[place.local].ty, place);
        self.blocks[self.current].events.push(Event {
            kind,
            first,
            count,
            name,
            only_one: self.layouts.only_one(ty),
            span,
        });
    }

    fn alias_event(&mut self, kind: EventKind, alias: AliasId, name: String, span: Span) {
        self.blocks[self.current].events.push(Event {
            kind,
            first: ALIASES + alias,
            count: 1,
            name,
            only_one: None,
            span,
        });
    }

    /// Notes that a place was written, which ends all aliases into it.
    pub fn changed(&mut self, place: &Place, span: Span) {
        for alias in self.aliases.clone() {
            if self.func.aliases[alias].place.overlaps(place) {
                let func = self.func;
                let name = place.name(&self.program.structs, &func.locals, &func.aliases);
                self.alias_event(EventKind::Change, alias, name, span);
            }
        }
    }

    pub fn copy_slots(&mut self, from: Slots, to: LocalId, span: Span) {
        for (i, slot) in from.iter().enumerate() {
            let collection = matches!(self.locals[slot], Ty::Collection(_));
            if slot == to + i {
                // As in `a = a`.
                continue;
            }
            let value = match from.owned && collection {
                true => Rvalue::Move(slot),
                false => Rvalue::Copy(slot),
            };
            self.assign(to + i, value, span);
        }
    }

    /// A block. Its variables end with it. The body of a function does without
    /// this, as returning frees everything.
    pub fn stmts(&mut self, stmts: &[hir::Stmt]) {
        let outer = self.open.len();
        for stmt in stmts {
            self.stmt(stmt);
            self.reuse_temps(0, stmt.span);
        }
        if let Some(last) = stmts.last() {
            self.clear_variables(outer, last.span);
        }
        self.open.truncate(outer);
    }

    /// Frees the variables declared since there were `outer`.
    fn clear_variables(&mut self, outer: usize, span: Span) {
        for i in outer..self.open.len() {
            self.clear(self.variable(self.open[i]), span);
        }
    }

    fn stmt(&mut self, stmt: &hir::Stmt) {
        let span = stmt.span;
        match &stmt.kind {
            hir::StmtKind::Set(place, value) => {
                // The first time is where the variable is declared.
                if !std::mem::replace(&mut self.declared[place.local], true) {
                    self.open.push(place.local);
                }
                let to = self.place(place).first;
                let mut needs_old = false;
                value.actions(&mut |action| match action {
                    Action::Uses(used) | Action::Moves(used) | Action::Changes(used) => {
                        needs_old |= used.local == place.local;
                    }
                    Action::Leaves => needs_old = true,
                });
                if needs_old && self.in_steps(value) {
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
            hir::StmtKind::SetElement { target, value } => self.set_element(target, value, span),
            hir::StmtKind::Expr(expr) => {
                self.operand(expr);
            }
            hir::StmtKind::Return(value) => {
                let value = value.as_ref().map(|v| self.operand(v));
                self.cancel_scopes(0, span);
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
                // The end is evaluated once, and needs to outlive the
                // statement's temporaries.
                let local = self.first_slots[*local];
                self.expr_into(start, local);
                let limit = self.new_slots(Type::Int).first;
                self.expr_into(end, limit);
                self.count_to(local, limit, span, |lower| lower.stmts(body));
            }
            hir::StmtKind::ForEach {
                items,
                key,
                item,
                body,
            } => match items.ty {
                Type::Channel(id) => {
                    let carried = self.program.channels[id].item;
                    self.for_each_received(items, carried, *item, body, span);
                }
                _ => self.for_each(items, *key, *item, body, span),
            },
            hir::StmtKind::Scope { limit, body } => {
                let limit = limit.as_ref().map(|limit| self.operand(limit).first);
                self.emit(StmtKind::OpenScope { limit }, span);
                self.scopes += 1;
                self.stmts(body);
                self.scopes -= 1;
                self.emit(StmtKind::JoinScope, span);
            }
            hir::StmtKind::Break | hir::StmtKind::Continue => {
                let target = self.loops.last().expect("checked to be inside a loop");
                let (outer, scopes) = (target.outer, target.scopes);
                let to = match stmt.kind {
                    hir::StmtKind::Break => target.on_break,
                    _ => target.on_continue,
                };
                self.cancel_scopes(scopes, span);
                self.clear_variables(outer, span);
                self.end(Terminator::Goto(to), span);
                self.current = self.new_block();
            }
        }
    }

    /// Leaves scopes before their end, until `outer` of them are open. What
    /// comes next in the source still counts as inside them.
    fn cancel_scopes(&mut self, outer: usize, span: Span) {
        for _ in outer..self.scopes {
            self.emit(StmtKind::CancelScope, span);
        }
    }

    pub fn loop_body(&mut self, body: &[hir::Stmt], on_continue: BlockId, on_break: BlockId) {
        self.loops.push(Loop {
            outer: self.open.len(),
            scopes: self.scopes,
            on_continue,
            on_break,
        });
        self.stmts(body);
        self.loops.pop();
    }

    /// Repeats `body` while `counter` is below `limit`, adding 1 each time.
    pub fn count_to(
        &mut self,
        counter: LocalId,
        limit: LocalId,
        span: Span,
        body: impl FnOnce(&mut Self),
    ) {
        let test = self.new_block();
        let inside = self.new_block();
        let step = self.new_block();
        let done = self.new_block();
        self.goto_and_enter(test, span);
        let outer_temps = self.used_temps.len();
        let cond = self.temp(Type::Bool).first;
        self.assign(cond, Rvalue::Binary(BinOp::Lt, counter, limit), span);
        self.reuse_temps(outer_temps, span);
        let end = Terminator::Branch {
            cond,
            yes: inside,
            no: done,
        };
        self.end(end, span);
        self.current = inside;
        self.loops.push(Loop {
            outer: self.open.len(),
            scopes: self.scopes,
            on_continue: step,
            on_break: done,
        });
        body(self);
        self.loops.pop();
        self.goto_and_enter(step, span);
        // Cannot overflow: the counter is below the limit here.
        let one = self.temp(Type::Int).first;
        self.assign(one, Rvalue::Int(1), span);
        self.assign(counter, Rvalue::Binary(BinOp::Add, counter, one), span);
        self.end(Terminator::Goto(test), span);
        self.current = done;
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
            ExprKind::Binary(op, a, b) if has_parts(a.ty) => {
                let (yes, no) = match op {
                    BinOp::Ne => (no, yes),
                    _ => (yes, no),
                };
                let outer_temps = self.used_temps.len();
                let both = self.operands(&[a, b]);
                let different = self.new_block();
                self.go_on_if_same(both[0].first, both[1].first, a.ty, different, cond.span);
                // Both ways have to free what was only made for this.
                let same = std::mem::replace(&mut self.current, different);
                self.clear_temps(outer_temps, cond.span);
                self.end(Terminator::Goto(no), cond.span);
                self.current = same;
                self.reuse_temps(outer_temps, cond.span);
                self.end(Terminator::Goto(yes), cond.span);
            }
            ExprKind::Binary(BinOp::Ne, a, b) if a.ty != Type::Decimal => {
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

    /// Compares the values of type `ty` that start in these slots, one part after the other. Goes
    /// to `no` once two parts are different.
    pub fn go_on_if_same(&mut self, a: LocalId, b: LocalId, ty: Type, no: BlockId, span: Span) {
        if let Type::Struct(id) = ty {
            for index in 0..self.program.structs[id].fields.len() {
                let (start, ty) = self.layouts.field(ty, index);
                self.go_on_if_same(a + start, b + start, ty, no, span);
            }
            return;
        }
        if let Type::Array(_) = ty {
            return self.go_on_if_same_elements((a, b), ty, no, span);
        }
        let cond = self.temp(Type::Bool).first;
        if ty == Type::Decimal {
            let count = self.layouts.slots(ty).len();
            let slots = |first| Slots {
                first,
                count,
                owned: false,
            };
            self.native(
                Native::DecimalEq,
                &[slots(a), slots(b)],
                Type::Bool,
                cond,
                span,
            );
        } else {
            self.assign(cond, Rvalue::Binary(BinOp::Eq, a, b), span);
        }
        let yes = self.new_block();
        self.end(Terminator::Branch { cond, yes, no }, span);
        self.current = yes;
    }

    /// Evaluates `expr` and returns the slots that hold it. Variables are used
    /// in place, so the result is only good until the variable changes; see
    /// `operands`.
    pub fn operand(&mut self, expr: &Expr) -> Slots {
        match &expr.kind {
            ExprKind::Place(place) => {
                self.event(EventKind::Use, place, expr.span);
                self.place(place)
            }
            ExprKind::Move(place) => {
                self.event(EventKind::Move, place, expr.span);
                Slots {
                    owned: true,
                    ..self.place(place)
                }
            }
            ExprKind::Field(base, index) => {
                let slots = self.operand(base);
                let (offset, ty) = self.layouts.field(base.ty, *index);
                Slots {
                    first: slots.first + offset,
                    count: self.layouts.slots(ty).len(),
                    owned: slots.owned,
                }
            }
            ExprKind::Try(inner, into) => self.try_operand(inner, Failed::Return(*into), expr.span),
            ExprKind::TryInTest { value, why } => {
                self.try_operand(value, Failed::Stop(why), expr.span)
            }
            ExprKind::Failure => self.failure.expect("only in what `?` says"),
            ExprKind::Up(inner) => self.operand(inner),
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
    pub fn operands(&mut self, exprs: &[&Expr]) -> Vec<Slots> {
        self.operands_before(exprs, HashSet::new())
    }

    /// Like `operands`, but keeps the values of `changed_later` as well.
    pub fn operands_before(
        &mut self,
        exprs: &[&Expr],
        mut changed_later: HashSet<LocalId>,
    ) -> Vec<Slots> {
        let mut keep = vec![false; exprs.len()];
        for (expr, keep) in exprs.iter().zip(&mut keep).rev() {
            *keep = in_place(expr).is_some_and(|place| changed_later.contains(&place.local));
            expr.actions(&mut |action| changed_later.extend(action.ends()));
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

    /// Evaluates two expressions that `==` or arithmetic works on, except for
    /// structs and Decimals. For enums without values that leaves only the Int that tells the
    /// variant.
    fn pair(&mut self, a: &Expr, b: &Expr) -> (LocalId, LocalId) {
        let slots = self.operands(&[a, b]);
        (slots[0].first, slots[1].first)
    }

    /// Arithmetic with and comparisons of Decimals.
    fn decimals(&mut self, op: BinOp, a: &Expr, b: &Expr, dst: LocalId, span: Span) {
        let mut args = self.operands(&[a, b]);
        if let BinOp::Gt | BinOp::Ge = op {
            args.reverse();
        }
        let (func, result) = match op {
            BinOp::Add => (Native::DecimalAdd, Type::Decimal),
            BinOp::Sub => (Native::DecimalSub, Type::Decimal),
            BinOp::Mul => (Native::DecimalMul, Type::Decimal),
            BinOp::Div => (Native::DecimalDiv, Type::Decimal),
            BinOp::Rem => (Native::DecimalRem, Type::Decimal),
            BinOp::Eq | BinOp::Ne => (Native::DecimalEq, Type::Bool),
            BinOp::Lt | BinOp::Gt => (Native::DecimalLt, Type::Bool),
            BinOp::Le | BinOp::Ge => (Native::DecimalLe, Type::Bool),
            _ => unreachable!("only on Bools and whole numbers"),
        };
        self.native(func, &args, result, dst, span);
        if op == BinOp::Ne {
            self.assign(dst, Rvalue::Unary(UnOp::Not, dst), span);
        }
    }

    /// What an operator gives for two numbers, Bools or Strings. It can already use `dst` for something.
    fn calculated(
        &mut self,
        op: BinOp,
        (a, b): (LocalId, LocalId),
        ty: Type,
        dst: LocalId,
        span: Span,
    ) -> Rvalue {
        let (op, a, b) = match op {
            BinOp::Gt => (BinOp::Lt, b, a),
            BinOp::Ge => (BinOp::Le, b, a),
            BinOp::Ne => {
                self.assign(dst, Rvalue::Binary(BinOp::Eq, a, b), span);
                return Rvalue::Unary(UnOp::Not, dst);
            }
            op => (op, a, b),
        };
        // The others work as with Ints.
        let has_own = |of: Whole| match op {
            BinOp::Eq => false,
            BinOp::Lt | BinOp::Le => of == Whole::UInt64,
            _ => of != Whole::Int || op.is_bits(),
        };
        if let (Some(of), Some(op)) = (ty.whole().filter(|&of| has_own(of)), hir::calculation(op)) {
            return Rvalue::Calc(Calc::new(op, of), a, b);
        }
        if ty == Type::Float32 && !op.is_question() {
            self.assign(dst, Rvalue::Binary(op, a, b), span);
            return Rvalue::Convert(Convert::new(ConvertOp::Round, Whole::Int), dst);
        }
        Rvalue::Binary(op, a, b)
    }

    /// Makes a number of type `to` of another one that is no Decimal.
    fn number(&mut self, value: &Expr, to: Type) -> Rvalue {
        let from = value.ty;
        let value = self.operand(value).first;
        let convert = |op, of| Rvalue::Convert(Convert::new(op, of), value);
        match (from.whole(), to.whole()) {
            (Some(from), Some(to)) if to.holds(from) => Rvalue::Copy(value),
            (Some(from), Some(to)) => convert(ConvertOp::from_whole(from), to),
            (Some(from), None) => match ConvertOp::to_float(from, to == Type::Float32) {
                Some(op) => convert(op, Whole::Int),
                None => Rvalue::IntToFloat(value),
            },
            (None, Some(Whole::Int)) => Rvalue::FloatToInt(value),
            (None, Some(to)) => convert(ConvertOp::FromFloat, to),
            (None, None) if to == Type::Float32 => convert(ConvertOp::Round, Whole::Int),
            (None, None) => Rvalue::Copy(value),
        }
    }

    /// The slot with a value that has a text form, as `Format` and `Print` can
    /// use it.
    fn shown(&mut self, value: Slots, ty: Type, span: Span) -> LocalId {
        let func = match ty {
            Type::Decimal => Native::DecimalToString,
            Type::Date => Native::DateToString,
            Type::Time => Native::TimeToString,
            Type::Duration => Native::DurationToString,
            Type::Small(Whole::UInt64) => Native::UIntToString,
            Type::Float32 => Native::Float32ToString,
            _ => return value.first,
        };
        let text = self.temp(Type::String).first;
        self.native(func, &[value], Type::String, text, span);
        text
    }

    /// Calls a function of the VM. Its result ends up in the slots from `dst` on,
    /// which are written after all arguments are read.
    pub fn native(&mut self, func: Native, args: &[Slots], result: Type, dst: LocalId, span: Span) {
        let count = self.layouts.slots(result).len();
        let kind = StmtKind::Native {
            func,
            args: args.iter().copied().flat_map(Slots::iter).collect(),
            results: (dst..dst + count).collect(),
        };
        self.emit(kind, span);
    }

    fn call(&mut self, func: hir::FuncId, args: &[Arg], dst: Slots, span: Span) {
        let mut exprs: Vec<&Expr> = Vec::new();
        for arg in args {
            match arg {
                Arg::Value(value) => exprs.push(value),
                Arg::Mut(target) => {
                    exprs.extend(steps(target).into_iter().map(|element| &element.key));
                }
            }
        }
        let mut values = self.operands(&exprs).into_iter();
        let mut inputs = Vec::new();
        let mut results = Vec::new();
        let mut changed: Vec<(Target, Vec<Opened>)> = Vec::new();
        for arg in args {
            match arg {
                Arg::Value(value) => {
                    let slots = values.next().expect("one for each value");
                    inputs.extend(self.given(slots, value.span));
                }
                // Passed as it is once the other arguments are evaluated.
                Arg::Mut(target) => {
                    let count = steps(target).len();
                    let keys = values.by_ref().take(count);
                    let mut keys: Vec<Slots> = keys.collect();
                    self.keep_keys(target, &mut keys);
                    let target = self.target(target, &mut keys.into_iter());
                    let (slots, opened) = self.open(&target);
                    inputs.extend(slots.iter());
                    results.extend(slots.iter());
                    changed.push((target, opened));
                }
            }
        }
        // Last, so that in `n = next(mut n)` the assignment wins.
        results.extend(dst.iter());
        let kind = StmtKind::Call {
            func,
            args: inputs,
            results,
        };
        self.emit(kind, span);
        for (target, opened) in changed {
            self.close(&target, opened);
        }
    }

    /// Writes which variant an enum is, and fills the slots this variant does
    /// not use. Its own values must have been written already.
    pub fn finish_variant(&mut self, ty: Type, variant: usize, dst: LocalId, span: Span) {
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
                Ty::Bytes => {
                    self.no_bytes(dst + i, span);
                    continue;
                }
                Ty::Int => Rvalue::Int(0),
                Ty::Float => Rvalue::Float(0.0),
                Ty::Bool => Rvalue::Bool(false),
                Ty::Str => Rvalue::Str(String::new()),
                Ty::Collection(_) => Rvalue::New,
            };
            self.assign(dst + i, empty, span);
        }
    }

    /// Writes Bytes of which there are none.
    pub fn no_bytes(&mut self, dst: LocalId, span: Span) {
        let outer_temps = self.used_temps.len();
        let text = self.temp(Type::String);
        self.assign(text.first, Rvalue::Str(String::new()), span);
        self.native(Native::StringToBytes, &[text], Type::Bytes, dst, span);
        self.reuse_temps(outer_temps, span);
    }

    /// Goes to `yes` if the enum starting at `tag` is the given variant.
    pub fn branch_on_variant(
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
        self.reuse_temps(outer_temps, span);
    }

    /// Evaluates `inner?`: does what `failed` says if there is no value, and gives the slots of the
    /// value inside otherwise.
    fn try_operand(&mut self, inner: &Expr, failed: Failed, span: Span) -> Slots {
        let whole = self.operand(inner);
        let (success, failure) = (self.new_block(), self.new_block());
        self.branch_on_variant(whole.first, 0, success, failure, span);

        self.current = failure;
        let outer_temps = self.used_temps.len();
        match failed {
            Failed::Stop(why) => self.stop_without_value(inner, whole, why, span),
            Failed::Return(into) => self.pass_on(inner, whole, into, span),
        }
        self.forget_temps(outer_temps);

        self.current = success;
        let (start, ty) = self.layouts.payload(inner.ty, 0)[0];
        Slots {
            first: whole.first + start,
            count: self.layouts.slots(ty).len(),
            owned: whole.owned,
        }
    }

    /// Stops the program because `inner` has no value, which is in `whole`.
    fn stop_without_value(&mut self, inner: &Expr, whole: Slots, why: &Expr, span: Span) {
        let error = self.layouts.payload(inner.ty, 1).first();
        self.failure = error.map(|&(start, ty)| Slots {
            first: whole.first + start,
            count: self.layouts.slots(ty).len(),
            owned: false,
        });
        let why = self.operand(why).first;
        self.failure = None;
        let what = inner.span;
        self.end(Terminator::Stop { what, why }, span);
    }

    /// Returns what is in `whole`, which has no value. An error can go `into` a variant of the one
    /// that the function has.
    fn pass_on(&mut self, inner: &Expr, whole: Slots, into: Option<usize>, span: Span) {
        // Without that, the error keeps its type, but the function may return another Result.
        let ret = self.func.ret;
        let failed = self.temp(ret);
        let layouts = self.layouts;
        let errors = layouts.payload(inner.ty, 1);
        let around = into.map(|variant| (layouts.payload(ret, 1)[0], variant));
        let (start, places) = match around {
            Some(((start, ty), variant)) => (failed.first + start, layouts.payload(ty, variant)),
            None => (failed.first, layouts.payload(ret, 1)),
        };
        for (&(from, ty), &(to, _)) in errors.iter().zip(places) {
            let error = Slots {
                first: whole.first + from,
                count: layouts.slots(ty).len(),
                owned: whole.owned,
            };
            self.copy_slots(error, start + to, span);
        }
        if let Some(((_, ty), variant)) = around {
            self.finish_variant(ty, variant, start, span);
        }
        self.finish_variant(ret, 1, failed.first, span);
        self.cancel_scopes(0, span);
        let values = self.returned.iter().copied().chain(failed.iter());
        self.end(Terminator::Return(values.collect()), span);
    }

    /// Goes to the first block if the value in `place` is one of those, and to the second one if not.
    /// If there is a `condition`, that is the value.
    fn branch_on(
        &mut self,
        fits: &Fits,
        place: &Place,
        condition: Option<&Expr>,
        (yes, no): (BlockId, BlockId),
        span: Span,
    ) {
        let (known, ty) = match fits {
            Fits::Variant(variant) => {
                let tag = self.place(place).first;
                return self.branch_on_variant(tag, *variant, yes, no, span);
            }
            Fits::Bool(is) => (ExprKind::Bool(*is), Type::Bool),
            Fits::Int(number) => (ExprKind::Int(*number), Type::Int),
            Fits::Text(text) => (ExprKind::Str(text.clone()), Type::String),
            Fits::All => return self.end(Terminator::Goto(yes), span),
        };
        let expr = |kind, ty| Expr { kind, ty, span };
        let value = expr(ExprKind::Place(place.clone()), ty);
        match known {
            ExprKind::Bool(true) => self.branch(condition.unwrap_or(&value), yes, no),
            ExprKind::Bool(false) => self.branch(condition.unwrap_or(&value), no, yes),
            known => {
                let known = Box::new(expr(known, ty));
                let is_this = ExprKind::Binary(BinOp::Eq, Box::new(value), known);
                self.branch(&expr(is_this, Type::Bool), yes, no);
            }
        }
    }

    /// Runs the arm that fits. If the `match` produces a value, it ends up in
    /// the slots starting at `dst`.
    fn match_into(&mut self, found: &hir::Match, dst: LocalId, span: Span) {
        // What only decides between two arms is not stored first.
        let condition = match (&found.init, &found.arms[..]) {
            (Some(init), [first, _]) if matches!(first.fits, Fits::Bool(_)) => Some(init),
            _ => None,
        };
        match &found.init {
            Some(_) if condition.is_some() => {}
            Some(init) => {
                let to = self.place(&found.place).first;
                self.expr_into(init, to);
                self.event(EventKind::Set, &found.place, init.span);
            }
            None => self.event(EventKind::Use, &found.place, span),
        }
        let done = self.new_block();
        for (i, arm) in found.arms.iter().enumerate() {
            // The arms cover everything, so the last one needs no test.
            let next = if i + 1 < found.arms.len() && arm.fits != Fits::All {
                let (fits, next) = (self.new_block(), self.new_block());
                self.branch_on(&arm.fits, &found.place, condition, (fits, next), span);
                self.current = fits;
                Some(next)
            } else {
                None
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
        if found.init.is_some() && condition.is_none() {
            self.clear(self.place(&found.place), span);
        }
    }

    /// True if `expr_into` writes a value of this kind bit by bit, or before it
    /// is done with reading.
    fn in_steps(&self, value: &Expr) -> bool {
        match &value.kind {
            ExprKind::Struct(_)
            | ExprKind::Variant(..)
            | ExprKind::Match(_)
            | ExprKind::FromBytes(..)
            | ExprKind::Raw(RawOp::Read, _)
            | ExprKind::Filled(..)
            | ExprKind::List(_)
            | ExprKind::Map(_) => true,
            ExprKind::Element(_) => self.layouts.slots(value.ty).len() > 1,
            ExprKind::Method { on, .. } => on.changes() || *on == Method::Get,
            ExprKind::Up(inner) => self.in_steps(inner),
            // An element is put back after the call has given its result.
            ExprKind::Call(_, args) => args.iter().any(|arg| match arg {
                Arg::Mut(target) => !steps(target).is_empty(),
                Arg::Value(_) => false,
            }),
            _ => false,
        }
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
            ExprKind::Decimal(d) => {
                for (i, word) in words(d).into_iter().enumerate() {
                    self.assign(dst + i, Rvalue::Int(word), span);
                }
                return;
            }
            ExprKind::Bool(b) => Rvalue::Bool(*b),
            ExprKind::Str(s) => Rvalue::Str(s.clone()),
            ExprKind::Place(_)
            | ExprKind::Move(_)
            | ExprKind::Field(..)
            | ExprKind::Try(..)
            | ExprKind::TryInTest { .. }
            | ExprKind::Failure => {
                let from = self.operand(expr);
                self.copy_slots(from, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Copy(inner) => {
                let from = self.operand(inner);
                self.copy_slots(from, dst, span);
                return self.reuse_temps(outer_temps, span);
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
            ExprKind::List(_) | ExprKind::Fixed(_) if let Some(table) = self.table(expr) => {
                Rvalue::Table(table)
            }
            ExprKind::Fixed(inner) => return self.expr_into(inner, dst),
            ExprKind::Up(inner) => return self.expr_into(inner, dst),
            ExprKind::List(items) if matches!(expr.ty, Type::Array(_)) => {
                return self.array(items, dst, span);
            }
            ExprKind::List(items) => return self.list(items, dst, span),
            ExprKind::Filled(value, count) => {
                self.filled(value, *count, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::ToBytes(value) => {
                self.pack(value, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::FromBytes(bytes, at) => {
                self.unpack(bytes, at, expr.ty, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Raw(op, args) => {
                self.raw(*op, args, expr.ty, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Godot(asked, args) => {
                self.godot(*asked, args, expr.ty, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::SwapBytes(value) => {
                let of = expr.ty.whole().expect("checked to be a whole number");
                let value = self.operand(value).first;
                Rvalue::Convert(Convert::new(ConvertOp::SwapBytes, of), value)
            }
            ExprKind::Map(entries) => return self.map(entries, dst, span),
            ExprKind::Element(element) => {
                self.element(element, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Old => {
                self.old_value(dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Method { on, base, args } => {
                self.method(*on, base, args, expr.ty, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Unary(UnOp::Neg, operand) if operand.ty == Type::Decimal => {
                let operand = self.operand(operand);
                self.native(Native::DecimalNeg, &[operand], expr.ty, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Unary(op, operand) => {
                let value = self.operand(operand).first;
                match (op, operand.ty) {
                    (UnOp::BitNot, ty) => {
                        let of = ty.whole().expect("checked to be a whole number");
                        Rvalue::Convert(Convert::new(ConvertOp::Not, of), value)
                    }
                    (UnOp::Neg, Type::Small(of)) => {
                        Rvalue::Convert(Convert::new(ConvertOp::Neg, of), value)
                    }
                    _ => Rvalue::Unary(*op, value),
                }
            }
            ExprKind::Binary(op, a, _)
                if matches!(op, BinOp::And | BinOp::Or) || has_parts(a.ty) =>
            {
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
            ExprKind::Binary(op, a, b) if a.ty == Type::Decimal => {
                self.decimals(*op, a, b, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Binary(op, a, b) => {
                let ty = a.ty;
                let sides = self.pair(a, b);
                self.calculated(*op, sides, ty, dst, span)
            }
            ExprKind::Wrapping(op, a, b) => {
                let (first, second) = self.pair(a, b);
                let of = a.ty.whole().expect("checked to be a whole number");
                Rvalue::Calc(Calc::new(hir::wrapping(*op), of), first, second)
            }
            ExprKind::Low(value) => {
                let of = expr.ty.whole().expect("checked to be a whole number");
                let value = self.operand(value).first;
                Rvalue::Convert(Convert::new(ConvertOp::Low, of), value)
            }
            ExprKind::Call(func, args) => {
                let count = self.layouts.slots(expr.ty).len();
                let dst = Slots {
                    first: dst,
                    count,
                    owned: true,
                };
                self.call(*func, args, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Spawn(func, args) => {
                self.spawn(*func, args, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Wait(task) => {
                let task = self.operand(task).first;
                let count = self.layouts.slots(expr.ty).len();
                let results = (dst..dst + count).collect();
                self.emit(StmtKind::Wait { task, results }, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::WaitAtMost(task, duration) => {
                self.wait_at_most(task, duration, expr.ty, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Cancel(task) => {
                let task = self.operand(task).first;
                self.emit(StmtKind::Cancel(task), span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Sleep(duration) => {
                let duration = self.operand(duration).first;
                self.emit(StmtKind::Sleep(duration), span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Channel(size) => Rvalue::Channel(self.operand(size).first),
            ExprKind::Assert(cond) => {
                let (yes, no) = (self.new_block(), self.new_block());
                self.branch(cond, yes, no);
                self.current = no;
                self.end(Terminator::Fail(cond.span), span);
                self.current = yes;
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Print(value) => {
                let slots = self.operand(value);
                let text = self.shown(slots, value.ty, span);
                self.emit(StmtKind::Print(text), span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::ToInt(value) | ExprKind::ToFloat(value) if value.ty == Type::Decimal => {
                let func = match expr.ty {
                    Type::Int => Native::DecimalToInt,
                    _ => Native::DecimalToFloat,
                };
                let value = self.operand(value);
                self.native(func, &[value], expr.ty, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::Native(func, args) => {
                let args = self.operands(&args.iter().collect::<Vec<_>>());
                self.native(*func, &args, expr.ty, dst, span);
                return self.reuse_temps(outer_temps, span);
            }
            ExprKind::ToInt(value) | ExprKind::ToFloat(value) => self.number(value, expr.ty),
            ExprKind::Format(parts) => {
                let slots = self.operands(&parts.iter().collect::<Vec<_>>());
                let slots = slots.into_iter().zip(parts);
                let texts = slots.map(|(slots, part)| self.shown(slots, part.ty, part.span));
                Rvalue::Format(texts.collect())
            }
        };
        self.assign(dst, value, span);
        self.reuse_temps(outer_temps, span);
    }

    /// Once an expression is evaluated, the temporaries of its operands are
    /// free again: all those after the first `outer` in use.
    pub fn reuse_temps(&mut self, outer: usize, span: Span) {
        self.clear_temps(outer, span);
        self.forget_temps(outer);
    }

    /// Frees what is in them, but they are still in use.
    fn clear_temps(&mut self, outer: usize, span: Span) {
        for i in outer..self.used_temps.len() {
            let (ty, first) = self.used_temps[i];
            let slots = Slots {
                first,
                count: self.layouts.slots(ty).len(),
                owned: true,
            };
            self.clear(slots, span);
        }
    }

    /// Like `reuse_temps`, where the function returns and frees them anyway.
    fn forget_temps(&mut self, outer: usize) {
        self.free_temps.extend(self.used_temps.drain(outer..));
    }
}

/// Whether `==` compares values of this type one part after the other.
fn has_parts(ty: Type) -> bool {
    matches!(ty, Type::Struct(_) | Type::Array(_))
}

/// The two Ints that a Decimal in the source is.
pub fn words(number: &hir::Decimal) -> [i64; 2] {
    let decimal = i128::try_from(number.coefficient).ok();
    let decimal = decimal.and_then(|n| Decimal::new(n, number.scale));
    decimal.expect("the lexer checks this").words()
}

/// The place whose slots `operand` would hand out directly, if any.
pub fn in_place(expr: &Expr) -> Option<&Place> {
    match &expr.kind {
        ExprKind::Place(place) | ExprKind::Move(place) => Some(place),
        ExprKind::Field(inner, _) | ExprKind::Try(inner, _) | ExprKind::Up(inner) => {
            in_place(inner)
        }
        ExprKind::TryInTest { value, .. } => in_place(value),
        _ => None,
    }
}
