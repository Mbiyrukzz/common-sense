//! Functions in structs and enums: methods, functions called on the type, and
//! the text form.

use cns_syntax::ast::{self, Ident, Mode};
use cns_syntax::{Diagnostic, Span};

use crate::check::{Checker, Signature, error};
use crate::hir::*;
use crate::names::closest;
use crate::types::private;

/// The method that gives the text form of a type.
pub const TO_STRING: &str = "to_string";

impl Signature {
    /// True if this can be the `to_string` of a type.
    pub fn gives_text(&self) -> bool {
        self.has_self && matches!(self.params[..], [(Mode::Read, _)]) && self.ret == Type::String
    }
}

impl<'a> Checker<'a, '_> {
    /// The function with this name in a declared struct or enum.
    pub fn member(&self, declared: Type, name: &str) -> Option<(usize, &'a Signature)> {
        let index = *self.members.get(&(declared, name))?;
        let signatures = self.signatures;
        Some((index, &signatures[index]))
    }

    /// The names of the functions in a type that can be called from here, either
    /// on a value or on the type.
    pub fn member_names(&self, declared: Type, on_value: bool) -> Vec<&'a str> {
        let members = self.members.iter().filter(|&(&(ty, _), &index)| {
            let found = &self.signatures[index];
            ty == declared && found.has_self == on_value && self.can_use(found)
        });
        let mut names: Vec<_> = members.map(|(&(_, name), &index)| (index, name)).collect();
        names.sort_unstable();
        names.into_iter().map(|(_, name)| name).collect()
    }

    fn can_use(&self, func: &Signature) -> bool {
        func.public || func.module == self.types.module
    }

    /// If `expr` is the name of a struct or enum, as in `Color.Red` or
    /// `paint.Color.Red`, returns the type.
    pub fn type_named(&self, expr: &ast::Expr) -> Option<Type> {
        match &expr.kind {
            ast::ExprKind::Name(name) if self.lookup(name).is_none() => self.types.declared(name),
            ast::ExprKind::Field { base, name } => {
                let (_, module) = self.module_named(base)?;
                self.types.public_type(module, &name.name)
            }
            _ => None,
        }
    }

    /// `Type.name(args)`, or `Type.name` if there are no `args`: a variant of an
    /// enum, or a function without `self`.
    pub fn on_type(
        &mut self,
        ty: Type,
        name: &Ident,
        args: Option<&[ast::Arg]>,
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let found = self.member(ty, &name.name);
        if let (Some(func), Some(args)) = (found, args)
            && !func.1.has_self
            && self.can_use(func.1)
        {
            return self.call_declared(func, name, None, args, want, span);
        }
        let names = self.member_names(ty, false);
        let similar = closest(&name.name, names.iter().copied());
        if let Type::Enum(id) = ty
            && found.is_none()
        {
            let variants = &self.types.enums[id].variants;
            if similar.is_none() || variants.iter().any(|v| v.name == name.name) {
                return self.variant(id, name, args.unwrap_or(&[]), want, span);
            }
        }
        for arg in args.unwrap_or(&[]) {
            self.value(&arg.expr, None);
        }
        let base = self.types.base_name(ty);
        let full = format!("{base}.{}", name.name);
        let diag = match found {
            Some((_, func)) if !self.can_use(func) => self.private_member(name, func),
            Some((_, func)) if func.has_self => Diagnostic::new(
                "E0340",
                name.span,
                format!("`{}` is called on a value, not on `{base}`", name.name),
                "a method",
            )
            .note(func.span, "has `self`")
            .help(format!("write `value.{}(...)`", name.name)),
            Some(_) => Diagnostic::new(
                "E0311",
                name.span,
                format!("`{full}` is a function, not a value"),
                "cannot be used here",
            )
            .help(format!("to call it, write `{full}(...)`")),
            None => {
                let message = format!("`{base}` has no function `{}`", name.name);
                let diag = Diagnostic::new("E0316", name.span, message, "unknown function");
                diag.help(match similar {
                    Some(similar) => format!("did you mean `{similar}`?"),
                    None if names.is_empty() => {
                        format!("to make one, write `{base} {{ ... }}`")
                    }
                    None => format!("its functions: {}", names.join(", ")),
                })
            }
        };
        self.diags.push(diag);
        error(span)
    }

    fn private_member(&self, name: &Ident, func: &Signature) -> Diagnostic {
        private(name, self.types.path(func.module), "fn", func.span)
    }

    /// `base.name(args)` on a value of a type that is `declared` in the program.
    pub fn declared_method(
        &mut self,
        base: Expr,
        declared: Type,
        name: &Ident,
        args: &[ast::Arg],
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let found = self.member(declared, &name.name);
        if let Some(func) = found
            && func.1.has_self
            && self.can_use(func.1)
        {
            return self.call_declared(func, name, Some(base), args, want, span);
        }
        for arg in args {
            self.value(&arg.expr, None);
        }
        let diag = match found {
            Some((_, func)) if !self.can_use(func) => self.private_member(name, func),
            Some((_, func)) => {
                let full = format!("{}.{}", self.types.base_name(declared), name.name);
                Diagnostic::new(
                    "E0340",
                    name.span,
                    format!("`{}` is not called on a value", name.name),
                    "not a method",
                )
                .note(func.span, "has no `self`")
                .help(format!("write `{full}(...)`"))
            }
            None => {
                let ty = self.types.name(base.ty);
                let message = format!("{ty} has no method `{}`", name.name);
                let diag = Diagnostic::new("E0316", name.span, message, "unknown method");
                let names = self.member_names(declared, true);
                diag.help(if self.has_field(base.ty, &name.name) {
                    format!("this is a field: `.{}`, without `()`", name.name)
                } else if let Some(similar) = closest(&name.name, names.iter().copied()) {
                    format!("did you mean `{similar}`?")
                } else if names.is_empty() {
                    let ty = self.types.base_name(declared);
                    format!("methods go inside `{ty}`, as in `fn {}(self)`", name.name)
                } else {
                    format!("its methods: {}", names.join(", "))
                })
            }
        };
        self.diags.push(diag);
        error(span)
    }

    fn has_field(&self, ty: Type, name: &str) -> bool {
        let Type::Struct(id) = ty else { return false };
        let mut fields = self.types.structs[id].fields.iter();
        fields.any(|field| field.name == name && self.types.can_use(ty, field))
    }

    /// Checks the value that a method is called on. Changing it needs no mark,
    /// just as with the methods of List and Map.
    pub fn receiver(&mut self, func: &Ident, value: Expr, mode: Mode) -> Arg {
        match mode {
            Mode::Read => Arg::Value(value),
            Mode::Take => Arg::Value(self.consume(value)),
            Mode::Mut => {
                self.check_target(&value, func, "changed by this method");
                match value.root() {
                    Some(_) => Arg::Mut(value),
                    None => Arg::Value(value),
                }
            }
        }
    }

    /// The text form of a struct or enum that has one.
    pub fn text_form(&mut self, value: Expr) -> Expr {
        let span = value.span;
        let declared = self.types.declared_type(value.ty);
        let func = declared.and_then(|declared| self.member(declared, TO_STRING));
        let types = self.types.args(value.ty).to_vec();
        let Some((index, func)) =
            func.filter(|(_, func)| func.gives_text() && func.own.len() == types.len())
        else {
            // Its declaration is wrong, which was reported.
            return error(span);
        };
        let name = Ident {
            name: TO_STRING.to_string(),
            span,
        };
        let id = self.function_for(index, types, &name);
        Expr {
            kind: ExprKind::Call(id, vec![Arg::Value(value)]),
            ty: func.ret,
            span,
        }
    }
}
