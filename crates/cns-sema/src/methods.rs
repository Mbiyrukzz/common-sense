//! Functions in structs and enums: methods, functions called on the type, and
//! the text form.

use std::collections::HashMap;

use cns_syntax::ast::{self, Ident, Mode};
use cns_syntax::{Diagnostic, Program as Source, Span};

use crate::check::{Checker, Item, Signature, error};
use crate::effects::What;
use crate::functions::PASS_ON;
use crate::hir::*;
use crate::names::closest;
use crate::types::traits::Has;
use crate::types::{Types, is_primitive, primitive, private, twice};

/// The method that gives the text form of a type.
pub const TO_STRING: &str = "to_string";

impl Signature {
    /// True if this can be the `to_string` of a type.
    pub fn gives_text(&self) -> bool {
        self.has_self && matches!(self.params[..], [(Mode::Read, _)]) && self.ret == Type::String
    }
}

/// The functions with a body in traits, by trait and name.
pub type Defaults<'p> = HashMap<(Type, &'p str), usize>;

/// Adds the functions of all traits as generic code sees them, after those that
/// have a body. Returns where to find the bodies of those that have one.
pub fn declare_traits<'p>(
    program: &'p Source,
    items: &[Item<'p>],
    types: &mut Types<'p>,
    members: &mut HashMap<(Type, &'p str), usize>,
    signatures: &mut Vec<Signature>,
    diags: &mut Vec<Diagnostic>,
) -> Defaults<'p> {
    let mut defaults: Defaults = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        if let Some((of @ Type::Trait(_), _)) = item.of {
            defaults.entry((of, &item.func.name.name)).or_insert(index);
        }
    }
    for (id, (module, decl)) in traits(program).enumerate() {
        let of = Type::Trait(id);
        types.module = module;
        let own = types.own_params(of).to_vec();
        types.enter_params(&own);
        let mut used = types.params[types.self_param(id)].traits[1..].to_vec();
        for func in &decl.funcs {
            let name = &func.name;
            if let Some(&first) = members.get(&(of, name.name.as_str())) {
                diags.push(twice("function", name, signatures[first].span));
                continue;
            }
            let default = defaults.get(&(of, name.name.as_str()));
            let default = default.filter(|_| func.has_body);
            let (params, ret) = if let Some(&index) = default {
                // Its types were looked at along with its body.
                let mut params = signatures[index].params.clone();
                params[0].1 = of;
                (params, signatures[index].ret)
            } else {
                let receiver = func.receiver.as_ref().map(|receiver| (receiver.mode, of));
                let params = func.params.iter();
                let params = params.map(|p| (p.mode, types.resolve(&p.ty, diags)));
                let params: Vec<(Mode, Type)> = receiver.into_iter().chain(params).collect();
                let ret = match &func.ret {
                    Some(ty) => types.resolve(ty, diags),
                    None => Type::Unit,
                };
                (params, ret)
            };
            if decl.public {
                for ty in func.params.iter().map(|param| &param.ty).chain(&func.ret) {
                    types.check_exposed(ty, name, diags);
                }
            }
            used.extend(params[1..].iter().map(|&(_, ty)| ty).chain([ret]));
            members.insert((of, &name.name), signatures.len());
            signatures.push(Signature {
                module,
                public: true,
                of: Some(of),
                has_body: false,
                builtin: None,
                is_derived: false,
                in_c: false,
                has_self: true,
                id: 0,
                own: own.clone(),
                params,
                ret,
                span: name.span,
                length: 0,
            });
        }
        types.check_used(&decl.type_params, &used, "function", diags);
        if decl.funcs.is_empty() && decl.requires.is_empty() && !types.is_only_a_mark(of) {
            let message = format!("trait `{}` has no functions", decl.name.name);
            let label = "needs at least one function";
            diags.push(Diagnostic::new("E0318", decl.name.span, message, label));
        }
    }
    defaults
}

