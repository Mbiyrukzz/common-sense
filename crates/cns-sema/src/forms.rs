//! What each type does in its own way: become JSON or a part of a query, and be read from there.
//! This finds the function behind `to_json` and the like. See `docs/json.md` and
//! `docs/databases.md`.

use std::collections::HashMap;

use cns_syntax::ast::{self, Ident, Mode};
use cns_syntax::{
    Diagnostic, FROM_CELL, FROM_JSON, HIDDEN, Program as Source, ROWS, STD_JSON, STD_LISTS,
    STD_SQL, STD_VECTORS, Span, TO_JSON, TO_SQL,
};

use crate::check::{Checker, Signature, error};
use crate::effects::What;
use crate::hir::*;
use crate::types::Types;

/// Something for which each type has its own function.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Does {
    ToJson,
    FromJson,
    /// Reads a field of an object. Only the compiler writes calls to this.
    Field,
    /// What there is for a field that is missing. Only `std/json` can call this.
    Missing,
    /// Makes a value a part of a query. Only the compiler writes calls to this one and the
    /// others here, and `std/sql` does.
    ToSql,
    /// Reads all rows of an answer.
    Rows,
    /// Reads one value of an answer.
    FromCell,
    /// The same for a field of a struct.
    Column,
}

impl Does {
    /// What the function of a type with this name does, if it is one of these.
    pub fn named(name: &str) -> Option<Does> {
        match name {
            TO_JSON => Some(Does::ToJson),
            FROM_JSON => Some(Does::FromJson),
            TO_SQL => Some(Does::ToSql),
            ROWS => Some(Does::Rows),
            FROM_CELL => Some(Does::FromCell),
            _ => None,
        }
    }

    /// The name of such a function. The other two are the same for all types.
    fn own_name(self) -> Option<&'static str> {
        match self {
            Does::ToJson => Some(TO_JSON),
            Does::FromJson => Some(FROM_JSON),
            Does::ToSql => Some(TO_SQL),
            Does::Rows => Some(ROWS),
            Does::FromCell => Some(FROM_CELL),
            Does::Field | Does::Missing | Does::Column => None,
        }
    }

    /// What a declared type has to say for the compiler to use its function.
    pub fn needs(self) -> Option<Constraint> {
        match self {
            Does::ToJson => Some(Constraint::ToJson),
            Does::FromJson | Does::Field => Some(Constraint::FromJson),
            Does::ToSql | Does::Rows | Does::FromCell | Does::Column => Some(Constraint::Row),
            Does::Missing => None,
        }
    }

    /// The name of that.
    pub fn name(self) -> &'static str {
        match self {
            Does::ToJson => "ToJson",
            Does::FromJson | Does::Field | Does::Missing => "FromJson",
            Does::ToSql | Does::Rows | Does::FromCell | Does::Column => "sql.Row",
        }
    }

    /// True if the type is that of the argument. For the others, it is the one that is wanted.
    fn is_to(self) -> bool {
        matches!(self, Does::ToJson | Does::ToSql)
    }

    fn arg_count(self) -> usize {
        match self {
            Does::Field => 2,
            Does::Column => 4,
            _ => 1,
        }
    }
}

/// Finds these functions.
#[derive(Clone, Copy)]
pub struct Forms<'a, 'p> {
    /// The modules `std/json` and `std/sql`, if the program needs them.
    json: Option<usize>,
    sql: Option<usize>,
    /// The module `std/lists`.
    pub lists: Option<usize>,
    vectors: Option<usize>,
    ids: &'a HashMap<(usize, &'p str), usize>,
    pub members: &'a HashMap<(Type, &'p str), usize>,
}

