//! Making enums, looking inside them with `match`, and `?`.

use std::collections::HashMap;

use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, Span};

use crate::check::{BUILTIN_VARIANTS, Checker, Named, always_leaves, error};
use crate::hir::*;
use crate::names::closest;
use crate::types::Found;

impl Checker<'_, '_> {
    pub fn enum_kind(&self, ty: Type) -> Option<EnumKind> {
        match ty {
            Type::Enum(id) => Some(self.types.enums[id].kind),
            _ => None,
        }
    }

    /// The first value of a variant, by position.
    pub fn payload(&self, ty: Type, variant: usize) -> Option<Type> {
        match ty {
            Type::Enum(id) => self.types.enums[id].variants[variant]
                .payload
                .first()
                .copied(),
            _ => None,
        }
    }

    /// Suggests how to get from a plain value to an Option or Result, or back.
    pub fn wrapping_help(&self, expr: &Expr, want: Type) -> Option<String> {
        if self.payload(want, 0) == Some(expr.ty) {
            return match self.enum_kind(want)? {
                EnumKind::Option => Some("wrap it: `Some(...)`".to_string()),
                EnumKind::Result => Some("wrap it: `Ok(...)`".to_string()),
                EnumKind::Declared | EnumKind::Json | EnumKind::FileError => None,
            };
        }
        if let (true, Type::Enum(id)) = (self.types.is_json(want), want) {
            let mut variants = self.types.enums[id].variants.iter();
            if let Some(variant) = variants.find(|variant| variant.payload == [expr.ty]) {
                return Some(format!("wrap it: `Json.{}(...)`", variant.name));
            }
            if expr.ty == Type::Int {
                return Some("wrap it: `Json.Number(to_decimal(...))`".to_string());
            }
        }
        let builtin = self.enum_kind(expr.ty)? != EnumKind::Declared;
        (builtin && self.payload(expr.ty, 0) == Some(want))
            .then(|| "get the value out with `match` or `?`".to_string())
    }

    fn variant_index(&mut self, id: EnumId, name: &Ident) -> Option<usize> {
        let found = &self.types.enums[id];
        let index = found.variants.iter().position(|v| v.name == name.name);
        if index.is_none() {
            let names = || found.variants.iter().map(|v| v.name.as_str());
            let help = match closest(&name.name, names()) {
                Some(similar) => format!("did you mean `{similar}`?"),
                None => format!("its variants: {}", names().collect::<Vec<_>>().join(", ")),
            };
            self.diags.push(
                Diagnostic::new(
                    "E0316",
                    name.span,
                    format!(
                        "{} has no variant `{}`",
                        self.types.name(Type::Enum(id)),
                        name.name
                    ),
                    "unknown variant",
                )
                .help(help),
            );
        }
        index
    }

    /// `Enum.Variant` or `Enum.Variant(values)`.
    pub fn variant(
        &mut self,
        id: EnumId,
        name: &Ident,
        args: &[ast::Arg],
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let index = self.variant_index(id, name);
        let payload = index.map_or(Vec::new(), |i| {
            self.types.enums[id].variants[i].payload.clone()
        });
        let declared = Type::Enum(id);
        let mut found = Found::new(self.types.own_params(declared));
        if let Some(want) = want {
            self.types.learn(declared, want, &mut found);
        }
        let places = payload.iter().copied().map(Some);
        let places = places.chain(std::iter::repeat(None));
        let values: Vec<_> = args.iter().map(|arg| &arg.expr).zip(places).collect();
        let before = self.diags.len();
        let values = self.infer(&values, None, &mut found);
        let values = values.into_iter().enumerate().map(|(i, value)| {
            if args[i].mutable {
                self.not_changed(name, value.span, None);
            }
            let value = self.consume(value);
            if let Some(&ty) = payload.get(i) {
                let want = self.types.replace(ty, &found, value.span, self.diags);
                self.expect_type(&value, want, |d| d);
            }
            value
        });
        let values: Vec<Expr> = values.collect();
        let Some(index) = index else {
            return error(span);
        };
        if values.len() != payload.len() {
            self.wrong_count(name, payload.len(), values.len());
        }
        let failed = values.iter().any(|value| value.ty == Type::Error);
        let reported = failed || self.diags.len() > before;
        let what = format!("{}.{}", self.types.base_name(declared), name.name);
        let ty = self.complete(declared, &found, &what, reported, span);
        Expr {
            kind: ExprKind::Variant(index, values),
            ty,
            span,
        }
    }