/// All traits in the order of their ids, with their modules.
fn traits(program: &Source) -> impl Iterator<Item = (usize, &ast::Trait)> {
    let modules = program.modules.iter().enumerate();
    modules.flat_map(|(m, module)| module.file.traits.iter().map(move |decl| (m, decl)))
}

/// Gives each type the functions of its traits that it does not write itself, and
/// checks that it has everything that its traits ask for.
pub fn check_traits<'p>(
    program: &'p Source,
    types: &mut Types,
    defaults: &Defaults<'p>,
    members: &mut HashMap<(Type, &'p str), usize>,
    signatures: &mut [Signature],
    diags: &mut Vec<Diagnostic>,
) {
    let declarations: Vec<&ast::Trait> = traits(program).map(|(_, decl)| decl).collect();
    for (ty, implemented) in types.implementations() {
        types.module = types.home(ty).unwrap_or_default();
        let own = types.own_params(ty).to_vec();
        types.enter_params(&own);
        add_defaults(
            ty,
            &implemented,
            types,
            defaults,
            members,
            signatures,
            diags,
        );
        for &Has {
            ty: wanted,
            span,
            by,
        } in &implemented
        {
            let Some(of @ Type::Trait(id)) = types.declared_type(wanted) else {
                continue;
            };
            check_constraints(ty, wanted, span, types, diags);
            let found = types.given(wanted);
            let mut missing = Vec::new();
            for func in &declarations[id].funcs {
                let name = func.name.name.as_str();
                let asked = &signatures[members[&(of, name)]];
                let (at, mut params, ret) = (asked.span, asked.params.clone(), asked.ret);
                params[0].1 = ty;
                for (_, param) in &mut params[1..] {
                    *param = types.replace(*param, &found, span, diags);
                }
                let ret = types.replace(ret, &found, span, diags);
                let Some(&index) = members.get(&(ty, name)) else {
                    // If there were several to choose from, that was reported.
                    if !func.has_body {
                        missing.push((name, written(types, func, &params, ret)));
                    }
                    continue;
                };
                let given = &mut signatures[index];
                let mut now = (given.params.clone(), given.ret);
                let mut fits = given.has_self;
                if let Some(from @ Type::Trait(_)) = given.of {
                    // A default, which this type may have from another trait.
                    if from == of {
                        continue;
                    }
                    let has = implemented.iter().map(|has| has.ty);
                    let mut has = has.filter(|&has| types.declared_type(has) == Some(from));
                    let found = types.given(has.next().unwrap_or(from));
                    now.0[0].1 = ty;
                    for (_, param) in &mut now.0[1..] {
                        *param = types.replace(*param, &found, span, diags);
                    }
                    now.1 = types.replace(now.1, &found, span, diags);
                } else {
                    // What a trait asks for can be used by whoever knows the trait.
                    given.public |= types.is_public(of);
                    fits &= given.own.len() == own.len();
                }
                let all = params.iter().chain(&now.0).map(|&(_, ty)| ty);
                if all.chain([ret, now.1]).any(|ty| ty == Type::Error) {
                    continue;
                }
                if !fits || now != (params.clone(), ret) {
                    let wanted = types.name(wanted);
                    let message = format!("`{name}` is not what `{wanted}` asks for");
                    let own = signatures[index].of == Some(ty);
                    let place = if own { signatures[index].span } else { span };
                    let label = match own {
                        true => "declared differently".to_string(),
                        false => format!("`{name}` comes from another trait"),
                    };
                    let diag = Diagnostic::new("E0342", place, message, label);
                    diags.push(
                        diag.note(at, "asked for here")
                            .help(format!("write `{}`", written(types, func, &params, ret))),
                    );
                }
            }
            if !missing.is_empty() {
                let names: Vec<String> = missing.iter().map(|(n, _)| format!("`{n}`")).collect();
                let heads: Vec<String> = missing.iter().map(|(_, h)| format!("`{h}`")).collect();
                let label = asks(wanted, by, types);
                let ty = types.base_name(ty);
                let message = format!("`{ty}` has no {}", names.join(", "));
                diags.push(
                    Diagnostic::new("E0342", span, message, label)
                        .help(format!("add {}", heads.join(", "))),
                );
            }
        }
    }
}

