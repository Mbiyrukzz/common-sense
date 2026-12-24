//! `to_json` and `from_json`: which function does this for a type. See `docs/json.md`.

use std::collections::HashMap;

use cns_syntax::ast::{self, Ident, Mode};
use cns_syntax::{Diagnostic, FROM_JSON, HIDDEN, Program as Source, STD, STD_JSON, Span, TO_JSON};

use crate::check::{Checker, Signature, error};
use crate::effects::What;
use crate::hir::*;
use crate::types::Types;

/// Something for which each type has its own function.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Does {
    To,
    From,
    /// Reads a field of an object. Only the compiler writes calls to this.
    Field,
    /// What there is for a field that is missing. Only `std/json` can call this.
    Missing,
}

impl Does {
    /// What the function of a type with this name does, if it is about JSON.
    pub fn named(name: &str) -> Option<Does> {
        match name {
            TO_JSON => Some(Does::To),
            FROM_JSON => Some(Does::From),
            _ => None,
        }
    }

    /// What a type has to have for this.
    pub fn needs(self) -> Option<Constraint> {
        match self {
            Does::To => Some(Constraint::ToJson),
            Does::From | Does::Field => Some(Constraint::FromJson),
            Does::Missing => None,
        }
    }

    /// The name of that.
    pub fn name(self) -> &'static str {
        match self {
            Does::To => "ToJson",
            _ => "FromJson",
        }
    }
}

/// Finds the functions for JSON.
#[derive(Clone, Copy)]
pub struct Json<'a, 'p> {
    /// The module `std/json`, if the program needs it.
    module: Option<usize>,
    ids: &'a HashMap<(usize, &'p str), usize>,
    pub members: &'a HashMap<(Type, &'p str), usize>,
}

impl<'a, 'p> Json<'a, 'p> {
    pub fn new(
        program: &Source,
        ids: &'a HashMap<(usize, &'p str), usize>,
        members: &'a HashMap<(Type, &'p str), usize>,
    ) -> Self {
        let mut modules = program.modules.iter();
        let module = modules.position(|m| m.package == STD && m.path == STD_JSON);
        Json {
            module,
            ids,
            members,
        }
    }

    /// The function that does this for `ty`, with what its parameters stand for. For a type
    /// that is left open there is none.
    pub fn find(self, does: Does, ty: Type, types: &Types) -> Option<(usize, Vec<Type>)> {
        let in_module = |name: &str| self.ids.get(&(self.module?, name)).copied();
        let inner = types.args(ty).last().copied();
        let is_option = matches!(ty, Type::Enum(id) if types.enums[id].kind == EnumKind::Option);
        match does {
            Does::Field => return Some((in_module("field")?, vec![ty])),
            Does::Missing => {
                return match (ty, inner) {
                    (Type::Param(_), _) => None,
                    (_, Some(inner)) if is_option => {
                        Some((in_module("option_missing")?, vec![inner]))
                    }
                    _ => Some((in_module("other_missing")?, vec![ty])),
                };
            }
            Does::To | Does::From => {}
        }
        let own = if does == Does::To { TO_JSON } else { FROM_JSON };
        if let Some(declared) = types.declared_type(ty) {
            let index = *self.members.get(&(declared, own))?;
            return Some((index, types.args(ty).to_vec()));
        }
        let (to, from) = match ty {
            Type::Int => ("int_to", "int_from"),
            Type::Float => ("float_to", "float_from"),
            Type::Decimal => ("decimal_to", "decimal_from"),
            Type::Bool => ("bool_to", "bool_from"),
            Type::String => ("string_to", "string_from"),
            Type::Date => ("date_to", "date_from"),
            Type::Time => ("time_to", "time_from"),
            Type::List(_) => ("list_to", "list_from"),
            Type::Map(_) => ("map_to", "map_from"),
            _ if types.is_json(ty) => ("json_to", "json_from"),
            _ if is_option => ("option_to", "option_from"),
            _ => return None,
        };
        let func = in_module(if does == Does::To { to } else { from })?;
        Some((func, inner.into_iter().collect()))
    }
}

/// How a type that asks for it has to declare one of these functions, if this is not how it did.
pub fn wrong_form(
    does: Does,
    ty: Type,
    func: &Signature,
    types: &mut Types,
    diags: &mut Vec<Diagnostic>,
) -> Option<String> {
    let json = types.json(func.span, diags);
    let (given, ret) = match does {
        Does::To => (ty, json),
        _ => (json, types.result(ty, Type::String, func.span, diags)),
    };
    let fits = func.has_self == (does == Does::To)
        && func.params == [(Mode::Read, given)]
        && func.ret == ret
        && func.own.len() == types.own_params(ty).len();
    (!fits).then(|| match does {
        Does::To => format!("fn {TO_JSON}(self) -> Json"),
        _ => format!("fn {FROM_JSON}(json: Json) -> {}", types.name(ret)),
    })
}

