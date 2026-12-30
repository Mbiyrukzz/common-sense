//! Raw memory: `import std/raw`, and the methods of a Pointer.
//!
//! The types say how large something is and what it is, but nobody knows whether it is there. So reading and
//! writing need `unsafe`, as calls to C do. Only in the VM each of them is checked, as the memory there is
//! simulated.

use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, STD_RAW, Span};

use crate::check::{Checker, error};
use crate::hir::*;

const METHODS: &[(&str, RawOp)] = &[
    ("read", RawOp::Read),
    ("write", RawOp::Write),
    ("plus", RawOp::Plus),
    ("address", RawOp::Address),
    ("read_bytes", RawOp::ReadBytes),
    ("write_bytes", RawOp::WriteBytes),
];

/// What the module declares.
const FUNCTIONS: &[(&str, RawOp)] = &[
    ("at", RawOp::At),
    ("allocate", RawOp::Allocate),
    ("free", RawOp::Free),
    ("copy", RawOp::Copy),
    ("fill", RawOp::Fill),
];

/// The function with this name, if it is one of the module for raw memory.
pub fn in_raw(module: &str, name: &str) -> Option<RawOp> {
    let mut all = FUNCTIONS.iter().filter(|_| module == STD_RAW);
    all.find(|(known, _)| *known == name).map(|(_, op)| *op)
}

/// How programs call what does this.
pub fn full_name(func: Native) -> Option<String> {
    let find = |all: &[(&str, RawOp)]| {
        let mut all = all.iter();
        let found = all.find(|(_, op)| op.reaches() == Some(func))?;
        Some(found.0.to_string())
    };
    let method = find(METHODS).map(|name| format!("Pointer.{name}"));
    method.or_else(|| Some(format!("raw.{}", find(FUNCTIONS)?)))
}

impl Checker<'_, '_> {
    /// `pointer.name(args)`
    pub fn pointer_method(
        &mut self,
        base: Expr,
        id: PointerId,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Expr {
        let Some(op) = self.known_method(base.ty, METHODS, name, args) else {
            return error(span);
        };
        let item = self.types.pointers[id].item;
        let params: &[Type] = match op {
            RawOp::Read | RawOp::Plus | RawOp::ReadBytes => &[Type::Int],
            RawOp::Write => &[Type::Int, item],
            RawOp::WriteBytes => &[Type::Bytes],
            _ => &[],
        };
        let values = self.method_args(name, args, params);
        if op != RawOp::Address && !self.types.allows(item, Constraint::Layout) {
            let shown = self.types.name(item);
            let (message, help) = match self.types.is_in_c(item) {
                true => (
                    format!("only C knows what is in `{shown}`"),
                    "for its bytes, make a Pointer to these: `raw.at(pointer.address())`"
                        .to_string(),
                ),
                false => (
                    format!("nobody knows how {shown} is kept in memory"),
                    self.types.layout_help(item),
                ),
            };
            let label = format!("a Pointer to it has no `{}`", name.name);
            self.diags
                .push(Diagnostic::new("E0345", name.span, message, label).help(help));
            return error(span);
        }
        if !self.check_arg_count(name, args.len(), params.len(), None) {
            if let (RawOp::Read | RawOp::Write, Some(diag)) = (op, self.diags.last_mut()) {
                diag.help = Some(format!(
                    "the first one says which element, counted from there: `{}(0{})`",
                    name.name,
                    if op == RawOp::Write { ", value" } else { "" }
                ));
            }
            return error(span);
        }
        self.check_raw(op, &name.name, span);
        let ty = match op {
            RawOp::Read => item,
            RawOp::Plus => base.ty,
            RawOp::Address => Type::Small(Whole::UInt64),
            RawOp::ReadBytes => Type::Bytes,
            _ => Type::Unit,
        };
        Expr {
            kind: ExprKind::Raw(op, std::iter::once(base).chain(values).collect()),
            ty,
            span,
        }
    }

    /// Calls a function of the module for raw memory.
    pub fn raw_call(&mut self, op: RawOp, name: &str, args: Vec<Arg>, span: Span) -> ExprKind {
        self.check_raw(op, name, span);
        let values = args.into_iter().map(|arg| match arg {
            Arg::Value(value) => value,
            Arg::Mut(_) => unreachable!("the standard library declares no such parameter"),
        });
        ExprKind::Raw(op, values.collect())
    }

    /// Checks that what can harm the memory is in `unsafe`, and notes that the function does this.
    fn check_raw(&mut self, op: RawOp, name: &str, span: Span) {
        let Some(func) = op.reaches() else { return };
        self.note_effect(func, span);
        self.need_unsafe(name, "the memory", span);
    }

    /// Reports a call that is not in `unsafe`. `to` is what it can harm.
    pub fn need_unsafe(&mut self, name: &str, to: &str, span: Span) {
        if self.is_in_unsafe() {
            return;
        }
        let message = format!("nobody can check what `{name}` does to {to}");
        let help = "if you are sure that this is the right place, write `unsafe { ... }` around it";
        self.diags
            .push(Diagnostic::new("E0367", span, message, "not in `unsafe`").help(help));
    }
}
