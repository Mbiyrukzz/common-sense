//! Traits: which types have them, and what type parameters ask for.
//!
//! A trait with certain types in it, such as `Repository<User>`, is a
//! `Type::Trait`. No value ever has such a type.

use cns_syntax::ast::{self, Ident, TypeExpr};
use cns_syntax::{Diagnostic, Span};

use super::{Found, PRIMITIVES, Types, twice};
use crate::hir::{Constraint, ParamId, Type};
use crate::methods::TO_STRING;
use crate::names::closest;

/// The built-in constraint that this means, if it is one.
pub fn builtin_constraint(wanted: &TypeExpr) -> Option<Constraint> {
    let plain = wanted.name.module.is_none() && wanted.args.is_empty();
    let name = wanted.name.name.name.as_str();
    let known = Constraint::ALL.iter().find(|(known, _)| *known == name);
    known.filter(|_| plain).map(|&(_, constraint)| constraint)
}

impl Types<'_> {
    /// Notes the traits that type parameters ask for. These have to be in scope.
    /// `by` is what they belong to, if other modules can use that.
    pub fn param_traits(
        &mut self,
        params: &[ast::TypeParam],
        ids: &[ParamId],
        by: Option<&Ident>,
        diags: &mut Vec<Diagnostic>,
    ) {
        // Whether a type fits can depend on the parameters that come next.
        let outer = std::mem::replace(&mut self.settling, true);
        for (param, &id) in params.iter().zip(ids) {
            let mut seen: Vec<(Type, Span)> = Vec::new();
            for wanted in &param.constraints {
                if builtin_constraint(wanted).is_some() {
                    continue;
                }
                if let Some(found) = self.resolve_trait(wanted, diags) {
                    self.add_trait(&mut seen, found, wanted, diags);
                    if let Some(by) = by {
                        self.check_exposed(wanted, by, diags);
                    }
                }
            }
            self.params[id].traits = seen.into_iter().map(|(found, _)| found).collect();
        }
        self.settling = outer;
        if self.declared && !outer {
            self.settle(diags);
        }
    }

    /// Notes the traits that a declared struct or enum says it has.
    pub fn implement(
        &mut self,
        ty: Type,
        traits: &[TypeExpr],
        name: &Ident,
        diags: &mut Vec<Diagnostic>,
    ) {
        let mut seen = Vec::new();
        for wanted in traits {
            if let Some(constraint) = builtin_constraint(wanted) {
                diags.push(cannot_add(wanted, constraint));
                continue;
            }
            let Some(found) = self.resolve_trait(wanted, diags) else {
                continue;
            };
            self.add_trait(&mut seen, found, wanted, diags);
            // A type may have a trait that is only for its own file.
            let public = |ty| self.declared_type(ty).is_some_and(|ty| self.is_public(ty));
            if public(ty) && public(found) {
                self.check_exposed(wanted, name, diags);
            }
        }
        self.implemented.insert(ty, seen);
    }

    /// Adds a trait, unless it is there already. Even with other types in it, a
    /// second one would need methods with the same names.
    fn add_trait(
        &self,
        seen: &mut Vec<(Type, Span)>,
        found: Type,
        wanted: &TypeExpr,
        diags: &mut Vec<Diagnostic>,
    ) {
        match seen
            .iter()
            .find(|(known, _)| self.same_trait(*known, found))
        {
            Some(&(_, first)) => diags.push(twice("trait", &wanted.name.name, first)),
            None => seen.push((found, wanted.span)),
        }
    }

    fn same_trait(&self, a: Type, b: Type) -> bool {
        self.declared_type(a) == self.declared_type(b)
    }

    fn resolve_trait(&mut self, wanted: &TypeExpr, diags: &mut Vec<Diagnostic>) -> Option<Type> {
        let path = &wanted.name;
        let name = path.name.name.as_str();
        let found = self.at_path(path);
        if let Some(Type::Trait(_)) = found {
            let found = self.resolve_any(wanted, diags);
            return (found != Type::Error).then_some(found);
        }
        let known = path.module.is_none()
            && (self.scope.contains_key(name) || PRIMITIVES.iter().any(|(p, _)| *p == name));
        let diag = if let (Some(module), None) = (&path.module, found) {
            self.not_at_path(module, &path.name)
        } else if known || found.is_some() {
            let message = format!("`{path}` is not a trait");
            let label = "not something a type can be limited to";
            Diagnostic::new("E0304", path.span(), message, label)
        } else {
            let own = self.ids.iter();
            let own = own.filter(|((m, _), ty)| *m == self.module && matches!(ty, Type::Trait(_)));
            let names = Constraint::ALL.iter().map(|&(name, _)| name);
            let mut names: Vec<&str> = names.chain(own.map(|(&(_, name), _)| name)).collect();
            names[Constraint::ALL.len()..].sort_unstable();
            let message = format!("unknown trait `{path}`");
            Diagnostic::new("E0304", path.span(), message, "not defined").help(
                match closest(name, names.iter().copied()) {
                    Some(similar) => format!("did you mean `{similar}`?"),
                    None => format!("define it with `trait`; there are: {}", names.join(", ")),
                },
            )
        };
        diags.push(diag);
        None
    }

    /// The declared types with the traits they say they have.
    pub fn implementations(&self) -> Vec<(Type, Vec<(Type, Span)>)> {
        let all = self.implemented.iter();
        all.map(|(&ty, traits)| (ty, traits.clone())).collect()
    }

    /// If `ty` has the trait `wanted`, returns it with the types that `ty` has it
    /// for. These may be different from those in `wanted`.
    fn trait_of(
        &mut self,
        ty: Type,
        wanted: Type,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<Type> {
        if let Type::Param(id) = ty {
            let mut traits = self.params[id].traits.iter().copied();
            return traits.find(|&found| self.same_trait(found, wanted));
        }
        let declared = self.declared_type(ty)?;
        let mut traits = self.implemented.get(&declared)?.iter();
        let &(found, _) = traits.find(|(found, _)| self.same_trait(*found, wanted))?;
        let given = Found {
            params: self.own_params(declared).to_vec(),
            types: self.args(ty).iter().copied().map(Some).collect(),
        };
        Some(self.replace(found, &given, span, diags))
    }

    /// Checks that `ty` can take the place of `param`, which asks for the trait
    /// `wanted`.
    pub fn check_trait(
        &mut self,
        ty: Type,
        wanted: Type,
        param: ParamId,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> bool {
        if ty == Type::Error || wanted == Type::Error {
            return true;
        }
        let found = self.trait_of(ty, wanted, span, diags);
        if found == Some(wanted) || found == Some(Type::Error) {
            return true;
        }
        let (name, wanted_name) = (self.name(ty), self.name(wanted));
        let param = &self.params[param].name;
        let help = match (found, ty) {
            (Some(found), _) => format!("{name} is a `{}`", self.name(found)),
            (None, Type::Param(id)) => {
                let all = self.requirements(id, None, Some(wanted));
                format!(
                    "not every type has this trait; to require it, write `{name}: {all}` where \
                     it is declared"
                )
            }
            (None, Type::Struct(_) | Type::Enum(_)) if self.declared_type(ty).is_some() => {
                let keyword = super::keyword(ty);
                format!(
                    "give the type this trait: `{keyword} {}: {}`",
                    self.base_name(ty),
                    self.base_name(wanted)
                )
            }
            _ => "only structs and enums have traits; put the value in one of these".to_string(),
        };
        diags.push(
            Diagnostic::new(
                "E0334",
                span,
                format!("{name} cannot be used as `{param}`, which has to be `{wanted_name}`"),
                format!("here `{param}` is {name}"),
            )
            .help(help),
        );
        false
    }

    /// What a parameter asks for, with something added to it, as in
    /// `Text + Storable`.
    pub fn requirements(
        &self,
        param: ParamId,
        constraint: Option<Constraint>,
        added: Option<Type>,
    ) -> String {
        let param = &self.params[param];
        let kept = |c: &Constraint| Some(*c) == constraint || param.constraints.contains(c);
        let names = Constraint::ALL.iter().filter(|(_, c)| {
            // `Key` need not be written next to `Equal`, for example.
            kept(c) && (Some(*c) == constraint || !constraint.is_some_and(|n| n.includes(*c)))
        });
        let names = names.map(|&(name, _)| name.to_string());
        let traits = param.traits.iter().copied().chain(added);
        let all: Vec<String> = names.chain(traits.map(|ty| self.name(ty))).collect();
        all.join(" + ")
    }

    /// Learns from the traits of types that are known what other parameters stand
    /// for: if `R: Repository<T>` is a `Users`, then `T` is what `Users` is a
    /// `Repository` of.
    pub fn learn_traits(&mut self, found: &mut Found, span: Span, diags: &mut Vec<Diagnostic>) {
        let mut learned = true;
        while learned {
            learned = false;
            for i in 0..found.params.len() {
                let Some(ty) = found.types[i].filter(|&ty| ty != Type::Error) else {
                    continue;
                };
                for wanted in self.params[found.params[i]].traits.clone() {
                    if self.is_known(wanted, found) {
                        continue;
                    }
                    if let Some(has) = self.trait_of(ty, wanted, span, diags) {
                        let known = |found: &Found| found.types.iter().flatten().count();
                        let before = known(found);
                        self.learn(wanted, has, found);
                        learned |= known(found) > before;
                    }
                }
            }
        }
    }

    /// The parameters that follow once these types are known: those in them, and
    /// those in the traits that these parameters ask for.
    pub fn settled_by(&self, params: &[ParamId], types: &[Type]) -> Vec<ParamId> {
        let is_in = |ty: Type, param: ParamId| self.mentions(ty, Type::Param(param));
        let direct = params.iter().copied();
        let direct = direct.filter(|&param| types.iter().any(|&ty| is_in(ty, param)));
        let mut settled: Vec<ParamId> = direct.collect();
        let mut next = 0;
        while let Some(&param) = settled.get(next) {
            for &wanted in &self.params[param].traits {
                for &other in params {
                    if !settled.contains(&other) && is_in(wanted, other) {
                        settled.push(other);
                    }
                }
            }
            next += 1;
        }
        settled
    }
}

/// The error for giving a type a built-in constraint as if it were a trait.
fn cannot_add(wanted: &TypeExpr, constraint: Constraint) -> Diagnostic {
    let name = &wanted.name;
    let help = match constraint {
        Constraint::Text => {
            format!("leave this out, and write a method `fn {TO_STRING}(self) -> String`")
        }
        Constraint::Number => "only Int and Float are numbers".to_string(),
        Constraint::Equal | Constraint::Key => {
            "leave this out: enums without values have it, and no other declared type".to_string()
        }
    };
    Diagnostic::new(
        "E0344",
        wanted.span,
        format!("`{name}` is built in and cannot be given to a type"),
        "not a trait",
    )
    .help(help)
}
