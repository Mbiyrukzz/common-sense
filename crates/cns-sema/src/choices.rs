//! Choosing how to go on: `match`, `if let`, and an `if` that gives a value.

use std::collections::HashMap;

use cns_syntax::ast::{self, Cond, Ident, Pattern};
use cns_syntax::{Diagnostic, Span, only_the_variant};

use crate::check::{Checker, Named, always_leaves};
use crate::hir::*;

/// What the arms of a `match` or the sides of an `if` are for.
struct Gives {
    /// They are only run for what they do. Otherwise each one has to produce a value or leave.
    nothing: bool,
    /// The type of the value, once that is known.
    ty: Option<Type>,
}

impl Gives {
    fn new(want: Option<Type>, nothing: bool) -> Self {
        Gives {
            nothing,
            ty: want.filter(|&ty| ty != Type::Error),
        }
    }

    fn result(&self) -> Type {
        match self.nothing {
            true => Type::Unit,
            false => self.ty.unwrap_or(Type::Error),
        }
    }
}

type Arms<'a> = &'a [(Cond, ast::Block)];

impl Checker<'_, '_> {
    /// Checks a `match`, which gives no value if it is a `statement`.
    pub fn match_expr(
        &mut self,
        value: &ast::Expr,
        arms: &[ast::Arm],
        want: Option<Type>,
        statement: bool,
        span: Span,
    ) -> Expr {
        let value = self.value(value, None);
        let known = [Type::Bool, Type::String, Type::Error];
        let is_known = known.contains(&value.ty) || is_number(value.ty);
        if !is_known && !matches!(value.ty, Type::Enum(_)) {
            let message = "`match` only works on enums, Int, String and Bool";
            self.cannot_match(&value, message, "use `if` to compare values");
        }
        let ty = value.ty;
        let (place, init) = self.place_of(value);

        let mut handled: Vec<(Fits, Span)> = Vec::new();
        let mut gives = Gives::new(want, statement);
        let mut checked = Vec::new();
        for arm in arms {
            let at = arm.pattern.span();
            let fits = self.fits(&arm.pattern, ty);
            let is_all = |fits: &Fits| *fits == Fits::All;
            let mut earlier = handled.iter();
            let earlier = earlier.find(|(known, _)| is_all(known) || Some(known) == fits.as_ref());
            // `_` is of no use once everything is handled.
            let last = handled.last().filter(|_| {
                let is_rest = fits.as_ref().is_some_and(is_all);
                is_rest && self.missing(ty, &handled).is_some_and(|all| all.is_empty())
            });
            if let Some(&(_, earlier)) = earlier.or(last) {
                self.diags.push(
                    Diagnostic::new("E0328", at, "this case is never reached", "already handled")
                        .note(earlier, "by this one"),
                );
            }
            handled.extend(fits.clone().map(|fits| (fits, at)));
            checked.push(
                self.arm(&arm.pattern, fits, ty, &place, |all| match &arm.body {
                    ast::ArmBody::Value(value) => all.given(value, &mut gives),
                    ast::ArmBody::Block(block) => {
                        let help = "write the value without braces, or end the block with `return`";
                        all.block_in(block, &gives, help)
                    }
                }),
            );
        }

        let is_done = handled.iter().any(|(fits, _)| *fits == Fits::All);
        let missing = self.missing(ty, &handled).filter(|_| !is_done);
        let (message, label, help) = match missing {
            Some(missing) if missing.is_empty() => (String::new(), "", ""),
            Some(missing) => (
                format!("{} is not handled", missing.join(", ")),
                match ty {
                    Type::Bool => "both need a case",
                    _ => "every variant needs a case",
                },
                "add the missing cases, or `_ => ...` for all others",
            ),
            None if (ty == Type::String || is_number(ty)) && !is_done => (
                format!("not every {} is handled", self.types.name(ty)),
                "there are always others",
                "add `_ => ...` for all others",
            ),
            None => (String::new(), "", ""),
        };
        if !message.is_empty() {
            let end = span.start + "match".len() as u32;
            let at = Span { end, ..span };
            self.diags
                .push(Diagnostic::new("E0330", at, message, label).help(help));
        }

        let all_leave = |arm: &Arm| matches!(arm.body, ArmBody::Block(_));
        if gives.ty.is_none() && !statement && checked.iter().all(all_leave) {
            self.gives_nothing("this `match` never produces a value", span);
        }
        let found = Match {
            place,
            init,
            arms: checked,
        };
        Expr {
            kind: ExprKind::Match(Box::new(found)),
            ty: gives.result(),
            span,
        }
    }

