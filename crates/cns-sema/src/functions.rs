//! Functions as values, as in `let change: fn(Int) -> Int = twice`.
//!
//! Such a value is a number: the position of the function among all that the program names as a value of this
//! type. What calls it is a function that the compiler writes for each type, which chooses between these. So a value
//! can only ever lead to a function that somebody named, and nothing after the checker knows about them.

use cns_syntax::ast::{self, Ident, Mode};
use cns_syntax::{Diagnostic, HIDDEN, Span};

use crate::check::{Checker, Signature, error};
use crate::effects::What;
use crate::hir::*;
use crate::types::{Found, Types};

/// What to do if a function is needed, and not what it gives.
pub const CALL: &str = "to call the function, write `(...)` after its name";
/// What to do instead of using a function as a value that is a part of `cns`.
pub const PASS_ON: &str = "to pass it on, write a function that calls it";

impl<'a> Checker<'a, '_> {
    /// The function that `expr` names, if it can be a value.
    pub fn function_named(&self, expr: &ast::Expr) -> Option<(usize, &'a Signature, Ident)> {
        let (found, name) = match &expr.kind {
            ast::ExprKind::Name(name) => {
                let name = Ident {
                    name: name.clone(),
                    span: expr.span,
                };
                (self.signature(&name)?, name)
            }
            ast::ExprKind::Field { base, name } => {
                let found = match (self.type_named(base), self.module_named(base)) {
                    (Some(ty), _) => self.member(ty, &name.name),
                    (None, Some((_, module))) => self.signature_in(module, &name.name),
                    (None, None) => None,
                };
                let here = self.types.module;
                let found = found.filter(|(_, func)| func.public || func.module == here);
                (found.filter(|(_, func)| !func.has_self)?, name.clone())
            }
            _ => return None,
        };
        let (index, func) = found;
        (func.has_body && func.builtin.is_none() && !func.in_c).then_some((index, func, name))
    }

    /// The types in a type of functions: those of the parameters, and that of the result.
    fn types_in(&self, ty: Type) -> Vec<Type> {
        let Type::Func(id) = ty else {
            return Vec::new();
        };
        let FuncType { params, ret, .. } = &self.types.functions[id];
        params.iter().map(|&(_, ty)| ty).chain([*ret]).collect()
    }

    /// A function as a value. If it is generic, what its parameters stand for follows from `wanted`. That is the
    /// type which the surroundings ask for, as far as `found` knows it.
    pub fn function_value(
        &mut self,
        (index, signature, name): (usize, &Signature, Ident),
        wanted: Option<(Type, &Found)>,
        span: Span,
    ) -> Expr {
        let (own, ret) = (&signature.own, signature.ret);
        if !own.is_empty() && wanted.is_some_and(|(wanted, _)| wanted == Type::Error) {
            // The mistake in it was reported.
            return error(span);
        }
        let declared = signature.params.clone();
        let declared = self.types.function(declared, ret, name.span, self.diags);
        if declared == Type::Error {
            return error(span);
        }
        let mut known = Found::new(own);
        if let Some((wanted, found)) = wanted.filter(|_| !own.is_empty()) {
            let pairs = self
                .types_in(declared)
                .into_iter()
                .zip(self.types_in(wanted));
            for (pattern, wanted) in pairs {
                if self.types.is_known(wanted, found) {
                    let wanted = self.types.replace(wanted, found, span, self.diags);
                    self.types.learn(pattern, wanted, &mut known);
                }
            }
            // One can also follow from the trait of another.
            self.types.learn_traits(&mut known, span, self.diags);
        }
        let ty = self.complete(declared, &known, &name.name, false, span);
        if ty == Type::Error || !self.types.check_args(&known, name.span, self.diags) {
            return error(span);
        }
        let types: Vec<Type> = known.types.into_iter().flatten().collect();
        let func = self.function_for(index, types.clone(), &name, span);
        let Type::Func(id) = ty else {
            return error(span);
        };
        // In generic code, it depends on the version which function this is.
        let is_settled = !types.iter().any(|&ty| self.types.is_open(ty));
        let at = if is_settled {
            self.versions.named.insert(func, (index, types));
            let named = &mut self.types.functions[id].named;
            let known = named.iter().position(|&known| known == func);
            known.unwrap_or_else(|| {
                named.push(func);
                named.len() - 1
            })
        } else {
            0
        };
        Expr {
            kind: ExprKind::Int(at as i64),
            ty,
            span,
        }
    }

    /// The same where the whole type is known, or nothing about it.
    pub fn function_wanted(
        &mut self,
        func: (usize, &Signature, Ident),
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let nothing = Found::new(&[]);
        self.function_value(func, want.map(|want| (want, &nothing)), span)
    }

    /// Notes the functions in the value of a constant. What they do counts for whoever uses it.
    pub fn note_functions(&mut self, value: &Expr) {
        let mut found = Vec::new();
        value.walk(&mut |piece| {
            if let Piece::Expr(Expr {
                kind: ExprKind::Int(at),
                ty: Type::Func(id),
                ..
            }) = piece
            {
                found.push(self.types.functions[*id].named[*at as usize]);
            }
        });
        for func in found {
            let (func, types) = self.versions.named[&func].clone();
            self.note_use(What::Call { func, types }, value.span);
        }
    }

    /// `func(args)`, where `func` is a value. `name` is what messages call it.
    pub fn call_value(&mut self, func: Expr, name: &Ident, args: &[ast::Arg], span: Span) -> Expr {
        let Type::Func(id) = func.ty else {
            let wanted = (func.ty == Type::Error).then_some(Type::Error);
            for arg in args {
                self.value(&arg.expr, wanted);
            }
            if func.ty != Type::Error {
                let ty = self.types.name(func.ty);
                let message = format!("this is {ty}, not a function");
                let diag = Diagnostic::new("E0314", func.span, message, "cannot be called");
                self.diags.push(diag);
            }
            return error(span);
        };
        let FuncType { params, ret, .. } = &self.types.functions[id];
        let (params, ret) = (params.clone(), *ret);
        let wanted = params.iter().map(|&(_, ty)| Some(ty));
        let wanted = wanted.chain(std::iter::repeat(None));
        let values = args.iter().zip(wanted);
        let values = values.map(|(arg, want)| self.value(&arg.expr, want));
        let values: Vec<Expr> = values.collect();
        if !self.check_arg_count(name, args.len(), params.len(), None) {
            return error(span);
        }
        let (ty, at) = (func.ty, func.span);
        let label = format!("this is {}", self.types.name(ty));
        let mut checked = vec![Arg::Value(func)];
        for ((value, arg), (mode, want)) in values.into_iter().zip(args).zip(params) {
            self.expect_type(&value, want, |diag| diag.note(at, label.clone()));
            checked.push(self.arg(name, value, arg.mutable, mode, None));
        }
        self.check_overlap(&checked);
        let chooses = match self.types.is_open(ty) {
            true => 0,
            false => self.choice(ty, span),
        };
        Expr {
            kind: ExprKind::Call(chooses, checked),
            ty: ret,
            span,
        }
    }

    /// What messages call a function that has no name: how it is written, if that is short.
    pub fn name_of_value(&self, func: &Expr) -> Ident {
        let text = self.text(func);
        Ident {
            name: match text.contains("...") {
                true => self.types.name(func.ty),
                false => text,
            },
            span: func.span,
        }
    }
}

