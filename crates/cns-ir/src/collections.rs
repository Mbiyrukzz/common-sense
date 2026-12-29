//! Lowering of lists and maps, and of calls to built-in methods.
//!
//! A collection is only copied when it is changed while something else refers
//! to it. So nothing may hold on to one longer than needed: temporaries are
//! cleared once they are used, and to change a list inside another one, it is
//! taken out, changed, and put back.

use std::collections::HashSet;

use cns_bytecode::{Native, Ty, Whole};
use cns_sema::hir::{self, BinOp, Element, Expr, ExprKind, LocalId, Method, Place, Type};
use cns_syntax::Span;

use crate::lower::{Lower, Slots, in_place};
use crate::mir::*;

/// Something that can be changed: a variable or a part of one, or an element
/// somewhere inside it. The keys have been evaluated.
#[derive(Clone)]
pub struct Target {
    root: Place,
    /// How to get from the root to the element. Empty for the root itself.
    levels: Vec<Level>,
    span: Span,
}

#[derive(Clone, Copy)]
struct Level {
    /// The List or Map to look in.
    of: Type,
    key: Slots,
    /// Which part of the element is meant: where it starts, and its type.
    start: usize,
    ty: Type,
    /// True if it is the whole element.
    whole: bool,
}

/// A part of an element that was taken out, to be put back later.
pub struct Opened {
    from: LocalId,
    at: LocalId,
    start: usize,
    slots: Slots,
}

/// The steps from a variable to an element, outermost first.
pub fn steps(target: &Expr) -> Vec<&Element> {
    let mut steps = Vec::new();
    let mut target = target;
    while let ExprKind::Element(element) = &target.kind {
        steps.push(&**element);
        target = &element.of;
    }
    steps.reverse();
    steps
}