/// Says which trait asks for something, and why a type has that trait.
fn asks(wanted: Type, by: Option<Type>, types: &Types) -> String {
    let wanted = types.name(wanted);
    match by {
        Some(by) => format!(
            "`{wanted}` asks for this, which `{}` requires",
            types.name(by)
        ),
        None => format!("`{wanted}` asks for this"),
    }
}

/// Gives a type the functions that it leaves to its traits.
fn add_defaults<'p>(
    ty: Type,
    implemented: &[Has],
    types: &Types,
    defaults: &Defaults<'p>,
    members: &mut HashMap<(Type, &'p str), usize>,
    signatures: &[Signature],
    diags: &mut Vec<Diagnostic>,
) {
    // Which traits have a function with each name.
    let mut found: Vec<(&'p str, usize, &Has)> = Vec::new();
    for has in implemented {
        let declared = types.declared_type(has.ty);
        let own = defaults.iter().filter(|((of, _), _)| Some(*of) == declared);
        found.extend(own.map(|(&(_, name), &index)| (name, index, has)));
    }
    found.sort_by_key(|&(name, index, _)| (name, index));
    for all in found.chunk_by(|a, b| a.0 == b.0) {
        let name = all[0].0;
        if let Some(&own) = members.get(&(ty, name)) {
            let own = &signatures[own];
            if own.is_derived {
                let (_, _, has) = all[0];
                let other = types.name(has.ty);
                let message = format!("both the compiler and `{other}` have a `{name}`");
                diags.push(
                    Diagnostic::new("E0345", own.span, message, "which one is meant?")
                        .note(has.span, format!("gives the type `{other}`"))
                        .help(format!("write `fn {name}` in `{}`", types.base_name(ty))),
                );
            }
            continue;
        }
        // A trait knows better than those it requires.
        let is_last = |has: &Has| {
            !all.iter()
                .any(|(.., other)| types.requires(other.ty, has.ty))
        };
        let mut last = all.iter().filter(|(.., has)| is_last(has));
        let (Some(&(_, index, has)), other) = (last.next(), last.next()) else {
            continue;
        };
        if let Some(member) = types.member_named(ty, name) {
            let message = format!("`{name}` is already a {member}");
            let label = format!("`{}` has a function with this name", types.name(has.ty));
            diags.push(Diagnostic::new("E0317", has.span, message, label));
        }
        if let Some((.., other)) = other {
            let (one, two) = (types.name(has.ty), types.name(other.ty));
            let message = format!("`{one}` and `{two}` both have a `{name}`");
            let label = "which one is meant?";
            diags.push(
                Diagnostic::new("E0345", has.span.to(other.span), message, label)
                    .help(format!("write `fn {name}` in `{}`", types.base_name(ty))),
            );
            continue;
        }
        members.insert((ty, name), index);
    }
}

/// Checks that a type can do what a trait requires besides other traits.
fn check_constraints(
    ty: Type,
    wanted: Type,
    span: Span,
    types: &Types,
    diags: &mut Vec<Diagnostic>,
) {
    for constraint in types.constraints(wanted) {
        if types.allows(ty, constraint) {
            continue;
        }
        let (ty, wanted) = (types.base_name(ty), types.name(wanted));
        let (message, help) = match constraint {
            Constraint::Text => (
                format!("`{ty}` has no text form, which `{wanted}` requires"),
                "add `fn to_string(self) -> String`",
            ),
            Constraint::Key => (
                format!("`{ty}` cannot be a key, which `{wanted}` requires"),
                "enums without values can, and so can `Plain` structs that have only keys in them",
            ),
            Constraint::Plain | Constraint::Layout => (
                format!("`{ty}` is not `Plain`, which `{wanted}` requires"),
                "enums without values are, and so are structs with `Plain` among their traits",
            ),
            Constraint::ToJson => (
                format!("`{ty}` is not `ToJson`, which `{wanted}` requires"),
                "add `ToJson` to its traits",
            ),
            Constraint::FromJson => (
                format!("`{ty}` is not `FromJson`, which `{wanted}` requires"),
                "add `FromJson` to its traits",
            ),
            Constraint::Row | Constraint::Column => (
                format!("`{ty}` is not `sql.Row`, which `{wanted}` requires"),
                "add `sql.Row` to its traits",
            ),
            Constraint::Equal | Constraint::Sortable | Constraint::Number => (
                format!("`{ty}` does not work with `==`, which `{wanted}` requires"),
                "enums without values do, and so do structs with `Plain` among their traits",
            ),
        };
        let label = "asked for here";
        diags.push(Diagnostic::new("E0342", span, message, label).help(help));
    }
}

/// A function as a type would declare it, up to the body.
fn written(types: &Types, func: &ast::Func, params: &[(Mode, Type)], ret: Type) -> String {
    let mark = |mode| match mode {
        Mode::Read => "",
        Mode::Mut => "mut ",
        Mode::Take => "take ",
    };
    let mut text = format!("fn {}({}self", func.name.name, mark(params[0].0));
    for (param, &(mode, ty)) in func.params.iter().zip(&params[1..]) {
        text += &format!(", {}: {}{}", param.name.name, mark(mode), types.name(ty));
    }
    text.push(')');
    if ret != Type::Unit {
        text += &format!(" -> {}", types.name(ret));
    }
    text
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

    /// If `expr` is the name of a struct, enum or built-in type, as in `Color.Red`,
    /// `paint.Color.Red` or `Time.now()`, returns the type.
    pub fn type_named(&self, expr: &ast::Expr) -> Option<Type> {
        match &expr.kind {
            ast::ExprKind::Name(name) if self.lookup(name).is_none() => {
                primitive(name).or_else(|| self.types.declared(name))
            }
            ast::ExprKind::Field { base, name } => {
                if let Some((_, module)) = self.module_named(base) {
                    return self.types.public_type(module, &name.name);
                }
                // As in `godot.Node.ProcessMode`.
                let ast::ExprKind::Field { base, name: class } = &base.kind else {
                    return None;
                };
                let (_, module) = self.module_named(base)?;
                self.types.numbers_in(module, &class.name, &name.name)
            }
            _ => None,
        }
    }

    /// Like `type_named`, but also knows the built-in enums, such as `Json`, if they
    /// were not used before.
    pub fn type_used(&mut self, expr: &ast::Expr) -> Option<Type> {
        if let ast::ExprKind::Name(name) = &expr.kind
            && self.lookup(name).is_none()
            && let Some(known) = self.types.enum_called(name, expr.span, self.diags)
        {
            return Some(known);
        }
        self.type_named(expr)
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
        if is_primitive(ty) {
            return self.on_builtin(ty, name, args, span);
        }
        if let Type::Object(class) = ty {
            return self.on_class(class, name, args, span);
        }
        if let Type::Named(kind) = ty {
            return self.on_kind(kind, name, args, span);
        }
        if let Some(args) = args
            && self.types.is_callable(ty)
            && name.name == "new"
        {
            return self.new_callable(ty, name, args, span);
        }
        let found = self.member(ty, &name.name);
        if let (Some(func), Some(args)) = (found, args)
            && !func.1.has_self
            && self.can_use(func.1)
        {
            return self.call_declared(func, name, None, args, want, span);
        }
        if found.is_none()
            && let Some(value) = self.on_layout(ty, name, args, span)
        {
            return value;
        }
        let mut names = self.member_names(ty, false);
        names.extend(self.layout_names(ty, false));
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
            .help(format!("to call it, write `{full}(...)`; {PASS_ON}")),
            None => {
                let message = format!("`{base}` has no function `{}`", name.name);
                let diag = Diagnostic::new("E0316", name.span, message, "unknown function");
                diag.help(match similar {
                    Some(similar) => format!("did you mean `{similar}`?"),
                    None if matches!(ty, Type::Trait(_)) => {
                        "a trait only says which methods a type has to have".to_string()
                    }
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
        let path = self.types.path(func.module);
        let mut diag = private(name, path, "fn", func.span);
        if let Some(of @ Type::Trait(_)) = func.of {
            let of = self.types.base_name(of);
            let name = of.rsplit('.').next().unwrap_or_default();
            diag.help = Some(format!(
                "it is from `{of}`; to share that, write `pub trait {name}`"
            ));
        }
        diag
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
        let ty = base.ty;
        let base = match found {
            Some(_) => base,
            None => match self.layout_method(base, name, args, span) {
                Ok(value) => return value,
                Err(base) => base,
            },
        };
        if let Some(func) = found
            && func.1.has_self
            && self.can_use(func.1)
        {
            let receiver = Some((base, ty));
            return self.call_declared(func, name, receiver, args, want, span);
        }
        if let Some(field) = self.field_called(ty, &name.name)
            && let Type::Func(_) = field
        {
            let at = base.span.to(name.span);
            let func = self.field(base, name, at);
            return self.call_value(func, name, args, span);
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
                let mut names = self.member_names(declared, true);
                names.extend(self.layout_names(base.ty, true));
                diag.help(if self.field_called(base.ty, &name.name).is_some() {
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

    /// `base.name(args)` on a value of an open type, which only has the methods of
    /// the traits it asks for.
    pub fn param_method(
        &mut self,
        base: Expr,
        param: ParamId,
        name: &Ident,
        args: &[ast::Arg],
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let traits = self.types.params[param].traits.clone();
        let mut names = Vec::new();
        for &wanted in &traits {
            let declared = self.types.declared_type(wanted).unwrap_or(wanted);
            if let Some(func) = self.member(declared, &name.name) {
                let method = name.name.clone();
                self.note_use(
                    What::Open {
                        param,
                        name: method,
                    },
                    span,
                );
                let receiver = Some((base, wanted));
                return self.call_declared(func, name, receiver, args, want, span);
            }
            names.extend(self.member_names(declared, true));
        }
        for arg in args {
            self.value(&arg.expr, None);
        }
        let ty = self.types.name(base.ty);
        // A trait with this method that is declared in this file.
        let known = self.members.iter().filter(|&(&(ty, method), &index)| {
            matches!(ty, Type::Trait(_))
                && method == name.name
                && self.signatures[index].module == self.types.module
        });
        let known = known.min_by_key(|&(_, &index)| index);
        let help = if let Some((&(known, _), _)) = known {
            let all = self.types.requirements(param, None, Some(known));
            let name = self.types.name(known);
            format!("`{name}` has it; to require that, write {all}")
        } else if let Some(similar) = closest(&name.name, names.iter().copied()) {
            format!("did you mean `{similar}`?")
        } else if names.is_empty() {
            format!("ask for a trait that has it where `{ty}` is declared")
        } else {
            format!("its methods: {}", names.join(", "))
        };
        let diag = if traits.is_empty() {
            let message = format!("{ty} has no methods");
            Diagnostic::new("E0206", name.span, message, "called like a method")
        } else {
            let message = format!("{ty} has no method `{}`", name.name);
            Diagnostic::new("E0316", name.span, message, "unknown method")
        };
        self.diags.push(diag.help(help));
        error(span)
    }

    /// The type of the field with this name, if there is one that can be used here.
    fn field_called(&self, ty: Type, name: &str) -> Option<Type> {
        let Type::Struct(id) = ty else { return None };
        let mut fields = self.types.structs[id].fields.iter();
        let found = fields.find(|field| field.name == name && self.types.can_use(ty, field));
        found.map(|field| field.ty)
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
        let (ty, span) = (value.ty, value.span);
        let declared = self.types.declared_type(ty);
        let func = declared.and_then(|declared| self.member(declared, TO_STRING));
        let Some(func) = func.filter(|(_, func)| func.gives_text()) else {
            // Its declaration is wrong, which was reported.
            return error(span);
        };
        let name = Ident {
            name: TO_STRING.to_string(),
            span,
        };
        self.call_declared(func, &name, Some((value, ty)), &[], None, span)
    }
}
