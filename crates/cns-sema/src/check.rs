use std::collections::HashMap;

use cns_syntax::ast::{self, BinOp, Ident, UnOp};
use cns_syntax::{Diagnostic, Span};

use crate::hir::*;
use crate::names::closest;
use crate::types::Types;

const BUILTINS: &[&str] = &["print", "to_string", "to_int", "to_float", "copy"];

struct Signature {
    params: Vec<(Mode, Type)>,
    ret: Type,
    span: Span,
}

/// Checks a parsed program, returning every error found.
pub fn check(program: &ast::Program) -> Result<Program, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let types = Types::declare(program, &mut diags);
    let mut ids: HashMap<&str, FuncId> = HashMap::new();
    let mut signatures = Vec::new();

    for (id, func) in program.funcs.iter().enumerate() {
        let name = &func.name;
        if BUILTINS.contains(&name.name.as_str()) {
            diags.push(Diagnostic::new(
                "E0301",
                name.span,
                format!("`{}` is a built-in function", name.name),
                "choose another name",
            ));
        } else if let Some(&first) = ids.get(name.name.as_str()) {
            let first: &Signature = &signatures[first];
            diags.push(
                Diagnostic::new(
                    "E0301",
                    name.span,
                    format!("function `{}` is defined twice", name.name),
                    "second definition",
                )
                .note(first.span, "first definition"),
            );
        } else {
            ids.insert(&name.name, id);
        }
        signatures.push(Signature {
            params: func
                .params
                .iter()
                .map(|p| (p.mode, types.resolve(&p.ty, &mut diags)))
                .collect(),
            ret: match &func.ret {
                Some(ty) => types.resolve(ty, &mut diags),
                None => Type::Unit,
            },
            span: name.span,
        });
    }

    let main = ids.get("main").copied();
    match main {
        None => diags.push(
            Diagnostic::new(
                "E0302",
                Span::default(),
                "no `main` function",
                "the program starts at `main`",
            )
            .help("add `fn main() { ... }`"),
        ),
        Some(id) => {
            let signature = &signatures[id];
            if !signature.params.is_empty() || signature.ret != Type::Unit {
                diags.push(Diagnostic::new(
                    "E0302",
                    signature.span,
                    "`main` must take no parameters and return nothing",
                    "change this to `fn main()`",
                ));
            }
        }
    }

    let mut funcs = Vec::new();
    for (func, signature) in program.funcs.iter().zip(&signatures) {
        let mut checker = Checker {
            types: &types,
            ids: &ids,
            signatures: &signatures,
            ret: signature.ret,
            locals: Vec::new(),
            scopes: vec![HashMap::new()],
            loops: 0,
            diags: &mut diags,
        };
        for (param, &(mode, ty)) in func.params.iter().zip(&signature.params) {
            checker.declare(&param.name, ty, Binding::Param(mode));
        }
        let body = checker.block(&func.body);
        let locals = checker.locals;
        if !matches!(signature.ret, Type::Unit | Type::Error) && !always_leaves(&body) {
            let end = func.body.span.end;
            diags.push(
                Diagnostic::new(
                    "E0303",
                    Span {
                        start: end - 1,
                        end,
                    },
                    format!("`{}` can end without returning a value", func.name.name),
                    "reached without a `return`",
                )
                .note(
                    func.ret.as_ref().map_or(func.name.span, |t| t.span),
                    format!("promises to return {}", types.name(signature.ret)),
                ),
            );
        }
        funcs.push(Func {
            name: func.name.name.clone(),
            name_span: func.name.span,
            params: func.params.len(),
            locals,
            ret: signature.ret,
            body,
        });
    }

    match main {
        Some(main) if diags.is_empty() => Ok(Program {
            structs: types.structs,
            funcs,
            main,
        }),
        _ => {
            diags.sort_by_key(|d| d.span.start);
            Err(diags)
        }
    }
}

