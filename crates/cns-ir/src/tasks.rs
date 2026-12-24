//! Lowering of tasks: starting them, and waiting for them.

use cns_sema::hir::{self, Expr, LocalId, Type};
use cns_syntax::Span;

use crate::lower::{Lower, Slots};
use crate::mir::*;

impl Lower<'_> {
    pub fn spawn(&mut self, func: hir::FuncId, args: &[Expr], task: LocalId, span: Span) {
        let slots = self.operands(&args.iter().collect::<Vec<_>>());
        let slots = slots.into_iter().zip(args);
        let args = slots
            .flat_map(|(slots, arg)| self.given(slots, arg.span))
            .collect();
        self.emit(StmtKind::Spawn { task, func, args }, span);
    }

    /// Waits for a task that may take too long, and is stopped then. The slots from
    /// `dst` on receive an Option, or a Bool if the task gives nothing.
    pub fn wait_at_most(
        &mut self,
        task: &Expr,
        duration: &Expr,
        ty: Type,
        dst: LocalId,
        span: Span,
    ) {
        let slots = self.operands(&[task, duration]);
        let (task, duration) = (slots[0].first, slots[1].first);
        let in_time = match ty {
            Type::Bool => dst,
            _ => self.temp(Type::Bool).first,
        };
        let kind = StmtKind::WaitAtMost {
            done: in_time,
            task,
            duration,
        };
        self.emit(kind, span);
        let (yes, no, done) = (self.new_block(), self.new_block(), self.new_block());
        let branch = Terminator::Branch {
            cond: in_time,
            yes,
            no,
        };
        self.end(branch, span);

        self.current = yes;
        let mut results = Vec::new();
        if ty != Type::Bool {
            let (start, value) = self.layouts.payload(ty, 0)[0];
            let first = dst + start;
            results.extend(first..first + self.layouts.slots(value).len());
        }
        self.emit(StmtKind::Wait { task, results }, span);
        if ty != Type::Bool {
            self.finish_variant(ty, 0, dst, span);
        }
        self.end(Terminator::Goto(done), span);

        self.current = no;
        self.emit(StmtKind::Cancel(task), span);
        if ty != Type::Bool {
            self.finish_variant(ty, 1, dst, span);
        }
        self.goto_and_enter(done, span);
    }

    /// Waits for each task in a List, and makes a List with what they give, unless
    /// that is nothing. With `ok` they give Results, and this makes one: from the
    /// first error, or else with a List of the values.
    pub fn wait_for_all(&mut self, tasks: &Expr, ty: Type, dst: LocalId, ok: bool, span: Span) {
        let outer_temps = self.used_temps.len();
        let held = self.new_slots(tasks.ty);
        let from = self.operand(tasks);
        self.copy_slots(from, held.first, tasks.span);
        self.reuse_temps(outer_temps, span);

        let (_, item) = self.layouts.element(tasks.ty, &[]);
        let Type::Task(id) = item else {
            unreachable!("checked to be a List of Task");
        };
        let gives = self.program.tasks[id].result;
        let (task, given) = (self.new_slots(item), self.new_slots(gives));
        // Where the List goes, and what is put in there from each result.
        let part = |ty, variant, first| {
            let (start, ty) = self.layouts.payload(ty, variant)[0];
            let count = self.layouts.slots(ty).len();
            let first = first + start;
            Slots {
                first,
                count,
                owned: true,
            }
        };
        let (list, value) = match ok {
            true => (part(ty, 0, dst).first, part(gives, 0, given.first)),
            false => (dst, given),
        };
        let errors = ok.then(|| (part(gives, 1, given.first), part(ty, 1, dst).first));

        let length = self.new_slots(Type::Int).first;
        self.assign(length, Rvalue::Len(held.first), span);
        let at = self.new_slots(Type::Int).first;
        self.assign(at, Rvalue::Int(0), span);
        if ty != Type::Unit {
            self.assign(list, Rvalue::New, span);
        }
        let done = self.new_block();
        self.count_to(at, length, span, |lower| {
            lower.take(held.first, at, task, span);
            let results = given.iter().collect();
            let task = task.first;
            lower.emit(StmtKind::Wait { task, results }, span);
            if let Some((error, to)) = errors {
                let (success, failure) = (lower.new_block(), lower.new_block());
                lower.branch_on_variant(given.first, 0, success, failure, span);
                lower.current = failure;
                // Nobody can get at the others any more. The one that failed left an
                // empty task, which this has no effect on.
                lower.count_to(at, length, span, |lower| {
                    let rest = Slots {
                        first: task,
                        count: 1,
                        owned: true,
                    };
                    lower.take(held.first, at, rest, span);
                    lower.emit(StmtKind::Cancel(task), span);
                });
                lower.copy_slots(error, to, span);
                lower.finish_variant(ty, 1, dst, span);
                lower.end(Terminator::Goto(done), span);
                lower.current = success;
            }
            if ty != Type::Unit {
                let values = lower.given(value, span);
                lower.emit(StmtKind::Push { list, values }, span);
            }
        });
        if ok {
            self.finish_variant(ty, 0, dst, span);
        }
        self.goto_and_enter(done, span);
        for slots in [held, task, given] {
            self.clear(slots, span);
        }
    }
}
