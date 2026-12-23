//! Functions in structs and enums: methods, functions called on the type, and
//! the text form.

use std::collections::HashMap;

use cns_syntax::ast::{self, Ident, Mode};
use cns_syntax::{Diagnostic, Program as Source, Span};

use crate::check::{Checker, Signature, error};
use crate::hir::*;
use crate::names::closest;
use crate::types::{Found, Types, private, twice};

/// The method that gives the text form of a type.
pub const TO_STRING: &str = "to_string";

impl Signature {
    /// True if this can be the `to_string` of a type.
    pub fn gives_text(&self) -> bool {
        self.has_self && matches!(self.params[..], [(Mode::Read, _)]) && self.ret == Type::String
    }
}

/// Adds the functions of all traits, after those that have a body.
pub fn declare_traits<'p>(
    program: &'p Source,
    types: &mut Types<'p>,
    members: &mut HashMap<(Type, &'p str), usize>,
    signatures: &mut Vec<Signature>,
    diags: &mut Vec<Diagnostic>,
) {
    for (id, (module, decl)) in traits(program).enumerate() {
        let of = Type::Trait(id);
        types.module = module;
        let own = types.own_params(of).to_vec();
        types.enter_params(&own);
        let mut used = Vec::new();
        for func in &decl.funcs {
            let name = &func.name;
            if let Some(&first) = members.get(&(of, name.name.as_str())) {
                diags.push(twice("function", name, signatures[first].span));
                continue;
            }
            let receiver = func.receiver.as_ref().map(|receiver| (receiver.mode, of));
            let params = func.params.iter();
            let params = params.map(|p| (p.mode, types.resolve(&p.ty, diags)));
            let params: Vec<(Mode, Type)> = receiver.into_iter().chain(params).collect();
            let ret = match &func.ret {
                Some(ty) => types.resolve(ty, diags),
                None => Type::Unit,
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
                has_self: true,
                // It has no body, so there is nothing to call.
                id: 0,
                own: own.clone(),
                params,
                ret,
                span: name.span,
                length: 0,
            });
        }
        types.check_used(&decl.type_params, &used, "function", diags);
        if decl.funcs.is_empty() {
            let message = format!("trait `{}` has no functions", decl.name.name);
            let label = "needs at least one function";
            diags.push(Diagnostic::new("E0318", decl.name.span, message, label));
        }
    }
}

/// All traits in the order of their ids, with their modules.
fn traits(program: &Source) -> impl Iterator<Item = (usize, &ast::Trait)> {
    let modules = program.modules.iter().enumerate();
    modules.flat_map(|(m, module)| module.file.traits.iter().map(move |decl| (m, decl)))
}

/// Checks that each type has the methods that its traits ask for.
pub fn check_traits(
    program: &Source,
    types: &mut Types,
    members: &HashMap<(Type, &str), usize>,
    signatures: &mut [Signature],
    diags: &mut Vec<Diagnostic>,
) {
    let declarations: Vec<&ast::Trait> = traits(program).map(|(_, decl)| decl).collect();
    for (ty, implemented) in types.implementations() {
        types.module = types.home(ty).unwrap_or_default();
        let own = types.own_params(ty).to_vec();
        types.enter_params(&own);
        for (wanted, span) in implemented {
            let Some(of @ Type::Trait(id)) = types.declared_type(wanted) else {
                continue;
            };
            let found = Found {
                params: types.own_params(of).to_vec(),
                types: types.args(wanted).iter().copied().map(Some).collect(),
            };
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
                let Some(&given) = members.get(&(ty, name)) else {
                    missing.push((name, written(types, func, &params, ret)));
                    continue;
                };
                let given = &mut signatures[given];
                // What a trait asks for can be used by whoever knows the trait.
                given.public |= types.is_public(of);
                let all = params.iter().chain(&given.params).map(|&(_, ty)| ty);
                if all.chain([ret, given.ret]).any(|ty| ty == Type::Error) {
                    continue;
                }
                let same = given.params == params && given.ret == ret;
                if !same || !given.has_self || given.own.len() != own.len() {
                    let wanted = types.name(wanted);
                    diags.push(
                        Diagnostic::new(
                            "E0342",
                            given.span,
                            format!("`{name}` is not what `{wanted}` asks for"),
                            "declared differently",
                        )
                        .note(at, "asked for here")
                        .help(format!("write `{}`", written(types, func, &params, ret))),
                    );
                }
            }
            if !missing.is_empty() {
                let names: Vec<String> = missing.iter().map(|(n, _)| format!("`{n}`")).collect();
                let heads: Vec<String> = missing.iter().map(|(_, h)| format!("`{h}`")).collect();
                let (ty, wanted) = (types.base_name(ty), types.name(wanted));
                diags.push(
                    Diagnostic::new(
                        "E0342",
                        span,
                        format!("`{ty}` has no {}", names.join(", ")),
                        format!("`{wanted}` asks for this"),
                    )
                    .help(format!("add {}", heads.join(", "))),
                );
            }
        }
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

    /// If `expr` is the name of a struct or enum, as in `Color.Red` or
    /// `paint.Color.Red`, returns the type.
    pub fn type_named(&self, expr: &ast::Expr) -> Option<Type> {
        match &expr.kind {
            ast::ExprKind::Name(name) if self.lookup(name).is_none() => self.types.declared(name),
            ast::ExprKind::Field { base, name } => {
                let (_, module) = self.module_named(base)?;
                self.types.public_type(module, &name.name)
            }
            _ => None,
        }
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
        let found = self.member(ty, &name.name);
        if let (Some(func), Some(args)) = (found, args)
            && !func.1.has_self
            && self.can_use(func.1)
        {
            return self.call_declared(func, name, None, args, want, span);
        }
        let names = self.member_names(ty, false);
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
            .help(format!("to call it, write `{full}(...)`")),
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
        private(name, self.types.path(func.module), "fn", func.span)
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
        if let Some(func) = found
            && func.1.has_self
            && self.can_use(func.1)
        {
            let receiver = Some((base, ty));
            return self.call_declared(func, name, receiver, args, want, span);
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
                let names = self.member_names(declared, true);
                diag.help(if self.has_field(base.ty, &name.name) {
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
            let known = self.types.name(known);
            format!("`{known}` has it; to require that, write `{ty}: {known}` where it is declared")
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

    fn has_field(&self, ty: Type, name: &str) -> bool {
        let Type::Struct(id) = ty else { return false };
        let mut fields = self.types.structs[id].fields.iter();
        fields.any(|field| field.name == name && self.types.can_use(ty, field))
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
        let span = value.span;
        let declared = self.types.declared_type(value.ty);
        let func = declared.and_then(|declared| self.member(declared, TO_STRING));
        let types = self.types.args(value.ty).to_vec();
        let Some((index, func)) =
            func.filter(|(_, func)| func.gives_text() && func.own.len() == types.len())
        else {
            // Its declaration is wrong, which was reported.
            return error(span);
        };
        let name = Ident {
            name: TO_STRING.to_string(),
            span,
        };
        let id = self.function_for(index, types, &name);
        Expr {
            kind: ExprKind::Call(id, vec![Arg::Value(value)]),
            ty: func.ret,
            span,
        }
    }
}