    /// Checks an `if` that stands as a statement.
    pub fn if_stmt(&mut self, found: &ast::If, span: Span) -> StmtKind {
        let mut gives = Gives::new(None, true);
        match self.choose(&found.arms, found.otherwise.as_ref(), &mut gives, span) {
            ArmBody::Block(mut stmts) if stmts.len() == 1 => stmts.remove(0).kind,
            _ => unreachable!("an `if` is one statement"),
        }
    }

    /// Checks an `if` where a value is needed.
    pub fn if_expr(&mut self, found: &ast::If, want: Option<Type>, span: Span) -> Expr {
        let mut gives = Gives::new(want, false);
        let before = self.diags.len();
        let body = self.sides(found, &mut gives, span);
        if gives.ty.is_none() && self.diags.len() == before {
            self.gives_nothing("this `if` never produces a value", span);
        }
        match body {
            ArmBody::Value(value) => value,
            ArmBody::Block(_) => unreachable!("an `if` for a value is a `match`"),
        }
    }

    /// Both sides of an `if` for a value.
    fn sides(&mut self, found: &ast::If, gives: &mut Gives, span: Span) -> ArmBody {
        if found.otherwise.is_none() {
            let end = span.start + "if".len() as u32;
            let (message, label) = (
                "there is no value without an `else`",
                "a value is needed here",
            );
            self.diags.push(
                Diagnostic::new("E0329", Span { end, ..span }, message, label)
                    .help("add `else { ... }` with the other value"),
            );
        }
        self.choose(&found.arms, found.otherwise.as_ref(), gives, span)
    }

    /// The first of the `arms` that is true, or what comes after `else`.
    fn choose(
        &mut self,
        arms: Arms,
        otherwise: Option<&ast::Block>,
        gives: &mut Gives,
        span: Span,
    ) -> ArmBody {
        let Some(((cond, block), rest)) = arms.split_first() else {
            return otherwise.map_or(ArmBody::Block(Vec::new()), |block| self.side(block, gives));
        };
        let after = |rest: Arms| {
            let start = match rest.first() {
                Some((Cond::Is(value) | Cond::Let { value, .. }, _)) => value.span.start,
                None => otherwise.map_or(span.end, |block| block.span.start),
            };
            Span { start, ..span }
        };
        let (place, init, first) = match cond {
            Cond::Is(_) if gives.nothing => {
                let is_plain = |(cond, _): &&(Cond, ast::Block)| matches!(cond, Cond::Is(_));
                let (own, rest) = arms.split_at(arms.iter().take_while(is_plain).count());
                let own = own.iter().filter_map(|(cond, block)| match cond {
                    Cond::Is(cond) => Some((self.condition(cond), self.block(block))),
                    Cond::Let { .. } => None,
                });
                let arms = own.collect();
                let otherwise = match self.choose(rest, otherwise, gives, after(rest)) {
                    ArmBody::Block(stmts) => stmts,
                    ArmBody::Value(_) => unreachable!("nobody wants a value"),
                };
                let kind = StmtKind::If { arms, otherwise };
                return ArmBody::Block(vec![Stmt { kind, span }]);
            }
            Cond::Is(cond) => {
                let cond = self.condition(cond);
                let place = self.unnamed("condition", cond.span, Type::Bool, Binding::Let);
                let body = self.side(block, gives);
                (place, Some(cond), Arm::plain(Fits::Bool(true), body))
            }
            Cond::Let { pattern, value } => {
                let value = self.value(value, None);
                if !matches!(value.ty, Type::Enum(_) | Type::Error) {
                    let message = "`if let` only works on enums";
                    self.cannot_match(&value, message, "compare values with `==`, without `let`");
                }
                let ty = value.ty;
                let (place, init) = self.place_of(value);
                let fits = match ty {
                    Type::Enum(_) => self.fits(pattern, ty),
                    _ => None,
                };
                let first = self.arm(pattern, fits, ty, &place, |all| all.side(block, gives));
                (place, init, first)
            }
        };
        let rest = self.choose(rest, otherwise, gives, after(rest));
        let found = Match {
            place,
            init,
            arms: vec![first, Arm::plain(Fits::All, rest)],
        };
        let found = Expr {
            kind: ExprKind::Match(Box::new(found)),
            ty: gives.result(),
            span,
        };
        match gives.nothing {
            true => {
                let kind = StmtKind::Expr(found);
                ArmBody::Block(vec![Stmt { kind, span }])
            }
            false => ArmBody::Value(found),
        }
    }