    fn variant_values(&mut self, name: &Ident, args: &[ast::Arg], payload: &[Type]) -> Vec<Expr> {
        let mut values = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let want = payload.get(i).copied();
            let value = self.value(&arg.expr, want);
            if arg.mutable {
                self.not_changed(name, value.span, None);
            }
            let value = self.consume(value);
            if let Some(want) = want {
                self.expect_type(&value, want, |d| d);
            }
            values.push(value);
        }
        values
    }

    fn wrong_count(&mut self, name: &Ident, wanted: usize, given: usize) {
        let plural = if wanted == 1 { "" } else { "s" };
        let help = match wanted {
            0 => format!("write only `{}`", name.name),
            _ => format!("write `{}({})`", name.name, vec!["_"; wanted].join(", "))
                .replace("(_", "(...")
                .replace(", _", ", ..."),
        };
        self.diags.push(
            Diagnostic::new(
                "E0324",
                name.span,
                format!(
                    "`{}` comes with {wanted} value{plural}, not {given}",
                    name.name
                ),
                "wrong number of values",
            )
            .help(help),
        );
    }

    pub fn is_builtin_variant(&self, name: &Ident) -> bool {
        BUILTIN_VARIANTS.contains(&name.name.as_str()) && self.lookup(&name.name).is_none()
    }

    /// `Some(value)`, `None`, `Ok(value)` or `Err(error)`. Except for `Some`,
    /// the value alone does not give the whole type, so `want` has to.
    pub fn builtin_variant(
        &mut self,
        name: &Ident,
        args: &[ast::Arg],
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let (kind, index) = match name.name.as_str() {
            "Some" => (EnumKind::Option, 0),
            "None" => (EnumKind::Option, 1),
            "Ok" => (EnumKind::Result, 0),
            _ => (EnumKind::Result, 1),
        };
        let wanted = want.filter(|&ty| self.enum_kind(ty) == Some(kind));
        let payload = wanted.and_then(|ty| self.payload(ty, index));
        let payload: Vec<Type> = payload.into_iter().collect();
        let values = self.variant_values(name, args, &payload);

        let takes = usize::from(name.name != "None");
        if values.len() != takes {
            self.wrong_count(name, takes, values.len());
            return error(span);
        }
        let ty = match (wanted, want) {
            (Some(ty), _) => ty,
            (None, _) if name.name == "Some" => self.types.option(values[0].ty, span, self.diags),
            (None, Some(Type::Error)) => return error(span),
            (None, Some(other)) => {
                let other = self.types.name(other);
                self.diags.push(Diagnostic::new(
                    "E0310",
                    span,
                    format!("expected {other}, found `{}`", name.name),
                    format!("a different type than {other}"),
                ));
                return error(span);
            }
            (None, None) => {
                let example = match kind {
                    EnumKind::Option => "Option<Int>",
                    _ => "Result<Int, String>",
                };
                self.diags.push(
                    Diagnostic::new(
                        "E0323",
                        span,
                        format!("the full type of `{}` is not known here", name.name),
                        "could be several types",
                    )
                    .help(format!(
                        "write the type, as in `let value: {example} = ...`"
                    )),
                );
                return error(span);
            }
        };
        if ty == Type::Error {
            return error(span);
        }
        Expr {
            kind: ExprKind::Variant(index, values),
            ty,
            span,
        }
    }

    /// `inner?`
    pub fn try_expr(&mut self, inner: &ast::Expr, want: Option<Type>, span: Span) -> Expr {
        // What is wanted here is in an Option or a Result there, of the kind that can be passed
        // on from this function. If it can pass on nothing, that is reported below.
        let passed = match self.enum_kind(self.ret) {
            Some(EnumKind::Option) => None,
            Some(EnumKind::Result) => self.payload(self.ret, 1),
            _ => Some(Type::String),
        };
        let want = want.map(|want| match passed {
            Some(error) => self.types.result(want, error, span, self.diags),
            None => self.types.option(want, span, self.diags),
        });
        let inner = self.value(inner, want);
        if inner.ty == Type::Error {
            return error(span);
        }
        let name = self.types.name(inner.ty);
        let kind = self.enum_kind(inner.ty);
        let Some(kind @ (EnumKind::Option | EnumKind::Result)) = kind else {
            let mut diag = Diagnostic::new(
                "E0325",
                inner.span,
                "`?` only works on Option and Result",
                format!("this is {name}"),
            );
            if self.task_result(inner.ty).is_some() {
                diag = diag.help("get the result first, with `.wait()`");
            }
            self.diags.push(diag);
            return error(span);
        };
        let ty = self.payload(inner.ty, 0).unwrap_or(Type::Error);
        if self.is_test {
            let why = self.failure(self.payload(inner.ty, 1), span);
            let inner = if inner.is_borrowed() {
                inner
            } else {
                self.consume(inner)
            };
            let kind = ExprKind::TryInTest {
                value: Box::new(inner),
                why: Box::new(why),
            };
            return Expr { kind, ty, span };
        }
        let is_same_kind = self.enum_kind(self.ret) == Some(kind);
        let fits = self.ret == Type::Error
            || is_same_kind && self.payload(self.ret, 1) == self.payload(inner.ty, 1);
        // If it does not fit by itself, the function's own error can have a place for it.
        let into = match (fits, self.payload(inner.ty, 1)) {
            (false, Some(error)) if is_same_kind => self.variant_from(error),
            _ => None,
        };
        if !fits && into.is_none() {
            let (failure, needed) = match self.payload(inner.ty, 1) {
                Some(ty) => {
                    let ty = self.types.name(ty);
                    (format!("a {ty} error"), format!("Result<..., {ty}>"))
                }
                None => ("None".to_string(), "Option<...>".to_string()),
            };
            let place = match self.payload(inner.ty, 1) {
                Some(error) if is_same_kind => self.place_for(error),
                _ => None,
            };
            let help = match place {
                Some(place) => format!("handle it with `match`, or {place}"),
                None => format!("handle it with `match`, or make the function return `{needed}`"),
            };
            self.diags.push(
                Diagnostic::new(
                    "E0325",
                    span,
                    format!("`?` cannot pass {failure} on from here"),
                    format!("this function returns {}", self.types.name(self.ret)),
                )
                .help(help),
            );
        }
        if let Some(error) = self.payload(inner.ty, 1) {
            self.check_returned(error, span);
        }
        // Getting to an element that way does not take it out of its list, unless
        // that would pass on an error from it.
        let passes = self.payload(inner.ty, 1);
        let looks = inner.is_borrowed() && !passes.is_some_and(|ty| self.types.moves(ty));
        let inner = if looks { inner } else { self.consume(inner) };
        Expr {
            kind: ExprKind::Try(Box::new(inner), into),
            ty,
            span,
        }
    }

    /// The variants of the error that the current function returns, if it is an enum.
    fn variants_of_error(&self) -> &[Variant] {
        match self.payload(self.ret, 1) {
            Some(Type::Enum(id)) => &self.types.enums[id].variants,
            _ => &[],
        }
    }

    /// The variant with `from` for such an error. There is only one.
    fn variant_from(&self, error: Type) -> Option<usize> {
        let mut variants = self.variants_of_error().iter();
        variants.position(|variant| variant.from && variant.payload == [error])
    }

    /// How the error of the current function could get a place for this one.
    fn place_for(&self, error: Type) -> Option<String> {
        let own = self.payload(self.ret, 1)?;
        if !self.types.is_declared_here(own) || self.types.is_open(error) {
            return None;
        }
        let (own, error) = (self.types.name(own), self.types.name(error));
        let variants = self.variants_of_error().iter();
        let holds = |variant: &&Variant| match &variant.payload[..] {
            [only] => self.types.name(*only) == error,
            _ => false,
        };
        let holding: Vec<&str> = variants.filter(holds).map(|v| v.name.as_str()).collect();
        Some(match holding[..] {
            [] => format!("give `{own}` a variant for it, such as `Other(from {error})`"),
            [name] => format!("write `{name}(from {error})` in `{own}`"),
            _ => format!("write `from` in front of `{error}` in one variant of `{own}`"),
        })
    }

    /// What `?` in a test says about the value that is not there. Without an error, it is None.
    fn failure(&mut self, error: Option<Type>, span: Span) -> Expr {
        let text = |text: &str| Expr {
            kind: ExprKind::Str(text.to_string()),
            ty: Type::String,
            span,
        };
        let Some(ty) = error else {
            return text("None");
        };
        let error = Expr {
            kind: ExprKind::Failure,
            ty,
            span,
        };
        let shown = if self.types.allows(ty, Constraint::Text) {
            self.printable(error)
        } else if self.enum_kind(ty).is_some() {
            // Whoever reads this wants at least to know which one it is.
            self.variant_name(error)
        } else {
            text(&self.types.name(ty))
        };
        let parts = vec![text("an error: "), shown];
        Expr {
            kind: ExprKind::Format(parts),
            ty: Type::String,
            span,
        }
    }

    /// The name of the variant that an enum has.
    fn variant_name(&mut self, value: Expr) -> Expr {
        let Type::Enum(id) = value.ty else {
            unreachable!("only enums have variants");
        };
        let span = value.span;
        let name = Ident {
            name: "error".to_string(),
            span,
        };
        let local = self.new_local(&name, value.ty, Binding::Item);
        self.used.insert(local);
        let variants = self.types.enums[id].variants.iter().enumerate();
        let arms = variants.map(|(index, variant)| Arm {
            variant: Some(index),
            copies: Vec::new(),
            aliases: Vec::new(),
            body: ArmBody::Value(Expr {
                kind: ExprKind::Str(variant.name.clone()),
                ty: Type::String,
                span,
            }),
        });
        let found = Match {
            place: Place {
                local,
                path: Vec::new(),
                alias: None,
            },
            arms: arms.collect(),
            init: Some(value),
        };
        Expr {
            kind: ExprKind::Match(Box::new(found)),
            ty: Type::String,
            span,
        }
    }

    /// Checks a `match`. As a statement its arms are run for what they do;
    /// otherwise each arm has to produce a value or leave.
    pub fn match_expr(
        &mut self,
        value: &ast::Expr,
        arms: &[ast::Arm],
        want: Option<Type>,
        statement: bool,
        span: Span,
    ) -> Expr {
        let value = self.value(value, None);
        let matched = match value.ty {
            Type::Enum(id) => Some(id),
            Type::Error => None,
            _ => {
                let name = self.types.name(value.ty);
                let help = match self.task_result(value.ty) {
                    Some(_) => "get the result first, with `.wait()`",
                    None => "use `if` to compare values",
                };
                self.diags.push(
                    Diagnostic::new(
                        "E0327",
                        value.span,
                        "`match` only works on enums",
                        format!("this is {name}"),
                    )
                    .help(help),
                );
                None
            }
        };
        let (place, init) = match value.kind {
            ExprKind::Place(place) => (place, None),
            _ => {
                let name = Ident {
                    name: "value".to_string(),
                    span: value.span,
                };
                let binding = match value.is_borrowed() {
                    true => Binding::Item,
                    false => Binding::Let,
                };
                let local = self.new_local(&name, value.ty, binding);
                self.used.insert(local);
                let place = Place {
                    local,
                    path: Vec::new(),
                    alias: None,
                };
                (place, Some(value))
            }
        };

        let count = matched.map_or(0, |id| self.types.enums[id].variants.len());
        let mut handled: Vec<Option<Span>> = vec![None; count];
        let mut handled_rest: Option<Span> = None;
        let mut result = want.filter(|&ty| ty != Type::Error);
        let mut checked = Vec::new();
        for arm in arms {
            let name = &arm.pattern.name;
            let rest = name.name == "_";
            let variant = match matched {
                Some(id) if !rest => self.variant_index(id, name),
                _ => None,
            };
            let earlier = handled_rest.or(match variant {
                Some(index) => handled[index],
                // `_` is of no use once every variant is handled.
                None if rest && handled.iter().all(Option::is_some) => {
                    handled.last().copied().flatten()
                }
                None => None,
            });
            if let Some(earlier) = earlier {
                self.diags.push(
                    Diagnostic::new(
                        "E0328",
                        name.span,
                        "this case is never reached",
                        "already handled",
                    )
                    .note(earlier, "by this one"),
                );
            }
            if rest {
                handled_rest = Some(name.span);
            } else if let Some(index) = variant {
                handled[index] = Some(name.span);
            }

            self.scopes.push(HashMap::new());
            let (copies, aliases) = self.bind(&arm.pattern, matched.zip(variant), &place);
            let body = match &arm.body {
                ast::ArmBody::Value(value) if statement => {
                    let kind = StmtKind::Expr(self.statement_expr(value));
                    let span = value.span;
                    ArmBody::Block(vec![Stmt { kind, span }])
                }
                ast::ArmBody::Value(value) => {
                    let value = self.value(value, result);
                    let value = self.consume(value);
                    match result {
                        Some(ty) => self.expect_type(&value, ty, |d| d),
                        None => result = Some(value.ty).filter(|&ty| ty != Type::Error),
                    }
                    ArmBody::Value(value)
                }
                ast::ArmBody::Block(block) => {
                    let body = self.block(block);
                    if !statement && !always_leaves(&body) {
                        self.diags.push(
                            Diagnostic::new(
                                "E0329",
                                block.span,
                                "this block does not produce a value",
                                "a value is needed here",
                            )
                            .help("write the value without braces, or end the block with `return`"),
                        );
                    }
                    ArmBody::Block(body)
                }
            };
            self.scopes.pop();
            checked.push(Arm {
                variant,
                copies,
                aliases,
                body,
            });
        }

        if let (Some(id), None) = (matched, handled_rest) {
            let variants = self.types.enums[id].variants.iter().zip(&handled);
            let missing: Vec<String> = variants
                .filter(|(_, handled)| handled.is_none())
                .map(|(variant, _)| format!("`{}`", variant.name))
                .collect();
            if !missing.is_empty() {
                let end = span.start + "match".len() as u32;
                self.diags.push(
                    Diagnostic::new(
                        "E0330",
                        Span { end, ..span },
                        format!("{} is not handled", missing.join(", ")),
                        "every variant needs a case",
                    )
                    .help("add the missing cases, or `_ => ...` for all others"),
                );
            }
        }

        let ty = match result {
            _ if statement => Type::Unit,
            Some(ty) => ty,
            None => {
                let all_leave = |arm: &Arm| matches!(arm.body, ArmBody::Block(_));
                if checked.iter().all(all_leave) {
                    self.diags.push(Diagnostic::new(
                        "E0329",
                        span,
                        "this `match` never produces a value",
                        "a value is needed here",
                    ));
                }
                Type::Error
            }
        };
        let found = Match {
            place,
            init,
            arms: checked,
        };
        Expr {
            kind: ExprKind::Match(Box::new(found)),
            ty,
            span,
        }
    }

    /// Names the values of a variant. Those that would be moved stay where they
    /// are and get an alias, so that only looking at them takes nothing away.
    fn bind(
        &mut self,
        pattern: &ast::Pattern,
        variant: Option<(EnumId, usize)>,
        place: &Place,
    ) -> (Vec<(LocalId, Place)>, Vec<AliasId>) {
        let payload = variant.map(|(id, i)| self.types.enums[id].variants[i].payload.clone());
        let count = pattern.bindings.len();
        let wanted = match &payload {
            Some(payload) => payload.len(),
            None if pattern.name.name == "_" => 0,
            None => count,
        };
        if count != wanted {
            self.wrong_count(&pattern.name, wanted, count);
        }
        let mut copies = Vec::new();
        let mut aliases = Vec::new();
        for (index, name) in pattern.bindings.iter().enumerate() {
            let ty = payload.as_ref().and_then(|p| p.get(index).copied());
            let (Some(ty), Some((_, variant))) = (ty, variant) else {
                // An error was reported; keep the name known all the same.
                self.declare(name, Type::Error, Binding::Let);
                continue;
            };
            if name.name == "_" {
                continue;
            }
            let mut part = place.clone();
            part.path.push(Step::Payload { variant, index });
            if self.types.moves(ty) {
                let id = self.aliases.len();
                part.alias = Some(id);
                self.aliases.push(Alias {
                    name: name.name.clone(),
                    ty,
                    place: part,
                    span: name.span,
                });
                self.add_name(name, Named::Alias(id));
                aliases.push(id);
            } else {
                let variable = self.declare(name, ty, Binding::Let);
                copies.push((variable.local, part));
            }
        }
        (copies, aliases)
    }
}