impl Checker<'_, '_> {
    /// What a call to this function does, if it is one of those for JSON.
    pub fn converts(&self, name: &Ident) -> Option<Does> {
        if self.lookup(&name.name).is_some() {
            return None;
        }
        let in_json = || Some(self.types.module) == self.json.module;
        match name.name.as_str() {
            "if_missing" if in_json() => Some(Does::Missing),
            "%field" => Some(Does::Field),
            name => Does::named(name),
        }
    }

    /// The function in `std/json` that this name means in code that the compiler wrote.
    pub fn hidden<'n>(&self, name: &'n str) -> Option<(usize, &'n str)> {
        Some((self.json.module?, name.strip_prefix(HIDDEN)?))
    }

    /// Calls the function that does this for the type of the value, or for the type that is
    /// wanted.
    pub fn convert(
        &mut self,
        does: Does,
        name: &Ident,
        args: &[ast::Arg],
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let values = args.iter().map(|arg| self.value(&arg.expr, None));
        let values: Vec<Expr> = values.collect();
        let count = if does == Does::Field { 2 } else { 1 };
        if !self.check_arg_count(name, args.len(), count, None) {
            return error(span);
        }
        if args[0].mutable {
            self.not_changed(name, values[0].span, None);
        }
        let json = self.types.json(span, self.diags);
        if does == Does::From {
            let text = values[0].ty == Type::String;
            self.expect_type(&values[0], json, |diag| match text {
                true => diag.help("`.parse_json()` reads a text, and gives a Result"),
                false => diag,
            });
        }
        if values[0].ty == Type::Error || does != Does::To && want == Some(Type::Error) {
            return error(span);
        }
        let wanted = want.filter(|&want| self.enum_kind(want) == Some(EnumKind::Result));
        let ty = match does {
            Does::To => Some(values[0].ty),
            _ => wanted.and_then(|want| self.payload(want, 0)),
        };
        let Some(ty) = ty else {
            let message = format!("what `{}` should make is not known here", name.name);
            self.diags.push(
                Diagnostic::new("E0323", span, message, "could be several types").help(
                    "write the type, as in `let order: Order = from_json(json)?`, or call it on \
                     the type: `Order.from_json(json)`",
                ),
            );
            return error(span);
        };
        let at = if does == Does::To {
            values[0].span
        } else {
            span
        };
        if ty == Type::Error || !self.has_form(ty, does, at) {
            return error(span);
        }
        let ret = match does {
            Does::To => json,
            _ => self.types.result(ty, Type::String, span, self.diags),
        };
        if let (Type::Param(param), Does::To | Does::From) = (ty, does) {
            let name = name.name.clone();
            self.note_use(What::Open { param, name }, span);
        }
        let func = match self.json.find(does, ty, self.types) {
            Some((index, types)) => self.function_for(index, types, name, span),
            // In generic code it depends on the version which one to call.
            None => 0,
        };
        let args = values.into_iter().map(Arg::Value).collect();
        Expr {
            kind: ExprKind::Call(func, args),
            ty: ret,
            span,
        }
    }

    /// Reports an error if a type cannot be turned into JSON, or cannot be read from it.
    fn has_form(&mut self, ty: Type, does: Does, span: Span) -> bool {
        let Some(needed) = does.needs() else {
            return true;
        };
        let Some(obstacle) = self.types.obstacle(ty, needed) else {
            return true;
        };
        let name = self.types.name(obstacle);
        let message = match does {
            Does::To => format!("{name} cannot be turned into JSON"),
            _ => format!("{name} cannot be read from JSON"),
        };
        let is_open = matches!(obstacle, Type::Param(_));
        let (message, label) = match is_open || self.types.declared_type(obstacle).is_some() {
            true => (message, format!("{name} is not `{}`", does.name())),
            false => {
                let message = format!("{name} has no form in JSON");
                (message, "cannot be in JSON".to_string())
            }
        };
        // For a field, both functions of its struct can have the same problem.
        let mut before = self.diags.iter();
        if !before.any(|diag| diag.span == span && diag.message == message) {
            let help = self.types.json_help(obstacle, needed);
            self.diags
                .push(Diagnostic::new("E0352", span, message, label).help(help));
        }
        false
    }
}