    /// What is in the braces of an `if`. For a value, that is only the value.
    fn side(&mut self, block: &ast::Block, gives: &mut Gives) -> ArmBody {
        match &block.stmts[..] {
            [only] if !gives.nothing => match &only.kind {
                ast::StmtKind::Expr(value) => return self.given(value, gives),
                ast::StmtKind::If(found) => return self.sides(found, gives, only.span),
                _ => {}
            },
            _ => {}
        }
        let help = "write only the value in it, or end it with `return`";
        self.block_in(block, gives, help)
    }

    fn given(&mut self, value: &ast::Expr, gives: &mut Gives) -> ArmBody {
        let span = value.span;
        if gives.nothing {
            if let ast::ExprKind::If(found) = &value.kind {
                return self.choose(&found.arms, found.otherwise.as_ref(), gives, span);
            }
            if let ast::ExprKind::Unsafe(block) = &value.kind {
                let kind = self.unsafe_stmt(block, span);
                return ArmBody::Block(vec![Stmt { kind, span }]);
            }
            let kind = StmtKind::Expr(self.statement_expr(value));
            return ArmBody::Block(vec![Stmt { kind, span }]);
        }
        let value = self.value(value, gives.ty);
        let value = self.consume(value);
        match gives.ty {
            Some(ty) => self.expect_type(&value, ty, |d| d),
            None => gives.ty = Some(value.ty).filter(|&ty| ty != Type::Error),
        }
        ArmBody::Value(value)
    }

    fn block_in(&mut self, block: &ast::Block, gives: &Gives, help: &str) -> ArmBody {
        let body = self.block(block);
        if !gives.nothing && !always_leaves(&body) {
            let message = "this block does not produce a value";
            self.diags.push(
                Diagnostic::new("E0329", block.span, message, "a value is needed here").help(help),
            );
        }
        ArmBody::Block(body)
    }

    fn gives_nothing(&mut self, message: &str, span: Span) {
        let label = "a value is needed here";
        self.diags
            .push(Diagnostic::new("E0329", span, message, label));
    }

    fn cannot_match(&mut self, value: &Expr, message: &str, help: &str) {
        let label = format!("this is {}", self.types.name(value.ty));
        let help = match self.task_result(value.ty) {
            Some(_) => "get the result first, with `.wait()`",
            None => help,
        };
        self.diags
            .push(Diagnostic::new("E0327", value.span, message, label).help(help));
    }

    /// Where a value is that is looked at. If it is in no variable yet, it goes into one.
    fn place_of(&mut self, value: Expr) -> (Place, Option<Expr>) {
        if let ExprKind::Place(place) = value.kind {
            return (place, None);
        }
        let binding = match value.is_borrowed() {
            true => Binding::Item,
            false => Binding::Let,
        };
        let place = self.unnamed("value", value.span, value.ty, binding);
        (place, Some(value))
    }

    /// A new variable that no source can name.
    fn unnamed(&mut self, what: &str, span: Span, ty: Type, binding: Binding) -> Place {
        let name = Ident {
            name: what.to_string(),
            span,
        };
        let local = self.new_local(&name, ty, binding);
        self.used.insert(local);
        Place {
            local,
            path: Vec::new(),
            alias: None,
        }
    }

    /// Which values of this type a pattern is for. If it cannot be for one, that is reported.
    fn fits(&mut self, pattern: &Pattern, ty: Type) -> Option<Fits> {
        let name = match pattern {
            Pattern::Variant { name, .. } if name.name == "_" => return Some(Fits::All),
            Pattern::Variant { name, bindings } => {
                let is_plain = matches!(ty, Type::Bool | Type::String) || is_number(ty);
                if is_plain
                    && bindings.is_empty()
                    && let Some(value) = self.own_constant(name)
                {
                    return self.fits_value(value, ty);
                }
                name
            }
            Pattern::Value(value) => {
                if let (ast::ExprKind::Field { base, .. }, Type::Enum(_)) = (&value.kind, ty) {
                    self.diags.push(only_the_variant(base.span));
                    return None;
                }
                let value = self.value(value, Some(ty));
                return self.fits_value(value, ty);
            }
        };
        match ty {
            Type::Enum(id) => self.variant_index(id, name).map(Fits::Variant),
            Type::Int | Type::Small(_) | Type::Bool | Type::String | Type::Named(_) => {
                let own = self.types.name(ty);
                let label = match ty {
                    Type::Bool => "a pattern here is `true`, `false` or `_`",
                    Type::String => "a pattern here is a text such as `\"a\"`, or `_`",
                    Type::Named(_) => {
                        "a pattern here is a name that Godot has for a number, or `_`"
                    }
                    _ => "a pattern here is a number or `_`",
                };
                let message = format!("`{}` is no pattern for {own}", name.name);
                let example = match ty {
                    Type::Named(kind) => self.types.example(kind),
                    _ => None,
                };
                self.diags
                    .push(Diagnostic::new("E0358", name.span, message, label).help(
                        match example {
                            Some(one) => format!("say where the name is from, as in `{one}`"),
                            None => "to compare with a variable, use `if`".to_string(),
                        },
                    ));
                None
            }
            _ => None,
        }
    }

