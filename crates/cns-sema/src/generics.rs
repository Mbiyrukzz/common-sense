//! Finding out what type parameters stand for, and keeping track of which
//! versions of generic functions are needed.

use std::collections::{HashMap, VecDeque};

use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, Span};

use crate::check::{Builtin, Checker, Signature, error};
use crate::effects::What;
use crate::forms::Does;
use crate::hir::*;
use crate::types::Found;

/// How many versions of generic functions a program may need.
const MAX_VERSIONS: usize = 10_000;
/// How long they may be together, in bytes of source.
const MAX_LENGTH: usize = 8 << 20;

/// A version of a generic function that still has to be checked.
pub struct Request {
    /// Which function, by position in the program. Or `CHOICE`, for the function that calls all those
    /// that are values of the only type in `types`.
    pub func: usize,
    /// What its parameters stand for.
    pub types: Vec<Type>,
    /// The call outside of generic code that led to this.
    pub origin: Span,
}

/// See `Request::func`.
pub const CHOICE: usize = usize::MAX;

/// The versions of generic functions that are used.
pub struct Versions {
    ids: HashMap<(usize, Vec<Type>), FuncId>,
    /// All functions that are used as a value: by position in the program, and with which types.
    pub named: HashMap<FuncId, (usize, Vec<Type>)>,
    pub work: VecDeque<Request>,
    length: usize,
    /// Functions that are not generic come first.
    first: FuncId,
}

impl Versions {
    pub fn new(first: FuncId) -> Self {
        Versions {
            ids: HashMap::new(),
            named: HashMap::new(),
            work: VecDeque::new(),
            length: 0,
            first,
        }
    }
}

impl Checker<'_, '_> {
    /// The version of a generic function for these types.
    fn version(&mut self, func: usize, types: Vec<Type>, name: &Ident) -> FuncId {
        let count = self.versions.ids.len();
        let key = (func, types);
        if let Some(&id) = self.versions.ids.get(&key) {
            return id;
        }
        let before = self.versions.length;
        let length = before + self.signatures[func].length;
        self.versions.length = length;
        let limit = if count == MAX_VERSIONS {
            Some(format!(
                "a program can use {MAX_VERSIONS} versions of generic functions"
            ))
        } else if before <= MAX_LENGTH && length > MAX_LENGTH {
            Some("all versions of generic functions together are too long".to_string())
        } else {
            None
        };
        if let Some(limit) = limit {
            let message = format!("`{}` is needed for too many types", name.name);
            self.diags
                .push(Diagnostic::new("E0336", name.span, message, limit));
        }
        let id = self.versions.first + count;
        self.versions.work.push_back(Request {
            func,
            types: key.1.clone(),
            origin: self.origin.unwrap_or(name.span),
        });
        self.versions.ids.insert(key, id);
        id
    }

    /// The function that calls values of the type `ty`.
    pub fn choice(&mut self, ty: Type, span: Span) -> FuncId {
        let key = (CHOICE, vec![ty]);
        let next = self.versions.first + self.versions.ids.len();
        let id = *self.versions.ids.entry(key).or_insert(next);
        if id == next {
            self.versions.work.push_back(Request {
                func: CHOICE,
                types: vec![ty],
                origin: self.origin.unwrap_or(span),
            });
        }
        id
    }

    /// Checks values that go to places of the given types, and learns from them
    /// what parameters in those types stand for.
    ///
    /// Values that say little by themselves, such as `None`, are left for last.
    /// Before those, `result` is considered: the type of what is being made or
    /// called, and the type that the surroundings ask for.
    pub fn infer(
        &mut self,
        values: &[(&ast::Expr, Option<Type>)],
        result: Option<(Type, Type)>,
        found: &mut Found,
    ) -> Vec<Expr> {
        let mut checked: Vec<Option<Expr>> = values.iter().map(|_| None).collect();
        let mut later = Vec::new();
        self.learn_traits(values, found);
        for (i, &(expr, pattern)) in values.iter().enumerate() {
            let known = pattern.is_none_or(|ty| self.types.is_known(ty, found));
            if !known && self.leaves_open(expr) {
                later.push(i);
            } else {
                checked[i] = Some(self.infer_from(expr, pattern, found));
            }
        }
        if let Some((pattern, wanted)) = result {
            self.types.learn(pattern, wanted, found);
        }
        self.learn_traits(values, found);
        while !later.is_empty() {
            let known = |&i: &usize| values[i].1.is_none_or(|ty| self.types.is_known(ty, found));
            let next = later.iter().position(known).unwrap_or(0);
            let i = later.remove(next);
            checked[i] = Some(self.infer_from(values[i].0, values[i].1, found));
            self.learn_traits(values, found);
        }
        checked.into_iter().flatten().collect()
    }