impl<'a, 'p> Forms<'a, 'p> {
    pub fn new(
        program: &Source,
        ids: &'a HashMap<(usize, &'p str), usize>,
        members: &'a HashMap<(Type, &'p str), usize>,
    ) -> Self {
        Forms {
            json: program.std_module(STD_JSON),
            sql: program.std_module(STD_SQL),
            lists: program.std_module(STD_LISTS),
            vectors: program.std_module(STD_VECTORS),
            ids,
            members,
        }
    }

    /// The function that does what a method of a List with this name does.
    pub fn in_lists(self, name: &str) -> Option<usize> {
        self.ids.get(&(self.lists?, name)).copied()
    }

    /// The function that does this for `ty`, with what its parameters stand for. For a type
    /// that is left open there is none.
    pub fn find(self, does: Does, ty: Type, types: &Types) -> Option<(usize, Vec<Type>)> {
        let is_sql = does.needs() == Some(Constraint::Row);
        let module = if is_sql { self.sql } else { self.json };
        let in_module = |name: &str| self.ids.get(&(module?, name)).copied();
        let inner = types.args(ty).last().copied();
        let is_option = matches!(ty, Type::Enum(id) if types.enums[id].kind == EnumKind::Option);
        match does {
            Does::Field => return Some((in_module("field")?, vec![ty])),
            Does::Column => return Some((in_module("column")?, vec![ty])),
            Does::Missing => {
                return match (ty, inner) {
                    (Type::Param(_), _) => None,
                    (_, Some(inner)) if is_option => {
                        Some((in_module("option_missing")?, vec![inner]))
                    }
                    _ => Some((in_module("other_missing")?, vec![ty])),
                };
            }
            Does::Rows if matches!(ty, Type::Param(_)) => return None,
            Does::Rows if !matches!(ty, Type::Struct(_)) => {
                return Some((in_module("value_rows")?, vec![ty]));
            }
            _ => {}
        }
        if is_sql && Some(ty) == types.query() {
            return Some((in_module("sql_to")?, Vec::new()));
        }
        if let Some(declared) = types.declared_type(ty) {
            let index = *self.members.get(&(declared, does.own_name()?))?;
            return Some((index, types.args(ty).to_vec()));
        }
        let kind = match ty {
            Type::Int => "int",
            Type::Float => "float",
            Type::Float32 => "float32",
            Type::Small(of) => &of.name().to_lowercase(),
            Type::Decimal => "decimal",
            Type::Bool => "bool",
            Type::String => "string",
            Type::Bytes => "bytes",
            Type::Date => "date",
            Type::Time => "time",
            Type::List(_) => "list",
            Type::Map(_) => "map",
            _ if types.is_json(ty) => "json",
            _ if is_option => "option",
            _ => return None,
        };
        let way = if does.is_to() { "to" } else { "from" };
        let func = in_module(&format!("{kind}_{way}"))?;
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
        Does::ToJson => (ty, json),
        _ => (json, types.result(ty, Type::String, func.span, diags)),
    };
    let fits = func.has_self == (does == Does::ToJson)
        && func.params == [(Mode::Read, given)]
        && func.ret == ret
        && func.own.len() == types.own_params(ty).len();
    (!fits).then(|| match does {
        Does::ToJson => format!("fn {TO_JSON}(self) -> Json"),
        _ => format!("fn {FROM_JSON}(json: Json) -> {}", types.name(ret)),
    })
}

impl Checker<'_, '_> {
    /// What a call to this function does, if it is one of those that each type has.
    pub fn converts(&self, name: &Ident) -> Option<Does> {
        if self.lookup(&name.name).is_some() {
            return None;
        }
        let here = Some(self.types.module);
        let (in_json, in_sql) = (here == self.forms.json, here == self.forms.sql);
        match name.name.as_str() {
            "%json.field" => Some(Does::Field),
            "%sql.column" => Some(Does::Column),
            "if_missing" if in_json => Some(Does::Missing),
            "to_sql" if in_sql => Some(Does::ToSql),
            "rows" if in_sql => Some(Does::Rows),
            "from_cell" if in_sql => Some(Does::FromCell),
            name => Does::named(name),
        }
    }

