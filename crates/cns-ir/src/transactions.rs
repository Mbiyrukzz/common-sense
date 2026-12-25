//! Finds transactions that a function can never commit.
//!
//! `commit` takes the transaction, and so does a function that ends it instead. So if a
//! transaction arrives somewhere and is not moved on from there on any path, all that it did is
//! undone each time.

use cns_bytecode::Ty;
use cns_sema::hir::{Binding, Func, FuncId, LocalId, Mode, Program, Type};
use cns_syntax::{Diagnostic, Span};

use crate::layout::Layouts;
use crate::mir::{Body, Rvalue, StmtKind, Terminator};

pub fn check(func: &Func, body: &Body, program: &Program, layouts: &Layouts) -> Vec<Diagnostic> {
    let is_one = |ty: &Ty| layouts.is_transaction(*ty);
    if !body.locals.iter().any(is_one) {
        return Vec::new();
    }
    // Those behind the slots of the variables are temporaries.
    let owners = owners(func, layouts);
    let is_lent = |func: FuncId, arg: usize| {
        let func = &program.funcs[func];
        let param = self::owners(func, layouts).get(arg).copied();
        param.is_some_and(|id| func.locals[id].binding != Binding::Param(Mode::Take))
    };

    let mut mistakes = Vec::new();
    let transactions = body.locals.iter().enumerate().filter(|(_, ty)| is_one(ty));
    for (slot, _) in transactions {
        let owner = owners.get(slot).map(|&id| &func.locals[id]);
        let given = owner.filter(|local| local.binding == Binding::Param(Mode::Take));
        let Some(span) = given.map(|local| local.span).or(arrives(body, slot)) else {
            continue;
        };
        if moves_on(body, slot, &is_lent) {
            continue;
        }
        // What `match` looks at has no name, but its parts can have one.
        let part = |id| {
            let mut parts = func.aliases.iter();
            parts.find(move |part| part.place.local == id && is_itself(part.ty, program))
        };
        let name = owners.get(slot).and_then(|&id| match part(id) {
            Some(part) => Some(&part.name),
            None => Some(&func.locals[id])
                .filter(|local| (local.span.end - local.span.start) as usize == local.name.len())
                .filter(|local| local.name != "_" && is_itself(local.ty, program))
                .map(|local| &local.name),
        });
        let (what, how) = match name {
            Some(name) => (format!("`{name}`"), format!("`{name}.commit()?`")),
            None => (
                "this transaction".to_string(),
                "`commit()`, which needs a variable: `let change = ...`".to_string(),
            ),
        };
        mistakes.push(
            Diagnostic::new(
                "E0503",
                span,
                format!("{what} is never committed, so nothing that it does stays"),
                "undone at the end",
            )
            .help(format!("end it with {how}")),
        );
    }
    // A value can have been in several places, but it is one mistake.
    mistakes.dedup_by_key(|mistake: &mut Diagnostic| mistake.span.start);
    mistakes
}

/// Whether this is a transaction, and not something with one in it, such as a Result.
fn is_itself(ty: Type, program: &Program) -> bool {
    let Type::Struct(id) = ty else { return false };
    let mut fields = program.structs[id].fields.iter();
    fields.any(|field| field.ty == Type::OwnLink)
}

/// For each slot of its variables, which one it belongs to.
fn owners(func: &Func, layouts: &Layouts) -> Vec<LocalId> {
    let locals = func.locals.iter().enumerate();
    let slots = locals.flat_map(|(id, local)| layouts.slots(local.ty).iter().map(move |_| id));
    slots.collect()
}

/// Where a transaction that belongs to this function gets into a local.
fn arrives(body: &Body, slot: LocalId) -> Option<Span> {
    let mut stmts = body.blocks.iter().flat_map(|block| &block.stmts);
    let found = stmts.find(|stmt| match &stmt.kind {
        StmtKind::Assign(dst, Rvalue::Move(_)) => *dst == slot,
        // One that was only lent to a function comes back from it as well.
        StmtKind::Call { args, results, .. } => results.contains(&slot) && !args.contains(&slot),
        StmtKind::Wait { results, .. } | StmtKind::Receive { results, .. } => {
            results.contains(&slot)
        }
        _ => false,
    });
    found.map(|stmt| stmt.span)
}

/// Whether the transaction in this local can go somewhere else, such as to `commit`. A function
/// that only uses it does not count.
fn moves_on(body: &Body, slot: LocalId, is_lent: &dyn Fn(FuncId, usize) -> bool) -> bool {
    body.blocks.iter().any(|block| {
        let returned = matches!(&block.end, Terminator::Return(values) if values.contains(&slot));
        let moved = block.stmts.iter().any(|stmt| match &stmt.kind {
            StmtKind::Clear(_) => false,
            StmtKind::Call { func, args, .. } => {
                let given = args.iter().position(|&arg| arg == slot);
                given.is_some_and(|arg| !is_lent(*func, arg))
            }
            kind => kind.moves(slot),
        });
        returned || moved
    })
}