    fn learn_traits(&mut self, values: &[(&ast::Expr, Option<Type>)], found: &mut Found) {
        let span = values
            .first()
            .map_or(Span::default(), |(expr, _)| expr.span);
        self.types.learn_traits(found, span, self.diags);
    }

    fn infer_from(&mut self, expr: &ast::Expr, pattern: Option<Type>, found: &mut Found) -> Expr {
        let known = pattern.filter(|&ty| self.types.is_known(ty, found));
        let want = known.map(|ty| self.types.replace(ty, found, expr.span, self.diags));
        if let (None, Some(pattern @ Type::Array(id)), ast::ExprKind::List(items)) =
            (want, pattern, &expr.kind)
        {
            return self.open_array(items, id, pattern, found, expr.span);
        }
        let value = match (self.function_named(expr), pattern) {
            // A generic function can follow from a part of the type, and then says the rest.
            (Some(func), Some(pattern)) if want.is_none() => {
                self.function_value(func, Some((pattern, found)), expr.span)
            }
            _ => self.value(expr, want),
        };
        if let Some(pattern) = pattern {
            self.types.learn(pattern, value.ty, found);
        }
        value
    }

    /// The elements of an Array whose type depends on them, as for a parameter `Array<T, 3>`.
    fn open_array(
        &mut self,
        items: &[ast::Expr],
        id: ArrayId,
        pattern: Type,
        found: &mut Found,
        span: Span,
    ) -> Expr {
        let item = self.types.arrays[id].item;
        let places: Vec<_> = items.iter().map(|value| (value, Some(item))).collect();
        let values = self.infer(&places, None, found);
        let values: Vec<Expr> = values.into_iter().map(|v| self.consume(v)).collect();
        if !self.types.is_known(pattern, found) {
            // Whoever needs the type says so.
            return error(span);
        }
        let ty = self.types.replace(pattern, found, span, self.diags);
        if let Type::Array(id) = ty {
            let item = self.types.arrays[id].item;
            for value in &values {
                self.expect_type(value, item, |diag| diag);
            }
            self.check_size(id, values.len(), span);
        }
        Expr {
            kind: ExprKind::List(values),
            ty,
            span,
        }
    }

    /// True if an expression may need to be told its type.
    pub fn leaves_open(&self, expr: &ast::Expr) -> bool {
        match &expr.kind {
            ast::ExprKind::Name(name) if name == "None" => self.lookup(name).is_none(),
            ast::ExprKind::Name(_) => self.names_generic(expr),
            ast::ExprKind::Call { name, args } => {
                let args = args.iter().map(|arg| &arg.expr);
                if self.is_builtin_variant(name) {
                    return name.name != "Some" || args.into_iter().any(|a| self.leaves_open(a));
                }
                if let Some(does) = self.converts(name) {
                    return !matches!(does, Does::ToJson | Does::ToSql);
                }
                let func = self.signature(name);
                func.is_some_and(|(_, func)| self.call_leaves_open(func, args))
            }
            ast::ExprKind::List(items) => items.iter().all(|item| self.leaves_open(item)),
            ast::ExprKind::Spawn(inner) | ast::ExprKind::Try(inner) => self.leaves_open(inner),
            ast::ExprKind::Map(entries) => entries
                .iter()
                .all(|(key, value)| self.leaves_open(key) || self.leaves_open(value)),
            ast::ExprKind::Struct { name, fields } => {
                let Some(ty @ Type::Struct(id)) = self.types.at_path(name) else {
                    return false;
                };
                let known = &self.types.structs[id].fields;
                let parts = fields.iter().filter_map(|(name, value)| {
                    let field = known.iter().find(|field| field.name == name.name)?;
                    Some((value, field.ty))
                });
                self.parts_leave_open(self.types.own_params(ty), parts)
            }
            ast::ExprKind::MethodCall { base, .. }
                if self.names_channel(base) || self.names_array(base) =>
            {
                true
            }
            ast::ExprKind::MethodCall { base, name, args } => {
                let func = match (self.type_named(base), self.module_named(base)) {
                    (Some(ty), _) => self.member(ty, &name.name),
                    (None, Some((_, module))) => self.signature_in(module, &name.name),
                    (None, None) => None,
                };
                if let Some((_, func)) = func {
                    let args = args.iter().map(|arg| &arg.expr);
                    return self.call_leaves_open(func, args);
                }
                self.variant_leaves_open(base, name, args)
            }
            ast::ExprKind::Field { base, name } => {
                self.names_generic(expr) || self.variant_leaves_open(base, name, &[])
            }
            ast::ExprKind::Match { arms, .. } => arms.iter().any(|arm| match &arm.body {
                ast::ArmBody::Value(value) => self.leaves_open(value),
                ast::ArmBody::Block(_) => false,
            }),
            ast::ExprKind::Unsafe(block) => match &block.stmts[..] {
                [only] => match &only.kind {
                    ast::StmtKind::Expr(value) => self.leaves_open(value),
                    _ => false,
                },
                _ => false,
            },
            ast::ExprKind::If(found) => {
                let blocks = found.arms.iter().map(|(_, block)| block);
                let mut blocks = blocks.chain(&found.otherwise);
                blocks.any(|block| match &block.stmts[..] {
                    [only] => match &only.kind {
                        ast::StmtKind::Expr(value) => self.leaves_open(value),
                        _ => false,
                    },
                    _ => false,
                })
            }
            _ => false,
        }
    }