impl Lower<'_> {
    fn is_collection(&self, slot: LocalId) -> bool {
        matches!(self.locals[slot], Ty::Collection(_))
    }

    /// Frees the collections in these slots, which are not needed any more.
    pub fn clear(&mut self, slots: Slots, span: Span) {
        for slot in slots.iter() {
            if !self.is_collection(slot) {
                continue;
            }
            // Usually the last thing that happened is that it was moved on.
            let recent = self.blocks[self.current].stmts.iter().rev().take(32);
            let last = recent.map(|stmt| &stmt.kind).find_map(|stmt| {
                let moved = stmt.moves(slot);
                (moved || stmt.writes(slot)).then_some(moved && !stmt.writes(slot))
            });
            if last != Some(true) {
                self.emit(StmtKind::Clear(slot), span);
            }
        }
    }

    /// The slots to hand to an instruction that moves collections. Those that
    /// are still needed are replaced by a copy, which shares the contents.
    pub fn given(&mut self, slots: Slots, span: Span) -> Vec<LocalId> {
        slots
            .iter()
            .map(|slot| match self.locals[slot] {
                Ty::Collection(idx) if !slots.owned => {
                    let copy = self.temp(self.layouts.collection(idx)).first;
                    self.assign(copy, Rvalue::Copy(slot), span);
                    copy
                }
                _ => slot,
            })
            .collect()
    }

    pub fn int(&mut self, value: i64, span: Span) -> LocalId {
        let temp = self.temp(Type::Int).first;
        self.assign(temp, Rvalue::Int(value), span);
        temp
    }

    /// Puts together a target from keys that have been evaluated.
    pub fn target(&self, target: &Expr, keys: &mut impl Iterator<Item = Slots>) -> Target {
        let levels = steps(target).into_iter().map(|element| {
            let (start, ty) = self.layouts.element(element.of.ty, &element.path);
            Level {
                of: element.of.ty,
                key: keys.next().expect("one for each element"),
                start,
                ty,
                whole: element.path.is_empty(),
            }
        });
        Target {
            levels: levels.collect(),
            root: target.root().expect("checked to be a variable").clone(),
            span: target.span,
        }
    }

    /// Finds the element of `from` that a level is about.
    fn position(&mut self, from: LocalId, level: Level, span: Span) -> LocalId {
        match level.of {
            Type::Map(_) => {
                let at = self.temp(Type::Int).first;
                let key = level.key.iter().collect();
                self.assign(at, Rvalue::Locate(from, key), span);
                at
            }
            _ => level.key.first,
        }
    }

    /// Reads part of an element. With `take`, collections in it are moved out
    /// and leave an empty one behind.
    fn load(&mut self, part: &Opened, take: bool, span: Span) {
        for (i, slot) in part.slots.iter().enumerate() {
            let value = Rvalue::Part {
                from: part.from,
                at: part.at,
                part: part.start + i,
                take: take && self.is_collection(slot),
            };
            self.assign(slot, value, span);
        }
    }

    fn store(&mut self, part: &Opened, span: Span) {
        for (i, src) in self.given(part.slots, span).into_iter().enumerate() {
            let kind = StmtKind::SetPart {
                to: part.from,
                at: part.at,
                part: part.start + i,
                src,
            };
            self.emit(kind, span);
        }
    }

    /// Takes the target out of everything around it. Returns the slots that
    /// hold it, and what `close` needs to put it back.
    pub fn open(&mut self, target: &Target) -> (Slots, Vec<Opened>) {
        self.event(EventKind::Use, &target.root, target.span);
        self.open_levels(&target.root, &target.levels, target.span)
    }

    fn open_levels(&mut self, root: &Place, levels: &[Level], span: Span) -> (Slots, Vec<Opened>) {
        let mut slots = self.place(root);
        let mut opened = Vec::new();
        for &level in levels {
            let from = slots.first;
            let at = self.position(from, level, span);
            slots = self.temp(level.ty);
            let part = Opened {
                from,
                at,
                start: level.start,
                slots,
            };
            self.load(&part, true, span);
            opened.push(part);
        }
        (slots, opened)
    }

    pub fn close(&mut self, target: &Target, opened: Vec<Opened>) {
        for part in opened.iter().rev() {
            self.store(part, target.span);
        }
        self.changed(&target.root, target.span);
    }

    /// `target = value`
    pub fn set_element(&mut self, target: &Expr, value: &Expr, span: Span) {
        let keys: Vec<&Expr> = steps(target).iter().map(|element| &element.key).collect();
        let mut later = HashSet::new();
        value.actions(&mut |action| later.extend(action.ends()));
        let keys = self.operands_before(&keys, later);
        let target = self.target(target, &mut keys.into_iter());

        let outer = self.old.replace(target.clone());
        let slots = self.operand(value);
        self.old = outer;

        self.event(EventKind::Use, &target.root, target.span);
        let (&last, before) = target.levels.split_last().expect("an element");
        let (collection, opened) = self.open_levels(&target.root, before, target.span);
        let from = collection.first;
        if last.whole && matches!(last.of, Type::Map(_)) {
            let kind = StmtKind::Put {
                map: from,
                key: last.key.iter().collect(),
                values: self.given(slots, span),
            };
            self.emit(kind, span);
        } else {
            let part = Opened {
                from,
                at: self.position(from, last, target.span),
                start: last.start,
                slots,
            };
            self.store(&part, target.span);
        }
        self.close(&target, opened);
    }

    /// Reads what the target of an assignment holds before it changes.
    pub fn old_value(&mut self, dst: LocalId, span: Span) {
        let target = self.old.clone().expect("only used in an assignment");
        self.event(EventKind::Use, &target.root, span);
        let mut from = self.place(&target.root);
        for (i, &level) in target.levels.iter().enumerate() {
            let at = self.position(from.first, level, target.span);
            let slots = if i + 1 == target.levels.len() {
                Slots {
                    first: dst,
                    ..self.layouts_slots(level.ty)
                }
            } else {
                self.temp(level.ty)
            };
            let part = Opened {
                from: from.first,
                at,
                start: level.start,
                slots,
            };
            self.load(&part, false, target.span);
            if i > 0 {
                self.clear(from, span);
            }
            from = slots;
        }
    }

    fn layouts_slots(&self, ty: Type) -> Slots {
        Slots {
            first: 0,
            count: self.layouts.slots(ty).len(),
            owned: true,
        }
    }

    /// Reads an element into the slots starting at `dst`.
    pub fn element(&mut self, element: &Element, dst: LocalId, span: Span) {
        let (start, ty) = self.layouts.element(element.of.ty, &element.path);
        let operands = self.operands(&[&element.of, &element.key]);
        let level = Level {
            of: element.of.ty,
            key: operands[1],
            start,
            ty,
            whole: element.path.is_empty(),
        };
        let from = operands[0].first;
        let part = Opened {
            from,
            at: self.position(from, level, span),
            start,
            slots: Slots {
                first: dst,
                ..self.layouts_slots(ty)
            },
        };
        self.load(&part, false, span);
    }

    pub fn list(&mut self, items: &[Expr], dst: LocalId, span: Span) {
        self.assign(dst, Rvalue::New, span);
        self.push_all(items, dst, false, span);
    }

    /// Adds these to the List or Array in `dst`.
    pub fn push_all(&mut self, items: &[Expr], dst: LocalId, has_room: bool, span: Span) {
        for item in items {
            let outer_temps = self.used_temps.len();
            let slots = self.operand(item);
            let values = self.given(slots, item.span);
            self.push(dst, values, has_room, item.span);
            self.reuse_temps(outer_temps, span);
        }
    }

    pub fn map(&mut self, entries: &[(Expr, Expr)], dst: LocalId, span: Span) {
        self.assign(dst, Rvalue::New, span);
        for (key, value) in entries {
            let outer_temps = self.used_temps.len();
            let operands = self.operands(&[key, value]);
            let kind = StmtKind::Put {
                map: dst,
                key: operands[0].iter().collect(),
                values: self.given(operands[1], value.span),
            };
            self.emit(kind, key.span);
            self.reuse_temps(outer_temps, span);
        }
    }

    /// Calls a method and puts its result, if any, in the slots from `dst` on.
    pub fn method(
        &mut self,
        on: Method,
        base: &Expr,
        args: &[Expr],
        result: Type,
        dst: LocalId,
        span: Span,
    ) {
        if let Method::Send | Method::Receive | Method::Close = on {
            return self.channel_method(on, base, args, result, dst, span);
        }
        if let Method::WaitAll | Method::WaitAllOk = on {
            return self.wait_for_all(base, result, dst, on == Method::WaitAllOk, span);
        }
        if !on.changes() {
            let exprs: Vec<&Expr> = std::iter::once(base).chain(args).collect();
            let operands = self.operands(&exprs);
            let from = operands[0].first;
            match on {
                Method::Join => self.native(Native::Join, &operands, result, dst, span),
                Method::Len => {
                    let length = self.length(from, base.ty);
                    self.assign(dst, length, span);
                }
                Method::ToList => self.copy_to_list(from, base.ty, dst, span),
                Method::Keys => self.assign(dst, Rvalue::Keys(from), span),
                Method::Values => self.assign(dst, Rvalue::Values(from), span),
                Method::Has => {
                    let at = self.temp(Type::Int).first;
                    let key = operands[1].iter().collect();
                    self.assign(at, Rvalue::Find(from, key), span);
                    let zero = self.int(0, span);
                    self.assign(dst, Rvalue::Binary(BinOp::Le, zero, at), span);
                }
                _ => {
                    self.find(from, operands[1], false, result, dst, span);
                }
            }
            return;
        }

        let keys: Vec<&Expr> = steps(base).iter().map(|element| &element.key).collect();
        let exprs: Vec<&Expr> = keys.iter().copied().chain(args).collect();
        let operands = self.operands(&exprs);
        let (keys, args) = operands.split_at(keys.len());
        let target = self.target(base, &mut keys.iter().copied());
        let (collection, opened) = self.open(&target);
        let from = collection.first;
        match on {
            Method::Push => {
                let values = self.given(args[0], span);
                self.push(from, values, false, span);
            }
            Method::Insert => {
                let kind = StmtKind::Insert {
                    list: from,
                    at: args[0].first,
                    values: self.given(args[1], span),
                };
                self.emit(kind, span);
            }
            Method::Sort => {
                let unsigned = self.layouts.item(base.ty) == Type::Small(Whole::UInt64);
                let list = from;
                self.emit(StmtKind::Sort { list, unsigned }, span);
            }
            Method::RemoveAt | Method::TakeOut => {
                let at = args[0].first;
                let slots = Slots {
                    first: dst,
                    ..self.layouts_slots(result)
                };
                self.take(from, at, slots, span);
                if on == Method::RemoveAt {
                    self.emit(StmtKind::Remove { from, at }, span);
                }
            }
            Method::Pop => {
                // The last position; -1 if there is none, which is not found.
                let last = self.temp(Type::Int).first;
                self.assign(last, Rvalue::Len(from), span);
                let one = self.int(1, span);
                self.assign(last, Rvalue::Binary(BinOp::Sub, last, one), span);
                let last = Slots {
                    first: last,
                    ..self.layouts_slots(Type::Int)
                };
                self.find(from, last, true, result, dst, span);
            }
            _ => self.find(from, args[0], true, result, dst, span),
        }
        self.close(&target, opened);
    }

    /// How many elements there are.
    fn length(&self, from: LocalId, ty: Type) -> Rvalue {
        match ty {
            Type::Array(_) => Rvalue::Int(self.layouts.array(ty).1 as i64),
            _ => Rvalue::Len(from),
        }
    }

    /// Takes an element out of a collection.
    fn remove(&mut self, from: LocalId, at: LocalId, slots: Slots, span: Span) {
        self.take(from, at, slots, span);
        self.emit(StmtKind::Remove { from, at }, span);
    }

    /// Takes the contents of an element, and leaves an empty one there.
    pub fn take(&mut self, from: LocalId, at: LocalId, slots: Slots, span: Span) {
        let part = Opened {
            from,
            at,
            start: 0,
            slots,
        };
        self.load(&part, true, span);
    }

    /// Makes an Option with the element for a key. With `take`, the element is
    /// also removed.
    fn find(
        &mut self,
        from: LocalId,
        key: Slots,
        take: bool,
        option: Type,
        dst: LocalId,
        span: Span,
    ) {
        let at = self.temp(Type::Int).first;
        self.assign(at, Rvalue::Find(from, key.iter().collect()), span);
        let zero = self.int(0, span);
        let missing = self.temp(Type::Bool).first;
        self.assign(missing, Rvalue::Binary(BinOp::Lt, at, zero), span);
        let (some, none, done) = (self.new_block(), self.new_block(), self.new_block());
        let end = Terminator::Branch {
            cond: missing,
            yes: none,
            no: some,
        };
        self.end(end, span);

        self.current = some;
        let (start, ty) = self.layouts.payload(option, 0)[0];
        let slots = Slots {
            first: dst + start,
            ..self.layouts_slots(ty)
        };
        if take {
            self.remove(from, at, slots, span);
        } else {
            let part = Opened {
                from,
                at,
                start: 0,
                slots,
            };
            self.load(&part, false, span);
        }
        self.finish_variant(option, 0, dst, span);
        self.end(Terminator::Goto(done), span);

        self.current = none;
        self.finish_variant(option, 1, dst, span);
        self.end(Terminator::Goto(done), span);
        self.current = done;
    }

    /// Evaluates what a loop goes over. The loop holds on to it, so changing
    /// the variable it came from does not affect the loop.
    fn hold(&mut self, value: Rvalue, ty: Type, span: Span) -> Slots {
        let held = self.new_slots(ty);
        self.assign(held.first, value, span);
        held
    }

    pub fn for_each(
        &mut self,
        items: &Expr,
        key: Option<LocalId>,
        item: Option<LocalId>,
        body: &[hir::Stmt],
        span: Span,
    ) {
        let outer_temps = self.used_temps.len();
        let source = self.operand(items);
        let from = source.first;
        // The lists to go through, and the variable for the elements of each.
        let mut held: Vec<(Slots, LocalId)> = Vec::new();
        let length = self.new_slots(Type::Int).first;
        let mut counter = None;
        if items.ty == Type::Bytes {
            self.native(Native::ByteCount, &[source], Type::Int, length, items.span);
        } else {
            let value = self.length(from, items.ty);
            self.assign(length, value, items.span);
        }
        match items.ty {
            Type::Map(_) => {
                let (keys, values) = self.layouts.entries(items.ty);
                if let Some(key) = key {
                    held.push((self.hold(Rvalue::Keys(from), keys, items.span), key));
                }
                if let Some(item) = item {
                    held.push((self.hold(Rvalue::Values(from), values, items.span), item));
                }
            }
            _ => {
                counter = key;
                if let Some(item) = item {
                    let value = match source.owned {
                        true => Rvalue::Move(from),
                        false => Rvalue::Copy(from),
                    };
                    held.push((self.hold(value, items.ty, items.span), item));
                }
            }
        }
        self.reuse_temps(outer_temps, span);

        let at = self.new_slots(Type::Int).first;
        self.assign(at, Rvalue::Int(0), span);
        self.count_to(at, length, span, |lower| {
            if let Some(counter) = counter {
                let variable = lower.variable(counter);
                lower.assign(variable.first, Rvalue::Copy(at), span);
            }
            for &(list, variable) in &held {
                if items.ty == Type::Bytes {
                    let variable = lower.variable(variable).first;
                    let at = Slots {
                        first: at,
                        count: 1,
                        owned: false,
                    };
                    lower.native(Native::ByteAt, &[list, at], Type::Int, variable, span);
                    continue;
                }
                let part = Opened {
                    from: list.first,
                    at,
                    start: 0,
                    slots: lower.variable(variable),
                };
                lower.load(&part, false, span);
            }
            lower.stmts(body);
        });
        for (list, variable) in held {
            self.clear(list, span);
            self.clear(self.variable(variable), span);
        }
    }

    /// Copies keys that are read straight from a variable, for when the
    /// variable may change before the last use of the key.
    pub fn keep_keys(&mut self, target: &Expr, keys: &mut [Slots]) {
        for (element, key) in steps(target).into_iter().zip(keys) {
            if in_place(&element.key).is_some() {
                let kept = self.temp(element.key.ty);
                self.copy_slots(*key, kept.first, element.key.span);
                *key = kept;
            }
        }
    }
}
