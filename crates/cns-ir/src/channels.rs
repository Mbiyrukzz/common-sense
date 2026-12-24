//! Lowering of channels: their methods, and loops over them.

use cns_sema::hir::{self, Expr, LocalId, Method, Place, Type};
use cns_syntax::Span;

use crate::lower::{Lower, Slots};
use crate::mir::*;

impl Lower<'_> {
    /// Calls a method of a Channel, and puts its result in the slots from `dst` on.
    pub fn channel_method(
        &mut self,
        on: Method,
        channel: &Expr,
        args: &[Expr],
        result: Type,
        dst: LocalId,
        span: Span,
    ) {
        let exprs: Vec<&Expr> = std::iter::once(channel).chain(args).collect();
        let operands = self.operands(&exprs);
        let channel = operands[0].first;
        let kind = match on {
            Method::Send => StmtKind::Send {
                channel,
                values: self.given(operands[1], span),
            },
            Method::Receive => StmtKind::Receive {
                channel,
                results: (dst..dst + self.layouts.slots(result).len()).collect(),
            },
            _ => StmtKind::Close(channel),
        };
        self.emit(kind, span);
    }

    /// Receives values until the Channel is closed. Those that nobody looks at have
    /// no `variable`.
    pub fn for_each_received(
        &mut self,
        channel: &Expr,
        item: Type,
        variable: Option<LocalId>,
        body: &[hir::Stmt],
        span: Span,
    ) {
        // The loop holds on to it, whatever happens to the variable it came from.
        let outer_temps = self.used_temps.len();
        let held = self.new_slots(channel.ty);
        let from = self.operand(channel);
        self.copy_slots(from, held.first, channel.span);
        self.reuse_temps(outer_temps, span);
        let tag = self.new_slots(Type::Int).first;
        let value = match variable {
            Some(variable) => self.variable(variable),
            None => self.new_slots(item),
        };

        let (receive, inside) = (self.new_block(), self.new_block());
        let (step, done) = (self.new_block(), self.new_block());
        self.goto_and_enter(receive, span);
        let results = std::iter::once(tag).chain(value.iter()).collect();
        let channel = held.first;
        self.emit(StmtKind::Receive { channel, results }, span);
        self.branch_on_variant(tag, 0, inside, done, span);

        self.current = inside;
        if let Some(local) = variable {
            let place = Place {
                local,
                path: Vec::new(),
                alias: None,
            };
            self.event(EventKind::Set, &place, span);
        }
        self.loop_body(body, step, done);
        self.goto_and_enter(step, span);
        // Not kept while waiting for the next one, which may take long.
        self.clear(value, span);
        self.end(Terminator::Goto(receive), span);
        self.current = done;
        for slots in [held, value] {
            let owned = true;
            self.clear(Slots { owned, ..slots }, span);
        }
    }
}