    /// The module and the function that a name means in code that the compiler wrote, such as
    /// `%json.field`.
    pub fn hidden<'n>(&self, name: &'n str) -> Option<(usize, &'n str)> {
        let (module, name) = name.strip_prefix(HIDDEN)?.split_once('.')?;
        let module = match module {
            "json" => self.forms.json,
            "vectors" => self.forms.vectors,
            _ => self.forms.sql,
        };
        Some((module?, name))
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
        let mut values: Vec<Expr> = values.collect();
        if !self.check_arg_count(name, args.len(), does.arg_count(), None) {
            return error(span);
        }
        if args[0].mutable {
            self.not_changed(name, values[0].span, None);
        }
        if does == Does::FromJson {
            let json = self.types.json(span, self.diags);
            let text = values[0].ty == Type::String;
            self.expect_type(&values[0], json, |diag| match text {
                true => diag.help("`.parse_json()` reads a text, and gives a Result"),
                false => diag,
            });
        }
        if values[0].ty == Type::Error || !does.is_to() && want == Some(Type::Error) {
            return error(span);
        }
        let wanted = want.filter(|&want| self.enum_kind(want) == Some(EnumKind::Result));
        let wanted = wanted.and_then(|want| self.payload(want, 0));
        let ty = match (does, wanted) {
            (Does::ToJson | Does::ToSql, _) => Some(values[0].ty),
            (Does::Rows, Some(Type::List(id))) => Some(self.types.lists[id].item),
            _ => wanted,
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
        let at = if does.is_to() { values[0].span } else { span };
        if ty == Type::Error || !self.has_form(ty, does, at) {
            return error(span);
        }
        let ret = match does {
            Does::ToJson => self.types.json(span, self.diags),
            Does::ToSql => self.types.query().unwrap_or(Type::Error),
            Does::Rows => {
                let all = self.types.list(ty, span, self.diags);
                self.types.result(all, Type::String, span, self.diags)
            }
            _ => self.types.result(ty, Type::String, span, self.diags),
        };
        if let (Type::Param(param), Some(own)) = (ty, does.own_name()) {
            let name = own.to_string();
            self.note_use(What::Open { param, name }, span);
        }
        let func = match self.forms.find(does, ty, self.types) {
            Some((index, types)) => self.function_for(index, types, name, span),
            // In generic code it depends on the version which one to call.
            None => 0,
        };
        if let (Does::ToSql, Type::List(id)) = (does, ty) {
            // An empty one cannot show what would be in it, but some databases ask for that.
            let kind = self.cell_kind(self.types.lists[id].item);
            values.push(Expr {
                kind: ExprKind::Int(kind),
                ty: Type::Int,
                span,
            });
        }
        let args = values.into_iter().map(Arg::Value).collect();
        Expr {
            kind: ExprKind::Call(func, args),
            ty: ret,
            span,
        }
    }

    /// The `kind` that values of this type have in a `Cell` of `std/sql`. This is 0 if it is not
    /// known here.
    fn cell_kind(&self, ty: Type) -> i64 {
        match ty {
            Type::Int | Type::Small(_) => 1,
            Type::Float | Type::Float32 => 2,
            Type::Bool => 3,
            Type::Decimal => 4,
            Type::String => 5,
            Type::Date => 6,
            Type::Time => 7,
            Type::Bytes => 10,
            Type::Param(_) => 0,
            _ if self.types.is_json(ty) => 8,
            _ => match (self.enum_kind(ty), self.payload(ty, 0)) {
                (Some(EnumKind::Option), Some(inner)) => self.cell_kind(inner),
                // An enum is there as its name.
                _ => 5,
            },
        }
    }

    /// Reports an error if a type cannot be turned into JSON, or cannot be read from it, or if
    /// it is the same with a database.
    fn has_form(&mut self, ty: Type, does: Does, span: Span) -> bool {
        let needed = match does {
            Does::Missing => return true,
            Does::ToJson => Constraint::ToJson,
            Does::FromJson | Does::Field => Constraint::FromJson,
            Does::Rows => Constraint::Row,
            Does::ToSql | Does::FromCell | Does::Column => Constraint::Column,
        };
        let obstacle = match does {
            Does::ToSql => self.types.query_obstacle(ty),
            _ => self.types.obstacle(ty, needed),
        };
        let Some(obstacle) = obstacle else {
            return true;
        };
        let name = self.types.name(obstacle);
        let is_declared = self.types.declared_type(obstacle).is_some();
        let can_ask = is_declared || matches!(obstacle, Type::Param(_));
        let (code, message, label) = match does {
            Does::ToSql => {
                let message = format!("{name} cannot be a value in a query");
                ("E0355", message, "cannot go to a database".to_string())
            }
            Does::Rows | Does::FromCell | Does::Column => {
                let message = format!("{name} cannot be in a column");
                ("E0355", message, "cannot come from a database".to_string())
            }
            _ if !can_ask => {
                let message = format!("{name} has no form in JSON");
                ("E0352", message, "cannot be in JSON".to_string())
            }
            _ => {
                let message = match does {
                    Does::ToJson => format!("{name} cannot be turned into JSON"),
                    _ => format!("{name} cannot be read from JSON"),
                };
                ("E0352", message, format!("{name} is not `{}`", does.name()))
            }
        };
        // For a field, both functions of its struct can have the same problem.
        let mut before = self.diags.iter();
        if !before.any(|diag| diag.span == span && diag.message == message) {
            let help = match (does, obstacle) {
                // There is no name for what these need.
                (Does::ToSql, Type::Param(_)) => {
                    "not every type allows this; take an `Sql` instead, which can be made from \
                     any value where the type is known: `sql\"${value}\"`"
                        .to_string()
                }
                (Does::FromCell | Does::Column, Type::Param(_)) => {
                    "not every type allows this, so the type of a column has to be known here"
                        .to_string()
                }
                _ => self.types.form_help(obstacle, needed),
            };
            self.diags
                .push(Diagnostic::new(code, span, message, label).help(help));
        }
        false
    }
}