/// The function that calls the one which its first parameter says, with all others. `at` is where to put it if no
/// function is a value of this type. Then nothing can call it.
pub fn chooses(types: &Types, ty: Type, at: Span, funcs: &[Func]) -> Func {
    let Type::Func(id) = ty else {
        unreachable!("only functions are chosen");
    };
    let FuncType { params, ret, named } = &types.functions[id];
    let first = named.first().and_then(|&func| funcs.get(func));
    let span = first.map_or(at, |func| func.name_span);
    let all = [(Mode::Read, ty)].into_iter().chain(params.iter().copied());
    let locals = all.enumerate().map(|(i, (mode, ty))| Local {
        name: format!("{HIDDEN}{i}"),
        ty,
        binding: Binding::Param(mode),
        span,
    });
    let choice = Choice {
        types,
        params,
        ret: *ret,
        named,
        span,
    };
    Func {
        name: format!("{HIDDEN}{}", types.name(ty)),
        is_instance: true,
        name_span: span,
        params: 1 + params.len(),
        locals: locals.collect(),
        aliases: Vec::new(),
        ret: *ret,
        in_c: None,
        body: choice.between(0, named.len()),
    }
}

struct Choice<'a> {
    types: &'a Types<'a>,
    params: &'a [(Mode, Type)],
    ret: Type,
    named: &'a [FuncId],
    span: Span,
}

impl Choice<'_> {
    fn expr(&self, kind: ExprKind, ty: Type) -> Expr {
        let span = self.span;
        Expr { kind, ty, span }
    }

    fn stmt(&self, kind: StmtKind) -> Stmt {
        let span = self.span;
        Stmt { kind, span }
    }

    /// Finds the function among those from `low` up to `high`, in as few steps as possible.
    fn between(&self, low: usize, high: usize) -> Vec<Stmt> {
        if low == high {
            let cond = self.expr(ExprKind::Bool(true), Type::Bool);
            return vec![self.stmt(StmtKind::While {
                cond,
                body: Vec::new(),
                breaks: false,
            })];
        }
        if low + 1 == high {
            return self.call(self.named[low]);
        }
        let middle = low + (high - low) / 2;
        let func = Box::new(self.expr(ExprKind::Place(place(0)), Type::Int));
        let first = Box::new(self.expr(ExprKind::Int(middle as i64), Type::Int));
        let is_before = ExprKind::Binary(BinOp::Lt, func, first);
        vec![self.stmt(StmtKind::If {
            arms: vec![(self.expr(is_before, Type::Bool), self.between(low, middle))],
            otherwise: self.between(middle, high),
        })]
    }

    fn call(&self, func: FuncId) -> Vec<Stmt> {
        let args = self.params.iter().enumerate().map(|(i, &(mode, ty))| {
            let place = place(1 + i);
            match mode {
                Mode::Mut => Arg::Mut(self.expr(ExprKind::Place(place), ty)),
                Mode::Take if self.types.moves(ty) => {
                    Arg::Value(self.expr(ExprKind::Move(place), ty))
                }
                _ => Arg::Value(self.expr(ExprKind::Place(place), ty)),
            }
        });
        let call = self.expr(ExprKind::Call(func, args.collect()), self.ret);
        vec![self.stmt(match self.ret {
            Type::Unit => StmtKind::Expr(call),
            _ => StmtKind::Return(Some(call)),
        })]
    }
}

fn place(local: LocalId) -> Place {
    Place {
        local,
        path: Vec::new(),
        alias: None,
    }
}
