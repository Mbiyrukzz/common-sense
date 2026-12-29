//! Lowering of arrays, and of values with a `Layout` to Bytes and back.

use std::rc::Rc;

use cns_bytecode::whole::{Calc, CalcOp};
use cns_bytecode::{Native, Number, Ty, Whole};
use cns_sema::hir::{BinOp, Expr, ExprKind, LocalId, Type, UnOp};
use cns_syntax::Span;

use crate::lower::{Lower, Slots, words};
use crate::mir::*;

impl Lower<'_> {
    /// An Array with these elements.
    pub fn array(&mut self, items: &[Expr], dst: LocalId, span: Span) {
        self.assign(dst, Rvalue::WithRoom(items.len()), span);
        self.push_all(items, dst, true, span);
    }

    /// An Array in which each element is `value`.
    pub fn filled(&mut self, value: &Expr, count: usize, dst: LocalId, span: Span) {
        let slots = self.operand(value);
        let values = self.given(slots, value.span);
        let count = self.int(count as i64, span);
        self.assign(dst, Rvalue::Filled(count, values), span);
    }

    /// What the program has from its start, if `expr` is an Array and all of it is known.
    pub fn table(&self, expr: &Expr) -> Option<Rc<Table>> {
        let (items, size) = match &expr.kind {
            ExprKind::Fixed(inner) => {
                let known = self
                    .layouts
                    .tables
                    .borrow()
                    .get(&Rc::as_ptr(inner))
                    .cloned();
                return known.unwrap_or_else(|| {
                    let table = self.table(inner);
                    let mut tables = self.layouts.tables.borrow_mut();
                    tables.insert(Rc::as_ptr(inner), table.clone());
                    table
                });
            }
            ExprKind::List(items) => (&items[..], items.len()),
            ExprKind::Filled(value, size) => (std::slice::from_ref(&**value), *size),
            _ => return None,
        };
        let (Type::Array(_), &[Ty::Collection(of)]) = (expr.ty, self.layouts.slots(expr.ty)) else {
            return None;
        };
        let mut values = Vec::new();
        for item in items {
            self.known(item, &mut values)?;
        }
        Some(Rc::new(Table { of, size, values }))
    }

    /// Adds the values of `expr`, one for each slot, if all of them are known.
    fn known(&self, expr: &Expr, out: &mut Vec<Value>) -> Option<()> {
        let ty = expr.ty;
        // Those of a struct or variant are not always in order.
        let in_order = |parts: Vec<(usize, &Expr)>, tag: Option<usize>| {
            let mut all: Vec<Option<Value>> = vec![None; self.layouts.slots(ty).len()];
            if let Some(tag) = tag {
                all[0] = Some(Value::Int(tag as i64));
            }
            for (start, part) in parts {
                let mut values = Vec::new();
                self.known(part, &mut values)?;
                for (to, value) in all[start..].iter_mut().zip(values) {
                    *to = Some(value);
                }
            }
            let slots = self.layouts.slots(ty).iter();
            let all = all.into_iter().zip(slots);
            all.map(|(value, slot)| value.or_else(|| self.unused(*slot)))
                .collect::<Option<Vec<Value>>>()
        };
        match &expr.kind {
            ExprKind::Int(n) => out.push(Value::Int(*n)),
            ExprKind::Float(n) => out.push(Value::Float(*n)),
            ExprKind::Bool(is) => out.push(Value::Bool(*is)),
            ExprKind::Str(text) => out.push(Value::Str(text.clone())),
            ExprKind::Decimal(number) => out.extend(words(number).map(Value::Int)),
            ExprKind::Unary(UnOp::Neg, inner) => match inner.kind {
                ExprKind::Int(n) => {
                    let n = n.checked_neg()?;
                    let of = ty.whole().filter(|of| of.has_sign())?;
                    let (lowest, highest) = of.limits();
                    let fits = i128::from(n) >= lowest.into() && i128::from(n) <= highest.into();
                    out.push(Value::Int(fits.then_some(n)?));
                }
                ExprKind::Float(n) => out.push(Value::Float(-n)),
                _ => return None,
            },
            ExprKind::Struct(fields) => {
                let start = |index: usize| self.layouts.field(ty, index).0;
                let fields = fields.iter().map(|(index, value)| (start(*index), value));
                out.extend(in_order(fields.collect(), None)?);
            }
            ExprKind::Variant(variant, values) => {
                let places = self.layouts.payload(ty, *variant).iter();
                let values = places.map(|(start, _)| *start).zip(values);
                out.extend(in_order(values.collect(), Some(*variant))?);
            }
            ExprKind::Fixed(_) | ExprKind::List(_) | ExprKind::Filled(..) => {
                out.push(Value::Table(self.table(expr)?));
            }
            _ => return None,
        }
        Some(())
    }

    /// What is in a slot that a variant does not use.
    fn unused(&self, slot: Ty) -> Option<Value> {
        Some(match slot {
            Ty::Int => Value::Int(0),
            Ty::Float => Value::Float(0.0),
            Ty::Bool => Value::Bool(false),
            Ty::Str => Value::Str(String::new()),
            Ty::Collection(of) if self.layouts.is_in_order(of) => Value::Table(Rc::new(Table {
                of,
                size: 0,
                values: Vec::new(),
            })),
            Ty::Bytes | Ty::Collection(_) => return None,
        })
    }

    /// Does something for each position from 0 to below `count`.
    pub fn repeat(&mut self, count: usize, span: Span, body: impl FnOnce(&mut Self, LocalId)) {
        let outer_temps = self.used_temps.len();
        let at = self.int(0, span);
        let limit = self.int(count as i64, span);
        self.count_to(at, limit, span, |lower| {
            let outer_temps = lower.used_temps.len();
            body(lower, at);
            lower.reuse_temps(outer_temps, span);
        });
        self.reuse_temps(outer_temps, span);
    }

    /// Reads an element of an Array.
    pub fn element_at(&mut self, array: LocalId, at: LocalId, ty: Type, span: Span) -> Slots {
        let slots = self.temp(ty);
        for (part, slot) in slots.iter().enumerate() {
            let value = Rvalue::Part {
                from: array,
                at,
                part,
                take: false,
            };
            self.assign(slot, value, span);
        }
        slots
    }

    /// Compares two arrays. Goes to `no` once two elements are different.
    pub fn go_on_if_same_elements(
        &mut self,
        (a, b): (LocalId, LocalId),
        array: Type,
        no: BlockId,
        span: Span,
    ) {
        let (item, count) = self.layouts.array(array);
        self.repeat(count, span, |lower, at| {
            let one = lower.element_at(a, at, item, span);
            let other = lower.element_at(b, at, item, span);
            let holds = |slot: LocalId| matches!(lower.locals[slot], Ty::Collection(_));
            if !one.iter().any(holds) {
                return lower.go_on_if_same(one.first, other.first, item, no, span);
            }
            // Leaving from here also has to free what is in these.
            let different = lower.new_block();
            lower.go_on_if_same(one.first, other.first, item, different, span);
            let same = std::mem::replace(&mut lower.current, different);
            lower.clear(one, span);
            lower.clear(other, span);
            lower.end(Terminator::Goto(no), span);
            lower.current = same;
        });
    }

    /// A List with the elements of an Array.
    pub fn copy_to_list(&mut self, array: LocalId, ty: Type, dst: LocalId, span: Span) {
        let (item, count) = self.layouts.array(ty);
        self.assign(dst, Rvalue::WithRoom(count), span);
        self.repeat(count, span, |lower, at| {
            let element = lower.element_at(array, at, item, span);
            let values = lower.given(element, span);
            lower.push(dst, values, true, span);
        });
    }

    /// The Bytes of a value with a `Layout`. All its numbers go into a List first.
    pub fn pack(&mut self, value: &Expr, dst: LocalId, span: Span) {
        let slots = self.operand(value);
        let numbers = self.temp(self.layouts.list_of(Type::Int));
        let count = self.layouts.number_count(value.ty);
        self.assign(numbers.first, Rvalue::WithRoom(count), span);
        self.add_numbers(value.ty, slots.first, numbers.first, span);
        let form = self.temp(Type::String);
        self.assign(form.first, Rvalue::Str(self.layouts.form(value.ty)), span);
        let args = [form, numbers];
        self.native(Native::PackNumbers, &args, Type::Bytes, dst, span);
    }

    fn add_numbers(&mut self, ty: Type, first: LocalId, numbers: LocalId, span: Span) {
        match ty {
            Type::Struct(_) => {
                for index in 0..self.layouts.field_count(ty) {
                    let (start, ty) = self.layouts.field(ty, index);
                    self.add_numbers(ty, first + start, numbers, span);
                }
            }
            Type::Array(_) => {
                let (item, count) = self.layouts.array(ty);
                self.repeat(count, span, |lower, at| {
                    let element = lower.element_at(first, at, item, span);
                    lower.add_numbers(item, element.first, numbers, span);
                });
            }
            _ => {
                let outer_temps = self.used_temps.len();
                let mut number = first;
                if let Type::Float | Type::Float32 = ty {
                    number = self.temp(Type::Int).first;
                    let float = Slots::one(first);
                    self.native(Native::FloatToBits, &[float], Type::Int, number, span);
                }
                self.push(numbers, vec![number], true, span);
                self.reuse_temps(outer_temps, span);
            }
        }
    }

    /// The other way: an Option with the value in these Bytes, from this position on.
    pub fn unpack(&mut self, bytes: &Expr, at: &Expr, option: Type, dst: LocalId, span: Span) {
        let (start, ty) = self.layouts.payload(option, 0)[0];
        let size = self.layouts.byte_count(ty);
        let operands = self.operands(&[bytes, at]);
        let (bytes, at) = (operands[0], operands[1].first);
        let (read, some) = (self.new_block(), self.new_block());
        let (none, done) = (self.new_block(), self.new_block());

        // All of it has to be there. After that, nothing can go wrong.
        let zero = self.int(0, span);
        let is_after = self.temp(Type::Bool).first;
        self.assign(is_after, Rvalue::Binary(BinOp::Le, zero, at), span);
        let end = |cond, yes| Terminator::Branch {
            cond,
            yes,
            no: none,
        };
        self.end(end(is_after, read), span);
        self.current = read;
        let last = self.temp(Type::Int).first;
        self.native(Native::ByteCount, &[bytes], Type::Int, last, span);
        let size = self.int(size as i64, span);
        let less = Calc::new(CalcOp::SubAround, Whole::Int);
        self.assign(last, Rvalue::Calc(less, last, size), span);
        let is_before = self.temp(Type::Bool).first;
        self.assign(is_before, Rvalue::Binary(BinOp::Le, at, last), span);
        self.end(end(is_before, some), span);

        self.current = some;
        let next = self.temp(Type::Int).first;
        self.assign(next, Rvalue::Copy(at), span);
        self.read_numbers(ty, bytes.first, next, dst + start, span);
        self.finish_variant(option, 0, dst, span);
        self.end(Terminator::Goto(done), span);

        self.current = none;
        self.finish_variant(option, 1, dst, span);
        self.end(Terminator::Goto(done), span);
        self.current = done;
    }

    /// Reads a value that starts at `next`, and moves that to its end.
    fn read_numbers(&mut self, ty: Type, from: LocalId, next: LocalId, dst: LocalId, span: Span) {
        match ty {
            Type::Struct(_) => {
                for index in 0..self.layouts.field_count(ty) {
                    let (start, ty) = self.layouts.field(ty, index);
                    self.read_numbers(ty, from, next, dst + start, span);
                }
            }
            Type::Array(_) => {
                let (item, count) = self.layouts.array(ty);
                self.assign(dst, Rvalue::WithRoom(count), span);
                self.repeat(count, span, |lower, _| {
                    let element = lower.temp(item);
                    lower.read_numbers(item, from, next, element.first, span);
                    let values = lower.given(element, span);
                    lower.push(dst, values, true, span);
                });
            }
            _ => {
                let form = number(ty).expect("checked to be a number");
                let at = next;
                self.assign(dst, Rvalue::Number { from, at, form }, span);
                let outer_temps = self.used_temps.len();
                let size = self.int(form.size() as i64, span);
                let sum = Calc::new(CalcOp::AddAround, Whole::Int);
                self.assign(next, Rvalue::Calc(sum, next, size), span);
                self.reuse_temps(outer_temps, span);
            }
        }
    }

    /// Adds an element. `has_room` says that the List or Array was made with room for it.
    pub fn push(&mut self, list: LocalId, values: Vec<LocalId>, has_room: bool, span: Span) {
        let kind = StmtKind::Push {
            list,
            values,
            has_room,
        };
        self.emit(kind, span);
    }
}

/// What a value of this type is in a `Layout`, if it is a single number.
pub fn number(ty: Type) -> Option<Number> {
    Some(match ty {
        Type::Float => Number::Float,
        Type::Float32 => Number::Float32,
        // Code that leaves the type open is only here to find out who owns what.
        Type::Param(_) => Number::Whole(Whole::Int),
        _ => Number::Whole(ty.whole()?),
    })
}