    /// The same for a pattern that is a value.
    fn fits_value(&mut self, value: Expr, ty: Type) -> Option<Fits> {
        self.expect_type(&value, ty, |d| d);
        match value.kind {
            _ if value.ty != ty => None,
            ExprKind::Int(number) => Some(Fits::Int(number)),
            ExprKind::Bool(is) => Some(Fits::Bool(is)),
            ExprKind::Str(text) => Some(Fits::Text(text)),
            _ => {
                let message = "a pattern is a value that is always the same";
                let label = "this is only known while the program runs";
                let diag = Diagnostic::new("E0358", value.span, message, label);
                self.diags.push(diag.help("use `if` to compare with this"));
                None
            }
        }
    }

    /// The variants, or `true` and `false`, that no arm is for. Nobody can list the others.
    fn missing(&self, ty: Type, handled: &[(Fits, Span)]) -> Option<Vec<String>> {
        let is_missing = |fits: Fits| handled.iter().all(|(known, _)| *known != fits);
        match ty {
            Type::Enum(id) => {
                let variants = self.types.enums[id].variants.iter().enumerate();
                let missing = variants.filter(|(index, _)| is_missing(Fits::Variant(*index)));
                Some(missing.map(|(_, v)| format!("`{}`", v.name)).collect())
            }
            Type::Bool => {
                let missing = [true, false].into_iter();
                let missing = missing.filter(|&is| is_missing(Fits::Bool(is)));
                Some(missing.map(|is| format!("`{is}`")).collect())
            }
            _ => None,
        }
    }

    /// One arm, with names for what is in the variant.
    fn arm(
        &mut self,
        pattern: &Pattern,
        fits: Option<Fits>,
        ty: Type,
        place: &Place,
        body: impl FnOnce(&mut Self) -> ArmBody,
    ) -> Arm {
        self.scopes.push(HashMap::new());
        let (copies, aliases) = match pattern {
            Pattern::Variant { name, bindings } => {
                let variant = match (ty, &fits) {
                    (Type::Enum(id), Some(Fits::Variant(index))) => Some((id, *index)),
                    _ => None,
                };
                self.bind(name, bindings, variant, place)
            }
            Pattern::Value(_) => (Vec::new(), Vec::new()),
        };
        let body = body(self);
        self.scopes.pop();
        Arm {
            // After a mistake, nothing is made of this.
            fits: fits.unwrap_or(Fits::All),
            copies,
            aliases,
            body,
        }
    }

    /// Names the values of a variant. Those that would be moved stay where they
    /// are and get an alias, so that only looking at them takes nothing away.
    fn bind(
        &mut self,
        name: &Ident,
        bindings: &[Ident],
        variant: Option<(EnumId, usize)>,
        place: &Place,
    ) -> (Vec<(LocalId, Place)>, Vec<AliasId>) {
        let payload = variant.map(|(id, i)| self.types.enums[id].variants[i].payload.clone());
        let count = bindings.len();
        let wanted = match &payload {
            Some(payload) => payload.len(),
            None if name.name == "_" => 0,
            None => count,
        };
        if count != wanted {
            self.wrong_count(name, wanted, count);
        }
        let mut copies = Vec::new();
        let mut aliases = Vec::new();
        for (index, name) in bindings.iter().enumerate() {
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

/// Whether this is a whole number, also one that Godot has names for.
fn is_number(ty: Type) -> bool {
    ty.whole().is_some() || matches!(ty, Type::Named(_))
}
