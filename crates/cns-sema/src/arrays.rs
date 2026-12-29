//! Arrays, and what structs with a `Layout` get from it.

use std::rc::Rc;

use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, Span};

use crate::check::{Checker, error};
use crate::constants::whole_value;
use crate::functions::PASS_ON;
use crate::hir::*;
use crate::types::ARRAY;

const METHODS: &[(&str, Option<Method>)] = &[
    ("len", Some(Method::Len)),
    ("get", Some(Method::Get)),
    ("to_list", Some(Method::ToList)),
    (TO_BYTES, None),
];

/// Only if the elements have a `Layout`, or the struct has one.
const TO_BYTES: &str = "to_bytes";
/// The only function on the type itself.
const FILLED: &str = "filled";
/// The functions on a struct with a `Layout`, and the number of its bytes.
const FROM_BYTES: &str = "from_bytes";
const SIZE: &str = "SIZE";

/// The names of functions that a struct with a `Layout` has already.
pub const OF_LAYOUTS: [&str; 2] = [TO_BYTES, FROM_BYTES];

/// Which element of an Array in a constant this is.
pub fn fixed_element(of: &Expr, at: usize) -> Option<&Expr> {
    match &of.kind {
        ExprKind::Fixed(inner) => fixed_element(inner, at),
        ExprKind::List(values) => values.get(at),
        ExprKind::Filled(value, size) => (at < *size).then_some(&**value),
        _ => None,
    }
}

/// How many elements an Array in a constant has.
pub fn fixed_size(of: &Expr) -> Option<usize> {
    match &of.kind {
        ExprKind::Fixed(inner) => fixed_size(inner),
        ExprKind::List(values) => Some(values.len()),
        ExprKind::Filled(_, size) => Some(*size),
        _ => None,
    }
}

/// An Array in which everything is calculated.
pub fn fixed(kind: ExprKind, ty: Type, span: Span) -> ExprKind {
    ExprKind::Fixed(Rc::new(Expr { kind, ty, span }))
}

impl Checker<'_, '_> {
    /// True if `expr` is the name of the type, as in `Array.filled(0)`.
    pub fn names_array(&self, expr: &ast::Expr) -> bool {
        matches!(&expr.kind, ast::ExprKind::Name(name) if name == ARRAY)
            && self.lookup(ARRAY).is_none()
    }

    /// `Array.filled(value)`. Any other name is an error, as is leaving out `args`.
    pub fn on_array(
        &mut self,
        name: &Ident,
        args: Option<&[ast::Arg]>,
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let Some(args) = args.filter(|_| name.name == FILLED) else {
            for arg in args.unwrap_or(&[]) {
                self.value(&arg.expr, None);
            }
            let (message, help) = match name.name.as_str() {
                FILLED => (
                    "`Array.filled` is a function, not a value".to_string(),
                    format!("to call it, write `Array.filled(value)`; {PASS_ON}"),
                ),
                other if METHODS.iter().any(|(known, _)| *known == other) => (
                    format!("`Array` has no function `{other}`"),
                    format!("this is a method: write `array.{other}(...)`"),
                ),
                other => (
                    format!("`Array` has no function `{other}`"),
                    "to make one, write its elements, as in `[1, 2, 3]`, or `Array.filled(0)`, which has \
                     the same one everywhere"
                        .to_string(),
                ),
            };
            let diag = Diagnostic::new("E0316", name.span, message, "cannot be used here");
            self.diags.push(diag.help(help));
            return error(span);
        };
        let known = match want {
            Some(ty @ Type::Array(id)) => Some((ty, &self.types.arrays[id])),
            _ => None,
        };
        let known = known.map(|(ty, array)| (ty, array.item, array.size));
        let params: &[Type] = match known {
            Some((_, ref item, _)) => &[*item],
            None => &[Type::Error],
        };
        let mut given = self.method_args(name, args, params);
        if !self.check_arg_count(name, given.len(), 1, None) {
            if let (true, Some(diag)) = (given.is_empty(), self.diags.last_mut()) {
                diag.help = Some("say what each element is, as in `Array.filled(0)`".to_string());
            }
            return error(span);
        }
        let Some((ty, _, size)) = known else {
            let example = "Array<Int, 80> = Array.filled(0)";
            return self.unknown_type("an Array", example, want, span);
        };
        Expr {
            kind: ExprKind::Filled(Box::new(given.remove(0)), size),
            ty,
            span,
        }
    }

    /// Reports an Array that is written with another number of elements than its type says.
    pub fn check_size(&mut self, id: ArrayId, count: usize, span: Span) {
        let Array { item, size, .. } = self.types.arrays[id];
        if count == size {
            return;
        }
        let (item, name) = (self.types.name(item), self.types.name(Type::Array(id)));
        let plural = |count| if count == 1 { "element" } else { "elements" };
        let message = format!("{name} has {size} {}, not {count}", plural(size));
        let label = format!("{count} {} here", plural(count));
        let help = match count {
            0 | 1 => "to have the same one everywhere, write `Array.filled(...)`".to_string(),
            _ => format!("write `Array<{item}, {count}>` for this many"),
        };
        self.diags
            .push(Diagnostic::new("E0363", span, message, label).help(help));
    }

