//! Traits: which types have them, and what type parameters ask for.
//!
//! A trait with certain types in it, such as `Repository<User>`, is a
//! `Type::Trait`. No value ever has such a type.

use cns_syntax::ast::{self, Ident, TypeExpr};
use cns_syntax::{Diagnostic, Span};

use std::collections::HashMap;

use super::{Found, Generic, Instance, PRIMITIVES, SELF, Types, twice};
use crate::hir::{Constraint, Param, ParamId, TraitId, Type};
use crate::methods::TO_STRING;
use crate::names::closest;

/// How many traits a trait can require, counting those that these require.
const MAX_REQUIRED: usize = 100;

/// A trait that a declared type has.
#[derive(Clone, Copy)]
pub struct Has {
    pub ty: Type,
    /// Where it is written, or else the trait that requires it.
    pub span: Span,
    /// The trait that is written there, if that is another one.
    pub by: Option<Type>,
}

/// What a declared trait requires.
#[derive(Default)]
pub struct Requires {
    traits: Vec<(Type, Span)>,
    pub constraints: Vec<Constraint>,
}

impl Types<'_> {
    /// The built-in constraint that this means, if it is one.
    pub fn constraint(&self, wanted: &TypeExpr) -> Option<Constraint> {
        if !wanted.args.is_empty() {
            return None;
        }
        // These are declared like any other trait, but it is not methods that they stand for.
        match self.at_path(&wanted.name) {
            Some(found) if Some(found) == self.row => return Some(Constraint::Row),
            Some(found) if Some(found) == self.column => return Some(Constraint::Column),
            _ => {}
        }
        let name = wanted.name.name.name.as_str();
        let known = Constraint::ALL.iter().find(|(known, _)| *known == name);
        let known = known.filter(|_| wanted.name.module.is_none());
        known.map(|&(_, constraint)| constraint)
    }

    /// Whether this trait only tells the compiler something, and has no functions.
    pub fn is_only_a_mark(&self, of: Type) -> bool {
        [self.row, self.column, self.script].contains(&Some(of))
    }

    /// The names of all constraints, as the current module would write them.
    fn constraint_names(&self) -> impl Iterator<Item = (String, Constraint)> {
        let known = Constraint::ALL.iter();
        let known = known.map(|&(name, constraint)| (name.to_string(), constraint));
        let row = self.row.map(|row| (self.name(row), Constraint::Row));
        known.chain(row)
    }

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
            let mut seen: Vec<Has> = Vec::new();
            for wanted in &param.constraints {
                if self.constraint(wanted).is_some() {
                    continue;
                }
                if let Some(found) = self.resolve_trait(wanted, diags) {
                    self.add_trait(&mut seen, found, wanted, diags);
                    if let Some(by) = by {
                        self.check_exposed(wanted, by, diags);
                    }
                }
            }
            let written = seen.len();
            self.add_required(&mut seen, diags);
            let all: Vec<Type> = seen.iter().map(|has| has.ty).collect();
            let param = &mut self.params[id];
            param.written = written;
            param.implied = constraints_of(&self.requires, &self.generics, &all);
            param.traits = all;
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
        declarations: &[(usize, &ast::Trait)],
        diags: &mut Vec<Diagnostic>,
    ) {
        let mut seen = Vec::new();
        for wanted in traits {
            if let Some(constraint) = self.constraint(wanted) {
                if let (Constraint::Sortable, Some(Type::Trait(id))) = (constraint, self.ordered) {
                    let of = Generic::Trait(id);
                    let found = self.apply(of, vec![ty], wanted.span, diags);
                    if found != Type::Error {
                        self.add_trait(&mut seen, found, wanted, diags);
                    }
                    continue;
                }
                let is_for_structs = matches!(constraint, Constraint::Plain | Constraint::Layout);
                let fits = !is_for_structs || matches!(ty, Type::Struct(_));
                if !constraint.is_for_types() || !fits {
                    diags.push(cannot_add(wanted, constraint));
                } else if let Some(first) = self.asked.insert((ty, constraint), wanted.span) {
                    diags.push(twice("trait", &wanted.name.name, first));
                }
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
        self.add_required(&mut seen, diags);
        for has in &seen {
            if let Some(Type::Trait(id)) = self.declared_type(has.ty) {
                let mut funcs = declarations[id].1.funcs.iter();
                if funcs.any(|func| func.has_body && func.name.name == TO_STRING) {
                    self.with_text.insert(ty);
                }
            }
        }
        self.implemented.insert(ty, seen);
    }

    /// Notes what a declared trait requires, and adds the parameter for the type
    /// that has it.
    pub fn require(&mut self, ty: Type, decl: &ast::Trait, diags: &mut Vec<Diagnostic>) {
        self.enter(ty);
        let mut requires = Requires::default();
        let mut seen = Vec::new();
        for wanted in &decl.requires {
            match self.constraint(wanted) {
                Some(
                    constraint @ (Constraint::Number | Constraint::Sortable | Constraint::Layout),
                ) => {
                    diags.push(cannot_add(wanted, constraint));
                }
                Some(constraint) => requires.constraints.push(constraint),
                None => {
                    if let Some(found) = self.resolve_trait(wanted, diags) {
                        self.add_trait(&mut seen, found, wanted, diags);
                        if self.is_public(ty) {
                            self.check_exposed(wanted, &decl.name, diags);
                        }
                    }
                }
            }
        }
        requires.traits = seen.iter().map(|has| (has.ty, has.span)).collect();
        self.requires.insert(ty, requires);
        self.selves.push(self.params.len());
        self.params.push(Param {
            name: SELF.to_string(),
            constraints: Vec::new(),
            traits: Vec::new(),
            written: 0,
            implied: Vec::new(),
        });
    }

    /// Checks that what traits require has an end and fits together. After this
    /// it is known what each type that has a trait can do.
    pub fn check_required(
        &mut self,
        declarations: &[(usize, &ast::Trait)],
        diags: &mut Vec<Diagnostic>,
    ) {
        #[derive(Clone, Copy, PartialEq)]
        enum State {
            New,
            Open,
            Done,
        }
        let mut states = vec![State::New; declarations.len()];
        for start in 0..declarations.len() {
            // The traits on the way here, and which requirement of each is next.
            let mut path = vec![(start, 0)];
            while let Some((id, next)) = path.last_mut() {
                let id = *id;
                if *next == 0 && states[id] == State::Done {
                    path.pop();
                    continue;
                }
                states[id] = State::Open;
                let requires = &self.requires[&Type::Trait(id)].traits;
                let Some(&(wanted, span)) = requires.get(*next) else {
                    states[id] = State::Done;
                    path.pop();
                    continue;
                };
                *next += 1;
                let Some(Type::Trait(wanted)) = self.declared_type(wanted) else {
                    continue;
                };
                match states[wanted] {
                    State::Done => {}
                    State::New => path.push((wanted, 0)),
                    State::Open => {
                        let name = &declarations[wanted].1.name.name;
                        let message = format!("trait `{name}` requires itself");
                        diags.push(Diagnostic::new(
                            "E0318",
                            span,
                            message,
                            "it would never end",
                        ));
                        let at = *next - 1;
                        *next = at;
                        let requires = self.requires.get_mut(&Type::Trait(id));
                        requires.expect("just looked at").traits.remove(at);
                    }
                }
            }
        }

        let outer = std::mem::replace(&mut self.settling, true);
        let mut too_much = false;
        for (id, &(module, decl)) in declarations.iter().enumerate() {
            self.module = module;
            let ty = Type::Trait(id);
            let name = &decl.name;
            let mut all = vec![ty];
            all.extend(self.required_by(ty, name.span, diags));
            // One long chain is one mistake, though every trait in it has this.
            if all.len() > 1 + MAX_REQUIRED && !std::mem::replace(&mut too_much, true) {
                let message = format!("trait `{}` requires too much", name.name);
                let limit = format!("a trait can require {MAX_REQUIRED} others");
                diags.push(Diagnostic::new("E0318", name.span, message, limit));
            }
            let clash = all.iter().enumerate().find_map(|(i, &one)| {
                let mut others = all[..i].iter().copied();
                Some((others.find(|&other| self.same_trait(one, other))?, one))
            });
            if let Some((one, other)) = clash {
                let (one, other) = (self.name(one), self.name(other));
                let message = format!("`{}` requires both `{one}` and `{other}`", name.name);
                let label = "no type can have a trait twice";
                diags.push(Diagnostic::new("E0317", name.span, message, label));
            }
            let param = &mut self.params[self.selves[id]];
            param.written = 1;
            param.implied = constraints_of(&self.requires, &self.generics, &all);
            param.traits = all;
        }
        self.settling = outer;
    }

    /// The parameter that stands for the type that has this declared trait.
    pub fn self_param(&self, id: TraitId) -> ParamId {
        self.selves[id]
    }

    /// True if this stands for the type that has some trait.
    pub fn is_self(&self, param: ParamId) -> bool {
        self.params[param].name == SELF
    }

    /// Whether a type with the trait `ty` has the trait `other` because of that.
    pub fn requires(&self, ty: Type, other: Type) -> bool {
        let Some(Type::Trait(id)) = self.declared_type(ty) else {
            return false;
        };
        let all = &self.params[self.selves[id]].traits;
        all[1..].iter().any(|&found| self.same_trait(found, other))
    }

    /// The constraints that a trait itself requires.
    pub fn constraints(&self, ty: Type) -> Vec<Constraint> {
        let declared = self.declared_type(ty);
        let requires = declared.and_then(|ty| self.requires.get(&ty));
        requires.map_or(Vec::new(), |requires| requires.constraints.clone())
    }

    /// Everything that a trait requires, directly or not. Stops when
    /// that is more than `MAX_REQUIRED`.
    fn required_by(&mut self, ty: Type, span: Span, diags: &mut Vec<Diagnostic>) -> Vec<Type> {
        let mut all = vec![ty];
        let mut next = 0;
        while next < all.len() && all.len() <= 1 + MAX_REQUIRED {
            let ty = all[next];
            next += 1;
            let Some(declared) = self.declared_type(ty) else {
                continue;
            };
            let found = self.given(ty);
            for (wanted, _) in self.requires[&declared].traits.clone() {
                let wanted = self.replace(wanted, &found, span, diags);
                if wanted != Type::Error && !all.contains(&wanted) {
                    all.push(wanted);
                }
            }
        }
        all.split_off(1)
    }

    /// Adds what the traits require to those that are written.
    fn add_required(&mut self, seen: &mut Vec<Has>, diags: &mut Vec<Diagnostic>) {
        for i in 0..seen.len() {
            let Has { ty: by, span, .. } = seen[i];
            for ty in self.required_by(by, span, diags) {
                let known = seen.iter().find(|has| self.same_trait(has.ty, ty));
                let Some(known) = known else {
                    let by = Some(by);
                    seen.push(Has { ty, span, by });
                    continue;
                };
                // If it was the same trait that led to both, that was reported.
                if known.ty != ty && known.span != span {
                    let message = format!(
                        "`{}` requires `{}`, but this is also `{}`",
                        self.name(by),
                        self.name(ty),
                        self.name(known.ty)
                    );
                    let label = "no type can have a trait twice";
                    diags.push(
                        Diagnostic::new("E0317", span, message, label)
                            .note(known.span, "first one"),
                    );
                }
            }
        }
    }

    /// Adds a trait, unless it is there already. Even with other types in it, a
    /// second one would need methods with the same names.
    fn add_trait(
        &self,
        seen: &mut Vec<Has>,
        found: Type,
        wanted: &TypeExpr,
        diags: &mut Vec<Diagnostic>,
    ) {
        match seen.iter().find(|has| self.same_trait(has.ty, found)) {
            Some(first) => diags.push(twice("trait", &wanted.name.name, first.span)),
            None => seen.push(Has {
                ty: found,
                span: wanted.span,
                by: None,
            }),
        }
    }

    /// Whether a List of these is sorted by what the type says itself.
    pub fn is_ordered(&self, ty: Type) -> bool {
        let declared = self.declared_type(ty);
        let traits = declared.and_then(|ty| self.implemented.get(&ty));
        let mut traits = traits.into_iter().flatten();
        self.ordered.is_some() && traits.any(|has| self.declared_type(has.ty) == self.ordered)
    }

    /// How a List of these could be sorted, if that is not possible yet.
    pub fn order_help(&self, ty: Type) -> String {
        match self.declared_type(ty) {
            Some(declared) if self.is_declared_here(ty) => {
                let (keyword, name) = (super::keyword(declared), self.base_name(ty));
                format!(
                    "give this type an order: `{keyword} {name}: Sortable`, with \
                     `fn is_before(self, other: {}) -> Bool`",
                    self.name(ty)
                )
            }
            _ => "`sort` works on numbers, String, Date, Time and Duration".to_string(),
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

    /// Where a declared type says that it has a trait.
    pub fn has_trait(&self, ty: Type, wanted: Type) -> Option<Span> {
        let mut all = self.implemented.get(&ty)?.iter();
        all.find(|has| has.ty == wanted).map(|has| has.span)
    }

    /// The declared types with the traits they have.
    pub fn implementations(&self) -> Vec<(Type, Vec<Has>)> {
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
        let found = traits.find(|has| self.same_trait(has.ty, wanted))?.ty;
        let given = self.given(ty);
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
                format!("not every type has this trait; to require it, write {all}")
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

    /// How to write what a parameter asks for, with something added to it, as in
    /// `T: Text + Storable`.
    pub fn requirements(
        &self,
        param: ParamId,
        constraint: Option<Constraint>,
        added: Option<Type>,
    ) -> String {
        if let Some(id) = self.selves.iter().position(|&own| own == param) {
            // The type that has a trait gets it from what the trait requires.
            let requires = &self.requires[&Type::Trait(id)];
            let names = self.constraint_names();
            let names =
                names.filter(|(_, c)| Some(*c) == constraint || requires.constraints.contains(c));
            let names = names.map(|(name, _)| name);
            let traits = requires.traits.iter().map(|&(ty, _)| ty).chain(added);
            let all: Vec<String> = names.chain(traits.map(|ty| self.name(ty))).collect();
            let name = self.base_name(Type::Trait(id));
            return format!("`trait {name}: {}`", all.join(" + "));
        }
        let param = &self.params[param];
        let kept = |c: &Constraint| Some(*c) == constraint || param.constraints.contains(c);
        let names = self.constraint_names().filter(|(_, c)| {
            // `Key` need not be written next to `Equal`, for example.
            kept(c) && (Some(*c) == constraint || !constraint.is_some_and(|n| n.includes(*c)))
        });
        let names = names.map(|(name, _)| name);
        let traits = param.traits[..param.written].iter().copied().chain(added);
        let all: Vec<String> = names.chain(traits.map(|ty| self.name(ty))).collect();
        format!("`{}: {}` where it is declared", param.name, all.join(" + "))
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

/// The constraints that these traits themselves require.
fn constraints_of(
    requires: &HashMap<Type, Requires>,
    generics: &HashMap<Type, Instance>,
    traits: &[Type],
) -> Vec<Constraint> {
    let mut all = Vec::new();
    for ty in traits {
        let declared = match generics.get(ty).map(|instance| instance.generic) {
            Some(Generic::Trait(id)) => Type::Trait(id),
            _ => *ty,
        };
        let constraints = requires
            .get(&declared)
            .map(|requires| &requires.constraints);
        for &constraint in constraints.into_iter().flatten() {
            if !all.contains(&constraint) {
                all.push(constraint);
            }
        }
    }
    all
}

/// The error for giving a type a built-in constraint as if it were a trait.
fn cannot_add(wanted: &TypeExpr, constraint: Constraint) -> Diagnostic {
    let name = &wanted.name;
    let help = match constraint {
        Constraint::Text => {
            format!("leave this out, and write a method `fn {TO_STRING}(self) -> String`")
        }
        Constraint::Number => "only Int, Float and Decimal are numbers".to_string(),
        Constraint::Sortable => {
            "a struct or enum says for itself that it is `Sortable`; a trait can only ask for a \
             method"
                .to_string()
        }
        Constraint::Equal | Constraint::Key => {
            "leave this out: enums without values have it, and a struct gets it with `Plain`"
                .to_string()
        }
        Constraint::Plain => {
            "leave this out: enums without values are like that anyway, and others cannot be"
                .to_string()
        }
        Constraint::Layout => {
            "only a struct can say this, about itself: `struct Header: Layout`".to_string()
        }
        _ => unreachable!("types can have these"),
    };
    Diagnostic::new(
        "E0344",
        wanted.span,
        format!("`{name}` is built in and cannot be given to a type"),
        "not a trait",
    )
    .help(help)
}