    /// True for the name of a generic function, if it is used as a value.
    fn names_generic(&self, expr: &ast::Expr) -> bool {
        let func = self.function_named(expr);
        func.is_some_and(|(_, func, _)| !func.own.is_empty())
    }

    fn call_leaves_open<'e>(
        &self,
        func: &Signature,
        args: impl Iterator<Item = &'e ast::Expr>,
    ) -> bool {
        let places = func.params.iter().map(|&(_, ty)| ty);
        self.parts_leave_open(&func.own, args.zip(places))
    }

    fn variant_leaves_open(&self, base: &ast::Expr, name: &Ident, args: &[ast::Arg]) -> bool {
        let Some(Type::Enum(id)) = self.type_named(base) else {
            return false;
        };
        let variants = &self.types.enums[id].variants;
        let Some(variant) = variants.iter().find(|v| v.name == name.name) else {
            return false;
        };
        let values = args.iter().map(|arg| &arg.expr);
        let parts = values.zip(variant.payload.iter().copied());
        self.parts_leave_open(self.types.own_params(Type::Enum(id)), parts)
    }

    /// True if there is a parameter that none of these values settles. Each comes
    /// with the type of the place it goes to.
    fn parts_leave_open<'e>(
        &self,
        params: &[ParamId],
        parts: impl Iterator<Item = (&'e ast::Expr, Type)>,
    ) -> bool {
        if params.is_empty() {
            return false;
        }
        let settled = parts.filter(|(value, _)| !self.leaves_open(value));
        let settled: Vec<Type> = settled.map(|(_, ty)| ty).collect();
        self.types.settled_by(params, &settled).len() < params.len()
    }

    /// The type of a new struct or enum, where `declared` is the type as it was
    /// declared. `reported` tells that something is wrong with its values.
    pub fn complete(
        &mut self,
        declared: Type,
        found: &Found,
        what: &str,
        reported: bool,
        span: Span,
    ) -> Type {
        if found.types.iter().all(Option::is_some) {
            return self.types.replace(declared, found, span, self.diags);
        }
        if !reported {
            let message = format!("the full type of `{what}` is not known here");
            self.unknown(message, declared, found, span);
        }
        Type::Error
    }

    /// Reports that something is missing in `found`.
    fn unknown(&mut self, message: String, ty: Type, found: &Found, span: Span) {
        // Every constraint allows Int, so it is always good as an example.
        let types = found.types.iter().map(|ty| ty.or(Some(Type::Int)));
        let example = Found {
            params: found.params.clone(),
            types: types.collect(),
        };
        let example = self.types.replace(ty, &example, span, self.diags);
        let example = self.types.name(example);
        self.diags.push(
            Diagnostic::new("E0323", span, message, "could be several types").help(format!(
                "write the type, as in `let value: {example} = ...`"
            )),
        );
    }

    /// The function to call for these types. `span` is the whole call.
    pub fn function_for(
        &mut self,
        index: usize,
        types: Vec<Type>,
        name: &Ident,
        span: Span,
    ) -> FuncId {
        let signature = &self.signatures[index];
        if signature.in_c {
            self.note_use(What::C(index), span);
        } else if signature.has_body {
            let (func, types) = (index, types.clone());
            self.note_use(What::Call { func, types }, span);
        }
        let settled = |&ty: &Type| ty != Type::Error && !self.types.is_open(ty);
        if signature.own.is_empty() {
            signature.id
        } else if !signature.has_body {
            // Only called in generic code, where it depends on the version.
            0
        } else if types.iter().all(settled) {
            self.version(index, types, name)
        } else {
            // In generic code it depends on the version which one to call.
            0
        }
    }

    /// Calls a declared function. A method also gets the value it is called on,
    /// and its type, or the trait that the method is from.
    pub fn call_declared(
        &mut self,
        (index, signature): (usize, &Signature),
        name: &Ident,
        receiver: Option<(Expr, Type)>,
        args: &[ast::Arg],
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let mut found = Found::new(&signature.own);
        let (this, declared) = signature.params.split_at(usize::from(receiver.is_some()));
        let receiver = receiver.zip(this.first());
        if let &Some(((_, given), &(_, ty))) = &receiver {
            self.types.learn(ty, given, &mut found);
        }
        let params = declared.iter().map(|&(_, ty)| Some(ty));
        let params = params.chain(std::iter::repeat(None));
        let values: Vec<_> = args.iter().map(|arg| &arg.expr).zip(params).collect();
        let result = want.map(|want| (signature.ret, want));
        let values = self.infer(&values, result, &mut found);

        self.check_unsafe(signature, &name.name, span);
        let defined = signature.span;
        let before = self.diags.len();
        let failed = values.iter().any(|value| value.ty == Type::Error);
        let mut checked = Vec::new();
        if self.check_arg_count(name, args.len(), declared.len(), Some(defined)) {
            if let Some(((value, _), &(mode, _))) = receiver {
                checked.push(self.receiver(name, value, mode));
            }
            for ((value, arg), &(mode, ty)) in values.into_iter().zip(args).zip(declared) {
                let want = self.types.replace(ty, &found, value.span, self.diags);
                let label = self.definition_label(ty, &found);
                self.expect_type(&value, want, |d| d.note(defined, label));
                checked.push(self.arg(name, value, arg.mutable, mode, Some(defined)));
            }
            self.check_overlap(&checked);
        }

        let missing = found.types.iter().position(Option::is_none);
        if let Some(missing) = missing {
            if !failed && self.diags.len() == before {
                let param = self.types.name(Type::Param(found.params[missing]));
                let message = format!("the type `{param}` of `{}` is not known here", name.name);
                self.unknown(message, signature.ret, &found, span);
            }
            return crate::check::error(span);
        }
        let types: Vec<Type> = found.types.iter().copied().flatten().collect();
        let before = self.diags.len();
        if !self.types.check_args(&found, name.span, self.diags) {
            for diag in &mut self.diags[before..] {
                *diag = diag.clone().note(defined, "function defined here");
            }
            return crate::check::error(span);
        }
        let ret = self.types.replace(signature.ret, &found, span, self.diags);
        let kind = match signature.builtin {
            Some(Builtin::Native(func)) => self.native_call(func, &name.name, checked, span),
            Some(Builtin::Raw(op)) => self.raw_call(op, &name.name, checked, span),
            None => ExprKind::Call(self.function_for(index, types, name, span), checked),
        };
        Expr {
            kind,
            ty: ret,
            span,
        }
    }

    /// Points at a function, with what the parameters in `ty` stand for.
    fn definition_label(&self, ty: Type, found: &Found) -> String {
        let known = found.params.iter().zip(&found.types);
        let known: Vec<String> = known
            .filter(|&(&param, _)| self.types.mentions(ty, Type::Param(param)))
            .filter_map(|(&param, &known)| {
                let param = self.types.name(Type::Param(param));
                let known = self.types.name(known.filter(|&ty| ty != Type::Error)?);
                (param != known).then(|| format!("`{param}` is {known}"))
            })
            .collect();
        match known.is_empty() {
            true => "function defined here".to_string(),
            false => format!("function defined here; {} in this call", known.join(", ")),
        }
    }
}