    /// Reports a position that is known, and is not in the Array.
    pub fn check_position(&mut self, of: &Expr, name: Option<&str>, key: &Expr) {
        let Type::Array(id) = of.ty else { return };
        let Some(at) = whole_value(key).filter(|_| key.ty == Type::Int) else {
            return;
        };
        let size = self.types.arrays[id].size;
        if usize::try_from(at).is_ok_and(|at| at < size) {
            return;
        }
        let what = match (name, self.text(of)) {
            // As for a constant.
            (Some(name), _) => format!("`{name}`"),
            (None, text) if text.starts_with("...") => "this Array".to_string(),
            (None, text) => format!("`{text}`"),
        };
        let message = format!("{what} has no element {at}");
        let label = match size {
            1 => "its only one is 0".to_string(),
            size => format!("it has 0 to {}", size - 1),
        };
        self.diags
            .push(Diagnostic::new("E0364", key.span, message, label));
    }

    /// `base.name(args)` on an Array.
    pub fn array_method(
        &mut self,
        base: Expr,
        id: ArrayId,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Expr {
        let known = METHODS.iter().find(|(known, _)| *known == name.name);
        let Some(&(_, on)) = known else {
            let before = self.diags.len();
            self.known_method(base.ty, METHODS, name, args);
            let of_lists = crate::collections::is_list_method(&name.name);
            if let Some(diag) = self.diags[before..].last_mut().filter(|_| of_lists) {
                diag.help = Some(
                    "an Array always has the same elements; `.to_list()` gives a List, which has it"
                        .to_string(),
                );
            }
            return error(span);
        };
        let item = self.types.arrays[id].item;
        let params: &[Type] = match on {
            Some(Method::Get) => &[Type::Int],
            _ => &[],
        };
        let values = self.method_args(name, args, params);
        if !self.check_arg_count(name, args.len(), params.len(), None) {
            return error(span);
        }
        let Some(on) = on else {
            if !self.types.allows(item, Constraint::Layout) {
                let message = format!("an Array of {} has no bytes", self.types.name(item));
                let help = self.types.layout_help(item);
                self.diags.push(
                    Diagnostic::new("E0345", name.span, message, "not for these elements")
                        .help(help),
                );
                return error(span);
            }
            return self.packed(base, span);
        };
        let ty = match on {
            Method::Get => self.types.option(item, span, self.diags),
            Method::ToList => self.types.list(item, span, self.diags),
            _ => Type::Int,
        };
        Expr {
            kind: ExprKind::Method {
                on,
                base: Box::new(base),
                args: values,
            },
            ty,
            span,
        }
    }

    fn packed(&mut self, value: Expr, span: Span) -> Expr {
        // On the way, all numbers are in one of these.
        self.types.list(Type::Int, span, self.diags);
        Expr {
            kind: ExprKind::ToBytes(Box::new(value)),
            ty: Type::Bytes,
            span,
        }
    }

    /// Whether the compiler gives functions to this type, because it has a `Layout`.
    fn has_layout(&self, ty: Type) -> bool {
        matches!(ty, Type::Struct(_)) && self.types.allows(ty, Constraint::Layout)
    }

    /// The names of what a type has because of its `Layout`.
    pub fn layout_names(&self, ty: Type, on_value: bool) -> &'static [&'static str] {
        match (self.has_layout(ty), on_value) {
            (false, _) => &[],
            (true, true) => &[TO_BYTES],
            (true, false) => &[FROM_BYTES, SIZE],
        }
    }

    /// `value.to_bytes()`, if the struct has it.
    pub fn layout_method(
        &mut self,
        base: Expr,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Result<Expr, Expr> {
        if name.name != TO_BYTES || !self.has_layout(base.ty) {
            return Err(base);
        }
        self.method_args(name, args, &[]);
        Ok(match self.check_arg_count(name, args.len(), 0, None) {
            true => self.packed(base, span),
            false => error(span),
        })
    }

    /// `Header.from_bytes(bytes, at)` and `Header.SIZE`, if the struct has them.
    pub fn on_layout(
        &mut self,
        ty: Type,
        name: &Ident,
        args: Option<&[ast::Arg]>,
        span: Span,
    ) -> Option<Expr> {
        if !self.has_layout(ty) {
            return None;
        }
        let base = self.types.name(ty);
        match (name.name.as_str(), args) {
            (SIZE, None) => {
                let memory = self.types.memory(ty)?;
                Some(Expr {
                    kind: ExprKind::Int(i64::try_from(memory.size).ok()?),
                    ty: Type::Int,
                    span,
                })
            }
            (SIZE, Some(args)) => {
                for arg in args {
                    self.value(&arg.expr, None);
                }
                let message = format!("`{base}.{SIZE}` is a number, not a function");
                let diag = Diagnostic::new("E0314", name.span, message, "cannot be called");
                self.diags.push(diag.help("leave out the parentheses"));
                Some(error(span))
            }
            (FROM_BYTES, None) => {
                self.not_a_value(&base, name, "from_bytes(...)");
                Some(error(span))
            }
            (FROM_BYTES, Some(args)) => {
                let mut values = self.method_args(name, args, &[Type::Bytes, Type::Int]);
                if !self.check_arg_count(name, args.len(), 2, None) {
                    if let (1, Some(diag)) = (args.len(), self.diags.last_mut()) {
                        diag.help = Some(format!(
                            "say where it starts, as in `{base}.from_bytes(bytes, 0)`"
                        ));
                    }
                    return Some(error(span));
                }
                self.types.list(Type::Int, span, self.diags);
                let at = Box::new(values.remove(1));
                Some(Expr {
                    kind: ExprKind::FromBytes(Box::new(values.remove(0)), at),
                    ty: self.types.option(ty, span, self.diags),
                    span,
                })
            }
            _ => None,
        }
    }
}
