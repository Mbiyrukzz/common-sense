//! Channels: making them, their methods, and loops over them.

use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, Span};

use crate::check::{Checker, error};
use crate::hir::*;
use crate::types::CHANNEL;

const METHODS: &[(&str, Method)] = &[
    ("send", Method::Send),
    ("receive", Method::Receive),
    ("close", Method::Close),
];

pub fn is_channel_method(name: &str) -> bool {
    METHODS.iter().any(|(known, _)| *known == name)
}

impl Checker<'_, '_> {
    /// True if `expr` is the name of the type, as in `Channel.new(100)`.
    pub fn names_channel(&self, expr: &ast::Expr) -> bool {
        matches!(&expr.kind, ast::ExprKind::Name(name) if name == CHANNEL)
            && self.lookup(CHANNEL).is_none()
    }

    /// `Channel.new(size)`. Any other name is an error, as is leaving out `args`.
    pub fn on_channel(
        &mut self,
        name: &Ident,
        args: Option<&[ast::Arg]>,
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let args = match args {
            Some(args) if name.name == "new" => args,
            _ => {
                for arg in args.unwrap_or(&[]) {
                    self.value(&arg.expr, None);
                }
                let help = match is_channel_method(&name.name) {
                    true => format!("this is a method: write `channel.{}(...)`", name.name),
                    false => "to make one, write `Channel.new(size)`".to_string(),
                };
                let message = match name.name.as_str() {
                    "new" => "`Channel.new` is a function, not a value".to_string(),
                    other => format!("`Channel` has no function `{other}`"),
                };
                self.diags.push(
                    Diagnostic::new("E0316", name.span, message, "cannot be used here").help(help),
                );
                return error(span);
            }
        };
        let mut given = self.method_args(name, args, &[Type::Int]);
        if !self.check_arg_count(name, given.len(), 1, None) {
            if let (true, Some(diag)) = (given.is_empty(), self.diags.last_mut()) {
                diag.help = Some(
                    "say how many values it can hold before `send` has to wait, as in \
                     `Channel.new(100)`"
                        .to_string(),
                );
            }
            return error(span);
        }
        let Some(ty @ Type::Channel(_)) = want else {
            return self.unknown_type("a Channel", "Channel<Int> = Channel.new(100)", want, span);
        };
        Expr {
            kind: ExprKind::Channel(Box::new(given.remove(0))),
            ty,
            span,
        }
    }

    /// `channel.send(value)` and the others. The Channel carries values of type
    /// `item`.
    pub fn channel_method(
        &mut self,
        channel: Expr,
        item: Type,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Expr {
        let Some(on) = self.known_method(channel.ty, METHODS, name, args) else {
            return error(span);
        };
        let params: &[Type] = match on {
            Method::Send => &[item],
            _ => &[],
        };
        let args = self.method_args(name, args, params);
        if !self.check_arg_count(name, args.len(), params.len(), None) {
            return error(span);
        }
        let ty = match on {
            Method::Receive => self.types.option(item, span, self.diags),
            _ => Type::Unit,
        };
        let base = Box::new(channel);
        Expr {
            kind: ExprKind::Method { on, base, args },
            ty,
            span,
        }
    }

    /// The variable of a loop over a Channel that carries values of type `item`.
    pub fn received(&mut self, names: &[Ident], item: Type) -> Option<LocalId> {
        let (last, others) = names.split_last()?;
        for name in others {
            self.diags.push(
                Diagnostic::new(
                    "E0332",
                    name.span,
                    "a loop over a Channel has one name, for the value",
                    "there is no position or key",
                )
                .help("to count the values, add to a variable in the loop"),
            );
            self.declare(name, Type::Error, Binding::Loop);
        }
        (last.name != "_").then(|| self.declare(last, item, Binding::Received).local)
    }
}
