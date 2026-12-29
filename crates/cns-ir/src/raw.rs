//! Lowering of raw memory. A value there is a row of numbers, and each of them is read or written on its own, in
//! order.

use cns_bytecode::whole::{Calc, CalcOp};
use cns_bytecode::{Native, Number, Ty, Whole};
use cns_sema::hir::{BinOp, Expr, ExprKind, LocalId, RawOp, Type};
use cns_syntax::Span;

use crate::arrays::number;
use crate::lower::{Lower, Slots};
use crate::mir::*;

/// Where something is in memory: the variable with an address, and how many bytes after that.
#[derive(Clone, Copy)]
struct Spot {
    base: LocalId,
    after: usize,
}

impl Spot {
    fn at(base: LocalId) -> Spot {
        Spot { base, after: 0 }
    }

    fn plus(self, bytes: usize) -> Spot {
        let after = self.after + bytes;
        Spot { after, ..self }
    }
}

impl Lower<'_> {
    pub fn raw(&mut self, op: RawOp, args: &[Expr], ty: Type, dst: LocalId, span: Span) {
        let given: Vec<&Expr> = args.iter().collect();
        let slots = self.operands(&given);
        // What the Pointer among them, or that this gives, refers to.
        let item = match (op, ty) {
            (RawOp::At | RawOp::Allocate, Type::Pointer(id)) => Some(self.layouts.behind(id)),
            _ => match args[0].ty {
                Type::Pointer(id) => Some(self.layouts.behind(id)),
                _ => None,
            },
        };
        let size = |lower: &mut Self| {
            let item = item.expect("checked to be a Pointer");
            let size = lower.layouts.byte_count(item) as i64;
            Slots::one(lower.int(size, span))
        };
        match op {
            RawOp::At => {
                self.native(Native::CheckAddress, &slots, Type::Unit, dst, span);
                self.assign(dst, Rvalue::Copy(slots[0].first), span);
            }
            RawOp::Address => self.assign(dst, Rvalue::Copy(slots[0].first), span),
            RawOp::Plus => {
                let size = size(self);
                let args = [slots[0], slots[1], size];
                self.native(Native::MoveAddress, &args, ty, dst, span);
            }
            RawOp::Read | RawOp::Write => {
                let mut base = slots[0].first;
                if !matches!(args[1].kind, ExprKind::Int(0)) {
                    let size = size(self);
                    let there = self.temp(Type::Int).first;
                    let args = [slots[0], slots[1], size];
                    self.native(Native::MoveAddress, &args, Type::Int, there, span);
                    base = there;
                }
                match op {
                    RawOp::Read => self.read_raw(ty, Spot::at(base), dst, span),
                    _ => self.write_raw(args[2].ty, slots[2].first, Spot::at(base), span),
                }
            }
            RawOp::ReadBytes => self.native(Native::LoadBytes, &slots, ty, dst, span),
            RawOp::WriteBytes => self.native(Native::StoreBytes, &slots, ty, dst, span),
            RawOp::Copy => {
                let size = size(self);
                let args = [slots[0], slots[1], slots[2], size];
                self.native(Native::CopyRaw, &args, ty, dst, span);
            }
            RawOp::Fill => {
                // The first one is written, unless there is none, and then it is repeated.
                let (to, value, count) = (slots[0], slots[1], slots[2]);
                let (some, after) = (self.new_block(), self.new_block());
                let zero = self.int(0, span);
                let is_some = self.temp(Type::Bool).first;
                self.assign(is_some, Rvalue::Binary(BinOp::Lt, zero, count.first), span);
                let branch = Terminator::Branch {
                    cond: is_some,
                    yes: some,
                    no: after,
                };
                self.end(branch, span);
                self.current = some;
                self.write_raw(args[1].ty, value.first, Spot::at(to.first), span);
                self.goto_and_enter(after, span);
                let size = size(self);
                self.native(Native::RepeatRaw, &[to, count, size], ty, dst, span);
            }
            RawOp::Allocate => {
                let size = size(self);
                self.native(Native::AllocateRaw, &[slots[0], size], ty, dst, span);
            }
            RawOp::Free => self.native(Native::FreeRaw, &slots, ty, dst, span),
        }
    }

    /// The address of a spot.
    fn address(&mut self, spot: Spot, span: Span) -> LocalId {
        if spot.after == 0 {
            return spot.base;
        }
        let after = self.int(spot.after as i64, span);
        let address = self.temp(Type::Int).first;
        let sum = Calc::new(CalcOp::AddAround, Whole::Int);
        self.assign(address, Rvalue::Calc(sum, spot.base, after), span);
        address
    }

    /// Does something for each element of an Array in memory.
    fn each_spot(
        &mut self,
        (count, size): (usize, usize),
        start: Spot,
        span: Span,
        body: impl FnOnce(&mut Self, LocalId, Spot),
    ) {
        let start = self.address(start, span);
        let next = self.temp(Type::Int).first;
        self.assign(next, Rvalue::Copy(start), span);
        self.repeat(count, span, |lower, at| {
            body(lower, at, Spot::at(next));
            let size = lower.int(size as i64, span);
            let sum = Calc::new(CalcOp::AddAround, Whole::Int);
            lower.assign(next, Rvalue::Calc(sum, next, size), span);
        });
    }

    /// Reads a value.
    fn read_raw(&mut self, ty: Type, from: Spot, dst: LocalId, span: Span) {
        let outer_temps = self.used_temps.len();
        match ty {
            Type::Struct(_) => {
                let mut from = from;
                for index in 0..self.layouts.field_count(ty) {
                    let (start, ty) = self.layouts.field(ty, index);
                    self.read_raw(ty, from, dst + start, span);
                    from = from.plus(self.layouts.byte_count(ty));
                }
            }
            Type::Array(_) => {
                let (item, count) = self.layouts.array(ty);
                self.assign(dst, Rvalue::WithRoom(count), span);
                let size = self.layouts.byte_count(item);
                self.each_spot((count, size), from, span, |lower, _, spot| {
                    let element = lower.temp(item);
                    lower.read_raw(item, spot, element.first, span);
                    let values = lower.given(element, span);
                    lower.push(dst, values, true, span);
                });
            }
            _ => {
                let form = number(ty).expect("checked to have a Layout");
                let func = match form.ty() {
                    Ty::Float => Native::LoadFloat,
                    _ => Native::LoadWhole,
                };
                let args = [self.address(from, span), self.letter(form, span)];
                self.native(func, &args.map(Slots::one), ty, dst, span);
            }
        }
        self.reuse_temps(outer_temps, span);
    }

    /// Writes the value that is in the slots from `first` on.
    fn write_raw(&mut self, ty: Type, first: LocalId, to: Spot, span: Span) {
        let outer_temps = self.used_temps.len();
        match ty {
            Type::Struct(_) => {
                let mut to = to;
                for index in 0..self.layouts.field_count(ty) {
                    let (start, ty) = self.layouts.field(ty, index);
                    self.write_raw(ty, first + start, to, span);
                    to = to.plus(self.layouts.byte_count(ty));
                }
            }
            Type::Array(_) => {
                let (item, count) = self.layouts.array(ty);
                let size = self.layouts.byte_count(item);
                self.each_spot((count, size), to, span, |lower, at, spot| {
                    let element = lower.element_at(first, at, item, span);
                    lower.write_raw(item, element.first, spot, span);
                });
            }
            _ => {
                let form = number(ty).expect("checked to have a Layout");
                let func = match form.ty() {
                    Ty::Float => Native::StoreFloat,
                    _ => Native::StoreWhole,
                };
                let args = [self.address(to, span), self.letter(form, span), first];
                self.native(func, &args.map(Slots::one), Type::Unit, first, span);
            }
        }
        self.reuse_temps(outer_temps, span);
    }

    fn letter(&mut self, form: Number, span: Span) -> LocalId {
        self.int(u32::from(form.letter()).into(), span)
    }
}
