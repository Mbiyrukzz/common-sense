//! The methods of types that are plain values, which are functions of the VM.

use cns_syntax::Span;
use cns_syntax::ast::{self, Ident};

use crate::check::{Checker, error};
use crate::hir::*;

/// How a function of the VM is used as a method.
#[derive(Clone, Copy)]
struct Usage {
    on: Native,
    /// The types of the arguments, besides the value it is called on.
    params: &'static [Type],
    gives: Gives,
}

#[derive(Clone, Copy)]
enum Gives {
    Value(Type),
    /// An Option with this.
    Maybe(Type),
    /// A List of this.
    Many(Type),
}

const fn method(
    name: &'static str,
    on: Native,
    params: &'static [Type],
    gives: Gives,
) -> (&'static str, Usage) {
    (name, Usage { on, params, gives })
}

use Gives::{Many, Maybe, Value};
use Type::{Bool, Decimal, Float, Int, String as Text};

const TEXT: &[(&str, Usage)] = &[
    method("len", Native::Length, &[], Value(Int)),
    method("contains", Native::Contains, &[Text], Value(Bool)),
    method("starts_with", Native::StartsWith, &[Text], Value(Bool)),
    method("ends_with", Native::EndsWith, &[Text], Value(Bool)),
    method("find", Native::Find, &[Text], Maybe(Int)),
    method("slice", Native::Slice, &[Int, Int], Value(Text)),
    method("split", Native::Split, &[Text], Many(Text)),
    method("chars", Native::Chars, &[], Many(Text)),
    method("trim", Native::Trim, &[], Value(Text)),
    method("to_upper", Native::ToUpper, &[], Value(Text)),
    method("to_lower", Native::ToLower, &[], Value(Text)),
    method("replace", Native::Replace, &[Text, Text], Value(Text)),
    method("parse_int", Native::ParseInt, &[], Maybe(Int)),
    method("parse_float", Native::ParseFloat, &[], Maybe(Float)),
    method("parse_decimal", Native::ParseDecimal, &[], Maybe(Decimal)),
];

const DECIMAL: &[(&str, Usage)] = &[
    method("round", Native::DecimalRound, &[Int], Value(Decimal)),
    method(
        "round_even",
        Native::DecimalRoundEven,
        &[Int],
        Value(Decimal),
    ),
    method(
        "round_down",
        Native::DecimalRoundDown,
        &[Int],
        Value(Decimal),
    ),
];

/// The methods of a type, if it has any that are functions of the VM.
fn methods(ty: Type) -> Option<&'static [(&'static str, Usage)]> {
    match ty {
        Type::String => Some(TEXT),
        Type::Decimal => Some(DECIMAL),
        _ => None,
    }
}

impl Checker<'_, '_> {
    /// `base.name(args)`, if the type of `base` has methods that are functions
    /// of the VM. Gives `base` back otherwise.
    pub fn native_method(
        &mut self,
        base: Expr,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Result<Expr, Expr> {
        let Some(methods) = methods(base.ty) else {
            return Err(base);
        };
        let Some(usage) = self.known_method(base.ty, methods, name, args) else {
            return Ok(error(span));
        };
        let args = self.method_args(name, args, usage.params);
        if !self.check_arg_count(name, args.len(), usage.params.len(), None) {
            return Ok(error(span));
        }
        let ty = match usage.gives {
            Value(ty) => ty,
            Maybe(ty) => self.types.option(ty, span, self.diags),
            Many(ty) => self.types.list(ty, span, self.diags),
        };
        let kind = ExprKind::Method {
            on: Method::Native(usage.on),
            base: Box::new(base),
            args,
        };
        Ok(Expr { kind, ty, span })
    }
}
