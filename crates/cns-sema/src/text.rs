//! The methods of String.

use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, Span};

use crate::check::{Checker, error};
use crate::hir::*;

const METHODS: &[(&str, TextMethod)] = &[
    ("len", TextMethod::Len),
    ("contains", TextMethod::Contains),
    ("starts_with", TextMethod::StartsWith),
    ("ends_with", TextMethod::EndsWith),
    ("find", TextMethod::Find),
    ("slice", TextMethod::Slice),
    ("split", TextMethod::Split),
    ("chars", TextMethod::Chars),
    ("trim", TextMethod::Trim),
    ("to_upper", TextMethod::ToUpper),
    ("to_lower", TextMethod::ToLower),
    ("replace", TextMethod::Replace),
    ("parse_int", TextMethod::ParseInt),
    ("parse_float", TextMethod::ParseFloat),
];

impl Checker<'_, '_> {
    /// `base.name(args)`, where `base` is a String.
    pub fn text_method(&mut self, base: Expr, name: &Ident, args: &[ast::Arg], span: Span) -> Expr {
        use TextMethod::*;
        let Some(on) = self.known_method(base.ty, METHODS, name, args) else {
            return error(span);
        };
        let params: &[Type] = match on {
            Len | Chars | Trim | ToUpper | ToLower | ParseInt | ParseFloat => &[],
            Contains | StartsWith | EndsWith | Find | Split | Join => &[Type::String],
            Slice => &[Type::Int, Type::Int],
            Replace => &[Type::String, Type::String],
        };
        let args = self.method_args(name, args, params);
        if !self.check_arg_count(name, args.len(), params.len(), None) {
            return error(span);
        }
        let ty = match on {
            Len => Type::Int,
            Contains | StartsWith | EndsWith => Type::Bool,
            Slice | Trim | ToUpper | ToLower | Replace | Join => Type::String,
            Find | ParseInt => self.types.option(Type::Int, span, self.diags),
            ParseFloat => self.types.option(Type::Float, span, self.diags),
            Split | Chars => self.types.list(Type::String, span, self.diags),
        };
        Expr {
            kind: ExprKind::Method {
                on: Method::Text(on),
                base: Box::new(base),
                args,
            },
            ty,
            span,
        }
    }

    /// Checks that the elements of a List can do what one of its methods needs.
    pub fn check_items(&mut self, on: Method, item: Type, name: &Ident) {
        let (fits, message, help) = match on {
            Method::Sort => (
                self.types.allows(item, Constraint::Sortable),
                format!("a List of {} has no order", self.types.name(item)),
                "`sort` works on Int, Float and String",
            ),
            Method::Text(TextMethod::Join) => (
                matches!(item, Type::String | Type::Error),
                format!("a List of {} cannot be joined", self.types.name(item)),
                "`join` works on a List of String; add the text form of each element to one",
            ),
            _ => return,
        };
        if fits {
            return;
        }
        let known = self.types.constraint_help(item, Constraint::Sortable);
        let known = known.filter(|_| on == Method::Sort);
        self.diags.push(
            Diagnostic::new("E0345", name.span, message, "not for these elements")
                .help(known.unwrap_or(help.to_string())),
        );
    }
}