/// True if control never runs off the end of `stmts`.
fn always_leaves(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|stmt| match &stmt.kind {
        StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue => true,
        StmtKind::If { arms, otherwise } => {
            always_leaves(otherwise) && arms.iter().all(|(_, body)| always_leaves(body))
        }
        StmtKind::While { cond, body } => {
            matches!(cond.kind, ExprKind::Bool(true)) && !has_break(body)
        }
        _ => false,
    })
}

/// True if `stmts` contains a `break` that belongs to the enclosing loop.
fn has_break(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|stmt| match &stmt.kind {
        StmtKind::Break => true,
        StmtKind::If { arms, otherwise } => {
            has_break(otherwise) || arms.iter().any(|(_, body)| has_break(body))
        }
        _ => false,
    })
}

struct Checker<'a> {
    types: &'a Types<'a>,
    ids: &'a HashMap<&'a str, FuncId>,
    signatures: &'a [Signature],
    ret: Type,
    locals: Vec<Local>,
    scopes: Vec<HashMap<String, LocalId>>,
    loops: u32,
    diags: &'a mut Vec<Diagnostic>,
}

impl Checker<'_> {
    fn declare(&mut self, name: &Ident, ty: Type, binding: Binding) -> Place {
        let id = self.locals.len();
        self.locals.push(Local {
            name: name.name.clone(),
            ty,
            binding,
            span: name.span,
        });
        let scope = self.scopes.last_mut().expect("a scope is always open");
        if let Some(first) = scope.insert(name.name.clone(), id) {
            self.diags.push(
                Diagnostic::new(
                    "E0305",
                    name.span,
                    format!("`{}` is already defined in this block", name.name),
                    "defined again here",
                )
                .note(self.locals[first].span, "first defined here"),
            );
        }
        Place {
            local: id,
            path: Vec::new(),
        }
    }

    fn lookup(&self, name: &str) -> Option<LocalId> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    fn block(&mut self, block: &ast::Block) -> Vec<Stmt> {
        self.scopes.push(HashMap::new());
        let stmts = block.stmts.iter().filter_map(|s| self.stmt(s)).collect();
        self.scopes.pop();
        stmts
    }

    fn loop_body(&mut self, block: &ast::Block) -> Vec<Stmt> {
        self.loops += 1;
        let stmts = self.block(block);
        self.loops -= 1;
        stmts
    }

    /// Returns `None` only after reporting an error.
    fn stmt(&mut self, stmt: &ast::Stmt) -> Option<Stmt> {
        let kind = match &stmt.kind {
            ast::StmtKind::Let {
                name,
                ty,
                mutable,
                init,
            } => {
                let init = self.value(init);
                let init = self.consume(init);
                let ty = match ty {
                    Some(annotation) => {
                        let ty = self.types.resolve(annotation, self.diags);
                        let declared = format!("declared as {}", self.types.name(ty));
                        self.expect_type(&init, ty, |d| d.note(annotation.span, declared));
                        ty
                    }
                    None => init.ty,
                };
                let binding = if *mutable { Binding::Var } else { Binding::Let };
                // Declared after its initializer, so `let x = x` means the outer x.
                StmtKind::Set(self.declare(name, ty, binding), init)
            }
            ast::StmtKind::Assign { target, op, value } => {
                let value = self.value(value);
                let target = self.expr(target);
                // Anything else is an unknown name, which was just reported.
                let ExprKind::Place(place) = &target.kind else {
                    return None;
                };
                let place = place.clone();
                self.check_mutable(&place, target.span, "assigned here");
                let ty = target.ty;
                let value = match op {
                    None => self.consume(value),
                    Some(op) => self.binary(*op, target, value, stmt.span),
                };
                self.expect_type(&value, ty, |d| d);
                StmtKind::Set(place, value)
            }
            ast::StmtKind::Expr(expr) => {
                let checked = self.expr(expr);
                if !matches!(expr.kind, ast::ExprKind::Call { .. }) && checked.ty != Type::Error {
                    self.diags.push(
                        Diagnostic::new(
                            "E0307",
                            expr.span,
                            "this value is never used",
                            "computed and thrown away",
                        )
                        .help("store it with `let`, or `return` it"),
                    );
                }
                StmtKind::Expr(checked)
            }
            ast::StmtKind::Return(value) => {
                let value = value.as_ref().map(|v| {
                    let v = self.value(v);
                    self.consume(v)
                });
                match &value {
                    Some(v) if self.ret == Type::Unit => self.diags.push(
                        Diagnostic::new(
                            "E0308",
                            v.span,
                            "this function does not return a value",
                            "unexpected value",
                        )
                        .help(format!(
                            "add `-> {}` after the parameters",
                            self.types.name(v.ty)
                        )),
                    ),
                    Some(v) => {
                        let ret = self.ret;
                        self.expect_type(v, ret, |d| d);
                    }
                    None if !matches!(self.ret, Type::Unit | Type::Error) => {
                        self.diags.push(Diagnostic::new(
                            "E0308",
                            stmt.span,
                            "missing return value",
                            format!("this function returns {}", self.types.name(self.ret)),
                        ))
                    }
                    None => {}
                }
                StmtKind::Return(value)
            }
            ast::StmtKind::If { arms, otherwise } => StmtKind::If {
                arms: arms
                    .iter()
                    .map(|(cond, body)| (self.condition(cond), self.block(body)))
                    .collect(),
                otherwise: otherwise.as_ref().map_or(Vec::new(), |b| self.block(b)),
            },
            ast::StmtKind::While { cond, body } => StmtKind::While {
                cond: self.condition(cond),
                body: self.loop_body(body),
            },
            ast::StmtKind::For {
                name,
                start,
                end,
                body,
            } => {
                let start = self.value(start);
                let end = self.value(end);
                self.expect_type(&start, Type::Int, |d| d);
                self.expect_type(&end, Type::Int, |d| d);
                self.scopes.push(HashMap::new());
                let local = self.declare(name, Type::Int, Binding::Loop).local;
                let body = self.loop_body(body);
                self.scopes.pop();
                StmtKind::For {
                    local,
                    start,
                    end,
                    body,
                }
            }
            ast::StmtKind::Break | ast::StmtKind::Continue => {
                if self.loops == 0 {
                    self.diags.push(Diagnostic::new(
                        "E0309",
                        stmt.span,
                        "not inside a loop",
                        "only valid in `while` and `for`",
                    ));
                }
                match stmt.kind {
                    ast::StmtKind::Break => StmtKind::Break,
                    _ => StmtKind::Continue,
                }
            }
        };
        Some(Stmt {
            kind,
            span: stmt.span,
        })
    }

    fn condition(&mut self, cond: &ast::Expr) -> Expr {
        let cond = self.value(cond);
        self.expect_type(&cond, Type::Bool, |d| d);
        cond
    }

    /// Reports an error unless `expr` has type `want`.
    fn expect_type(
        &mut self,
        expr: &Expr,
        want: Type,
        extra: impl FnOnce(Diagnostic) -> Diagnostic,
    ) {
        if expr.ty == want || expr.ty == Type::Error || want == Type::Error {
            return;
        }
        let (want_name, name) = (self.types.name(want), self.types.name(expr.ty));
        let mut diag = Diagnostic::new(
            "E0310",
            expr.span,
            format!("expected {want_name}, found {name}"),
            format!("this is {name}"),
        );
        if let Some(help) = conversion_help(expr, want) {
            diag = diag.help(help);
        }
        self.diags.push(extra(diag));
    }

    fn variable(&mut self, name: &Ident) -> Option<LocalId> {
        let found = self.lookup(&name.name);
        if found.is_none() {
            let mut diag = Diagnostic::new(
                "E0311",
                name.span,
                format!("unknown variable `{}`", name.name),
                "not defined here",
            );
            if self.is_function(&name.name) {
                diag = diag.help(format!("to call the function, write `{}(...)`", name.name));
            } else if self.types.struct_id(&name.name).is_some() {
                diag = diag.help(format!(
                    "to make a struct, write `{0} {{ ... }}`, or `({0} {{ ... }})` in a condition",
                    name.name
                ));
            } else {
                let names = self.scopes.iter().flat_map(|s| s.keys());
                if let Some(similar) = closest(&name.name, names.map(String::as_str)) {
                    diag = diag.help(format!("did you mean `{similar}`?"));
                }
            }
            self.diags.push(diag);
        }
        found
    }

    fn is_function(&self, name: &str) -> bool {
        BUILTINS.contains(&name) || self.ids.contains_key(name)
    }

    /// Checks an expression that has to produce a value.
    fn value(&mut self, expr: &ast::Expr) -> Expr {
        let mut checked = self.expr(expr);
        if checked.ty == Type::Unit {
            self.diags.push(Diagnostic::new(
                "E0312",
                expr.span,
                "this call does not return a value",
                "a value is needed here",
            ));
            checked.ty = Type::Error;
        }
        checked
    }

    fn expr(&mut self, expr: &ast::Expr) -> Expr {
        let span = expr.span;
        let (kind, ty) = match &expr.kind {
            ast::ExprKind::Int(n) => (ExprKind::Int(*n), Type::Int),
            ast::ExprKind::Float(f) => (ExprKind::Float(*f), Type::Float),
            ast::ExprKind::Bool(b) => (ExprKind::Bool(*b), Type::Bool),
            ast::ExprKind::Str(parts) => (self.string(parts, span), Type::String),
            ast::ExprKind::Name(name) => {
                let name = Ident {
                    name: name.clone(),
                    span,
                };
                match self.variable(&name) {
                    Some(local) => {
                        let path = Vec::new();
                        let ty = self.locals[local].ty;
                        (ExprKind::Place(Place { local, path }), ty)
                    }
                    None => return error(span),
                }
            }
            ast::ExprKind::Unary(op, operand) => {
                let operand = self.value(operand);
                let valid = match op {
                    UnOp::Neg => matches!(operand.ty, Type::Int | Type::Float),
                    UnOp::Not => operand.ty == Type::Bool,
                };
                if !valid {
                    if operand.ty != Type::Error {
                        let (symbol, wants) = match op {
                            UnOp::Neg => ("-", "a number"),
                            UnOp::Not => ("!", "a Bool"),
                        };
                        self.diags.push(Diagnostic::new(
                            "E0313",
                            operand.span,
                            format!("`{symbol}` needs {wants}"),
                            format!("this is {}", self.types.name(operand.ty)),
                        ));
                    }
                    return error(span);
                }
                let ty = operand.ty;
                (ExprKind::Unary(*op, Box::new(operand)), ty)
            }
            ast::ExprKind::Binary(op, left, right) => {
                let left = self.value(left);
                let right = self.value(right);
                return self.binary(*op, left, right, span);
            }
            ast::ExprKind::Call { name, args } => return self.call(name, args, span),
            ast::ExprKind::Field { base, name } => {
                let base = self.value(base);
                return self.field(base, name, span);
            }
            ast::ExprKind::Struct { name, fields } => {
                return self.struct_value(name, fields, span);
            }
        };
        Expr { kind, ty, span }
    }

    fn string(&mut self, parts: &[ast::StrPart], span: Span) -> ExprKind {
        if let [ast::StrPart::Text(text)] = parts {
            return ExprKind::Str(text.clone());
        }
        ExprKind::Format(
            parts
                .iter()
                .map(|part| match part {
                    ast::StrPart::Text(text) => Expr {
                        kind: ExprKind::Str(text.clone()),
                        ty: Type::String,
                        span,
                    },
                    ast::StrPart::Expr(expr) => {
                        let value = self.value(expr);
                        self.printable(value)
                    }
                })
                .collect(),
        )
    }

    fn binary(&mut self, op: BinOp, left: Expr, right: Expr, span: Span) -> Expr {
        use BinOp::*;
        if left.ty == Type::Error || right.ty == Type::Error {
            return error(span);
        }
        let ty = left.ty;
        let result = match op {
            _ if ty != right.ty => None,
            Add if ty == Type::String => {
                return Expr {
                    kind: ExprKind::Format(vec![left, right]),
                    ty,
                    span,
                };
            }
            Add | Sub | Mul | Div | Rem if matches!(ty, Type::Int | Type::Float) => Some(ty),
            Lt | Le | Gt | Ge if matches!(ty, Type::Int | Type::Float) => Some(Type::Bool),
            Eq | Ne if !matches!(ty, Type::Struct(_)) => Some(Type::Bool),
            And | Or if ty == Type::Bool => Some(Type::Bool),
            _ => None,
        };
        let Some(result) = result else {
            let (left_name, right_name) = (self.types.name(ty), self.types.name(right.ty));
            let mut diag = Diagnostic::new(
                "E0313",
                right.span,
                format!(
                    "`{}` cannot be used on {left_name} and {right_name}",
                    op.symbol(),
                ),
                format!("this is {right_name}"),
            )
            .note(left.span, format!("this is {left_name}"));
            let help = if op == Add && (ty == Type::String || right.ty == Type::String) {
                Some("to build text from other values, write \"${value}\"".to_string())
            } else if matches!((ty, right.ty), (Type::Struct(a), Type::Struct(b)) if a == b) {
                Some("structs have no operators; compare their fields".to_string())
            } else {
                // Only Int to Float is suggested: the other way loses digits.
                conversion_help(&left, right.ty)
                    .filter(|_| right.ty == Type::Float)
                    .or_else(|| conversion_help(&right, left.ty).filter(|_| left.ty == Type::Float))
            };
            if let Some(help) = help {
                diag = diag.help(help);
            }
            self.diags.push(diag);
            return error(span);
        };
        Expr {
            kind: ExprKind::Binary(op, Box::new(left), Box::new(right)),
            ty: result,
            span,
        }
    }

    /// Checks that a place may be changed.
    fn check_mutable(&mut self, place: &Place, span: Span, label: &str) {
        let local = &self.locals[place.local];
        let name = &local.name;
        let ty = self.types.name(local.ty);
        let (note, help) = match local.binding {
            Binding::Var | Binding::Param(Mode::Mut) => return,
            Binding::Let => (
                "not declared with `var`",
                format!("declare it with `var {name}` to allow this"),
            ),
            Binding::Loop => (
                "set by the loop",
                format!("copy it into a variable first: `var n = {name}`"),
            ),
            Binding::Param(Mode::Read) => (
                "a parameter is only for reading unless marked",
                format!("write `{name}: mut {ty}` to change the caller's variable"),
            ),
            Binding::Param(Mode::Take) => (
                "taken, but not declared as a variable",
                format!("start the function with `var {name} = {name}`"),
            ),
        };
        let place = place.name(&self.types.structs, &self.locals);
        self.diags.push(
            Diagnostic::new("E0306", span, format!("cannot change `{place}`"), label)
                .note(local.span, note)
                .help(help),
        );
    }

    /// Marks a value as given away. A struct in a variable is moved out of it,
    /// which is only allowed if this function owns the variable.
    fn consume(&mut self, expr: Expr) -> Expr {
        let (Type::Struct(_), ExprKind::Place(place)) = (expr.ty, &expr.kind) else {
            return expr;
        };
        let local = &self.locals[place.local];
        if let Binding::Param(mode @ (Mode::Read | Mode::Mut)) = local.binding {
            let text = place.name(&self.types.structs, &self.locals);
            let mut help = format!("use `copy({text})`");
            // A `mut` parameter goes back to the caller, so `take` is no option.
            if mode == Mode::Read {
                let ty = self.types.name(local.ty);
                help += &format!(", or declare the parameter as `{}: take {ty}`", local.name);
            }
            self.diags.push(
                Diagnostic::new(
                    "E0320",
                    expr.span,
                    format!("cannot give away `{text}`"),
                    "it would be moved here",
                )
                .note(local.span, "still belongs to the caller")
                .help(help),
            );
        }
        Expr {
            kind: ExprKind::Move(place.clone()),
            ..expr
        }
    }

    /// Reports an error if a value has no text form.
    fn printable(&mut self, expr: Expr) -> Expr {
        if let Type::Struct(id) = expr.ty {
            let first = self.types.structs[id].fields.first();
            let first = first.map_or("name", |field| &field.name);
            self.diags.push(
                Diagnostic::new(
                    "E0322",
                    expr.span,
                    format!("{} has no text form", self.types.name(expr.ty)),
                    "cannot be shown",
                )
                .help(format!("show its fields instead, such as `.{first}`")),
            );
            return error(expr.span);
        }
        expr
    }

    fn field(&mut self, base: Expr, name: &Ident, span: Span) -> Expr {
        let id = match base.ty {
            Type::Struct(id) => id,
            Type::Error => return error(span),
            _ => {
                let ty = self.types.name(base.ty);
                self.diags.push(
                    Diagnostic::new(
                        "E0316",
                        name.span,
                        format!("{ty} has no fields"),
                        "not a field",
                    )
                    .note(base.span, format!("this is {ty}")),
                );
                return error(span);
            }
        };
        let Some(index) = self.field_index(id, name) else {
            return error(span);
        };
        let ty = self.types.structs[id].fields[index].ty;
        if ty == Type::Error {
            return error(span);
        }
        let kind = match base.kind {
            ExprKind::Place(mut place) => {
                place.path.push(index);
                ExprKind::Place(place)
            }
            _ => ExprKind::Field(Box::new(base), index),
        };
        Expr { kind, ty, span }
    }

    fn field_index(&mut self, id: StructId, name: &Ident) -> Option<usize> {
        let fields = &self.types.structs[id].fields;
        let index = fields.iter().position(|field| field.name == name.name);
        if index.is_none() {
            let names = || fields.iter().map(|field| field.name.as_str());
            let help = match closest(&name.name, names()) {
                Some(similar) => format!("did you mean `{similar}`?"),
                None => format!("its fields: {}", names().collect::<Vec<_>>().join(", ")),
            };
            let ty = &self.types.structs[id].name;
            self.diags.push(
                Diagnostic::new(
                    "E0316",
                    name.span,
                    format!("{ty} has no field `{}`", name.name),
                    "unknown field",
                )
                .help(help),
            );
        }
        index
    }

    fn struct_value(&mut self, name: &Ident, fields: &[(Ident, ast::Expr)], span: Span) -> Expr {
        let Some(id) = self.types.struct_id(&name.name) else {
            let mut diag = Diagnostic::new(
                "E0304",
                name.span,
                format!("unknown struct `{}`", name.name),
                "not defined",
            );
            if let Some(similar) = closest(&name.name, self.types.struct_names()) {
                diag = diag.help(format!("did you mean `{similar}`?"));
            }
            self.diags.push(diag);
            for (_, value) in fields {
                self.value(value);
            }
            return error(span);
        };
        let types = self.types;
        let expected = &types.structs[id].fields;
        let mut given: Vec<Option<Span>> = vec![None; expected.len()];
        let mut values = Vec::new();
        for (field, value) in fields {
            let value = self.value(value);
            let value = self.consume(value);
            let Some(index) = self.field_index(id, field) else {
                continue;
            };
            if let Some(first) = given[index].replace(field.span) {
                self.diags.push(
                    Diagnostic::new(
                        "E0317",
                        field.span,
                        format!("field `{}` appears twice", field.name),
                        "second one",
                    )
                    .note(first, "first one"),
                );
            }
            self.expect_type(&value, expected[index].ty, |d| d);
            values.push((index, value));
        }
        let missing: Vec<String> = expected
            .iter()
            .zip(&given)
            .filter(|(_, given)| given.is_none())
            .map(|(field, _)| format!("`{}`", field.name))
            .collect();
        if !missing.is_empty() {
            self.diags.push(Diagnostic::new(
                "E0317",
                name.span,
                format!("missing {} in {}", missing.join(", "), name.name),
                "every field needs a value",
            ));
        }
        Expr {
            kind: ExprKind::Struct(values),
            ty: Type::Struct(id),
            span,
        }
    }

    fn call(&mut self, name: &Ident, args: &[ast::Arg], span: Span) -> Expr {
        let mut values: Vec<Expr> = args.iter().map(|a| self.value(&a.expr)).collect();

        if self.lookup(&name.name).is_some() {
            self.diags.push(Diagnostic::new(
                "E0314",
                name.span,
                format!("`{}` is a variable, not a function", name.name),
                "cannot be called",
            ));
            return error(span);
        }

        if BUILTINS.contains(&name.name.as_str()) {
            if !self.check_arg_count(name, args.len(), 1, None) {
                return error(span);
            }
            let arg = values.remove(0);
            if args[0].mutable {
                self.not_changed(name, arg.span, None);
            }
            if arg.ty == Type::Error {
                return error(span);
            }
            return self.builtin(&name.name, arg, span);
        }

        let Some(&id) = self.ids.get(name.name.as_str()) else {
            let mut diag = Diagnostic::new(
                "E0311",
                name.span,
                format!("unknown function `{}`", name.name),
                "not defined",
            );
            let names = self.ids.keys().chain(BUILTINS).copied();
            if let Some(similar) = closest(&name.name, names) {
                diag = diag.help(format!("did you mean `{similar}`?"));
            }
            self.diags.push(diag);
            return error(span);
        };
        let signature = &self.signatures[id];
        let defined = signature.span;
        let mut checked = Vec::new();
        if self.check_arg_count(name, args.len(), signature.params.len(), Some(defined)) {
            for ((value, arg), &(mode, want)) in values.into_iter().zip(args).zip(&signature.params)
            {
                self.expect_type(&value, want, |d| d.note(defined, "function defined here"));
                checked.push(self.arg(name, value, arg.mutable, mode, defined));
            }
            self.check_overlap(&checked);
        }
        Expr {
            kind: ExprKind::Call(id, checked),
            ty: signature.ret,
            span,
        }
    }

    fn builtin(&mut self, name: &str, arg: Expr, span: Span) -> Expr {
        let (kind, ty) = match name {
            "print" => {
                let arg = self.printable(arg);
                (ExprKind::Print(Box::new(arg)), Type::Unit)
            }
            "to_string" => {
                let arg = self.printable(arg);
                (ExprKind::Format(vec![arg]), Type::String)
            }
            "to_int" => {
                self.expect_type(&arg, Type::Float, |d| d);
                (ExprKind::ToInt(Box::new(arg)), Type::Int)
            }
            "to_float" => {
                self.expect_type(&arg, Type::Int, |d| d);
                (ExprKind::ToFloat(Box::new(arg)), Type::Float)
            }
            "copy" => {
                let ty = arg.ty;
                (ExprKind::Copy(Box::new(arg)), ty)
            }
            _ => unreachable!("{name} is not in BUILTINS"),
        };
        Expr { kind, ty, span }
    }

    /// Checks one argument against how its parameter is declared.
    fn arg(&mut self, func: &Ident, value: Expr, marked: bool, mode: Mode, defined: Span) -> Arg {
        if mode != Mode::Mut {
            if marked {
                self.not_changed(func, value.span, Some(defined));
            }
            return Arg::Value(match mode {
                Mode::Take => self.consume(value),
                _ => value,
            });
        }
        let ExprKind::Place(place) = &value.kind else {
            if value.ty != Type::Error {
                self.diags.push(
                    Diagnostic::new(
                        "E0319",
                        value.span,
                        format!("`{}` needs a variable to change", func.name),
                        "this is only a value",
                    )
                    .note(defined, "function defined here")
                    .help("store it with `var` first"),
                );
            }
            return Arg::Value(value);
        };
        if marked {
            self.check_mutable(place, value.span, "may be changed by this call");
        } else {
            let text = place.name(&self.types.structs, &self.locals);
            self.diags.push(
                Diagnostic::new(
                    "E0319",
                    value.span,
                    format!("`{}` may change `{text}`", func.name),
                    "not marked with `mut`",
                )
                .note(defined, "function defined here")
                .help(format!("write `mut {text}` to show that it can change")),
            );
        }
        Arg::Mut(place.clone(), value.span)
    }

    fn not_changed(&mut self, func: &Ident, span: Span, defined: Option<Span>) {
        let mut diag = Diagnostic::new(
            "E0319",
            span,
            format!("`{}` does not change this argument", func.name),
            "marked with `mut`",
        )
        .help("remove `mut`");
        if let Some(defined) = defined {
            diag = diag.note(defined, "function defined here");
        }
        self.diags.push(diag);
    }

    /// While a function may change a place, it must not reach the same place
    /// through another argument. Plain values are copied, so they are fine.
    fn check_overlap(&mut self, args: &[Arg]) {
        let places: Vec<(&Place, Span, bool)> = args
            .iter()
            .filter_map(|arg| match arg {
                Arg::Mut(place, span) => Some((place, *span, true)),
                Arg::Value(value) => match (&value.kind, value.ty) {
                    (ExprKind::Place(place), Type::Struct(_)) => Some((place, value.span, false)),
                    _ => None,
                },
            })
            .collect();
        for (i, &(place, span, mutable)) in places.iter().enumerate() {
            let clash = places[..i].iter().find(|(other, _, other_mutable)| {
                (mutable || *other_mutable) && place.overlaps(other)
            });
            if let Some(&(_, other, _)) = clash {
                let text = place.name(&self.types.structs, &self.locals);
                self.diags.push(
                    Diagnostic::new(
                        "E0321",
                        span,
                        format!("`{text}` is passed twice while it may change"),
                        "passed again here",
                    )
                    .note(other, "first passed here")
                    .help(format!("pass `copy({text})` as the one that is only read")),
                );
            }
        }
    }

    fn check_arg_count(
        &mut self,
        name: &Ident,
        got: usize,
        want: usize,
        defined: Option<Span>,
    ) -> bool {
        if got != want {
            let plural = if want == 1 { "" } else { "s" };
            let mut diag = Diagnostic::new(
                "E0315",
                name.span,
                format!("`{}` takes {want} argument{plural}, not {got}", name.name),
                "wrong number of arguments",
            );
            if let Some(span) = defined {
                diag = diag.note(span, "function defined here");
            }
            self.diags.push(diag);
        }
        got == want
    }
}

fn error(span: Span) -> Expr {
    Expr {
        kind: ExprKind::Bool(false),
        ty: Type::Error,
        span,
    }
}

fn conversion_help(expr: &Expr, want: Type) -> Option<String> {
    Some(match (expr.ty, want, &expr.kind) {
        (Type::Int, Type::Float, ExprKind::Int(n)) => format!("write `{n}.0`"),
        (Type::Int, Type::Float, _) => "convert it with `to_float(...)`".to_string(),
        (Type::Float, Type::Int, _) => {
            "`to_int(...)` converts it, dropping the fraction".to_string()
        }
        (Type::Int | Type::Float | Type::Bool, Type::String, _) => {
            "convert it with `to_string(...)`".to_string()
        }
        _ => return None,
    })
}
