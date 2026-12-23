use std::collections::HashMap;

use cns_syntax::ast::{self, BinOp, Ident, UnOp};
use cns_syntax::{Diagnostic, Span};

use crate::hir::*;

const BUILTINS: &[&str] = &["print", "to_string", "to_int", "to_float"];

struct Signature {
    params: Vec<Type>,
    ret: Type,
    span: Span,
}

/// Checks a parsed program, returning every error found.
pub fn check(program: &ast::Program) -> Result<Program, Vec<Diagnostic>> {
    let mut diags = Vec::new();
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
                .map(|p| resolve_type(&p.ty, &mut diags))
                .collect(),
            ret: match &func.ret {
                Some(ty) => resolve_type(ty, &mut diags),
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
            ids: &ids,
            signatures: &signatures,
            ret: signature.ret,
            locals: Vec::new(),
            scopes: vec![HashMap::new()],
            loops: 0,
            diags: &mut diags,
        };
        for (param, &ty) in func.params.iter().zip(&signature.params) {
            checker.declare(&param.name, ty, false);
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
                    format!("promises to return {}", signature.ret.name()),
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
        Some(main) if diags.is_empty() => Ok(Program { funcs, main }),
        _ => {
            diags.sort_by_key(|d| d.span.start);
            Err(diags)
        }
    }
}

fn resolve_type(ty: &Ident, diags: &mut Vec<Diagnostic>) -> Type {
    match ty.name.as_str() {
        "Int" => Type::Int,
        "Float" => Type::Float,
        "Bool" => Type::Bool,
        "String" => Type::String,
        name => {
            let mut diag = Diagnostic::new(
                "E0304",
                ty.span,
                format!("unknown type `{name}`"),
                "not a type",
            );
            let names = ["Int", "Float", "Bool", "String"];
            diag = diag.help(match closest(name, names.into_iter()) {
                Some(similar) => format!("did you mean `{similar}`?"),
                None => "the types so far are Int, Float, Bool and String".to_string(),
            });
            diags.push(diag);
            Type::Error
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
    ids: &'a HashMap<&'a str, FuncId>,
    signatures: &'a [Signature],
    ret: Type,
    locals: Vec<Local>,
    scopes: Vec<HashMap<String, LocalId>>,
    loops: u32,
    diags: &'a mut Vec<Diagnostic>,
}

impl Checker<'_> {
    fn declare(&mut self, name: &Ident, ty: Type, mutable: bool) -> LocalId {
        let id = self.locals.len();
        self.locals.push(Local {
            name: name.name.clone(),
            ty,
            mutable,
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
        id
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
                let ty = match ty {
                    Some(annotation) => {
                        let ty = resolve_type(annotation, self.diags);
                        self.expect_type(&init, ty, |d| {
                            d.note(annotation.span, format!("declared as {}", ty.name()))
                        });
                        ty
                    }
                    None => init.ty,
                };
                // Declared after its initializer, so `let x = x` means the outer x.
                StmtKind::Set(self.declare(name, ty, *mutable), init)
            }
            ast::StmtKind::Assign { name, op, value } => {
                let value = self.value(value);
                let id = self.variable(name)?;
                let local = &self.locals[id];
                let ty = local.ty;
                if !local.mutable {
                    let diag = Diagnostic::new(
                        "E0306",
                        name.span,
                        format!("cannot change `{}`", name.name),
                        "assigned here",
                    )
                    .note(local.span, "not declared with `var`")
                    .help(format!("declare it with `var {}` to allow this", name.name));
                    self.diags.push(diag);
                }
                let value = match op {
                    None => value,
                    Some(op) => {
                        let current = Expr {
                            kind: ExprKind::Local(id),
                            ty,
                            span: name.span,
                        };
                        self.binary(*op, current, value, stmt.span)
                    }
                };
                self.expect_type(&value, ty, |d| d);
                StmtKind::Set(id, value)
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
                let value = value.as_ref().map(|v| self.value(v));
                match &value {
                    Some(v) if self.ret == Type::Unit => self.diags.push(
                        Diagnostic::new(
                            "E0308",
                            v.span,
                            "this function does not return a value",
                            "unexpected value",
                        )
                        .help(format!("add `-> {}` after the parameters", v.ty.name())),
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
                            format!("this function returns {}", self.ret.name()),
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
                let local = self.declare(name, Type::Int, false);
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
    fn expect_type(&mut self, expr: &Expr, want: Type, extra: impl Fn(Diagnostic) -> Diagnostic) {
        if expr.ty == want || expr.ty == Type::Error || want == Type::Error {
            return;
        }
        let mut diag = Diagnostic::new(
            "E0310",
            expr.span,
            format!("expected {}, found {}", want.name(), expr.ty.name()),
            format!("this is {}", expr.ty.name()),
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
                    Some(id) => (ExprKind::Local(id), self.locals[id].ty),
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
                            format!("this is {}", operand.ty.name()),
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
                    ast::StrPart::Expr(expr) => self.value(expr),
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
            Eq | Ne => Some(Type::Bool),
            And | Or if ty == Type::Bool => Some(Type::Bool),
            _ => None,
        };
        let Some(result) = result else {
            let mut diag = Diagnostic::new(
                "E0313",
                right.span,
                format!(
                    "`{}` cannot be used on {} and {}",
                    op.symbol(),
                    left.ty.name(),
                    right.ty.name()
                ),
                format!("this is {}", right.ty.name()),
            )
            .note(left.span, format!("this is {}", left.ty.name()));
            let help = if op == Add && (ty == Type::String || right.ty == Type::String) {
                Some("to build text from other values, write \"${value}\"".to_string())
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

    fn call(&mut self, name: &Ident, args: &[ast::Expr], span: Span) -> Expr {
        let mut args: Vec<Expr> = args.iter().map(|a| self.value(a)).collect();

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
            let arg = args.remove(0);
            if arg.ty == Type::Error {
                return error(span);
            }
            let (kind, ty) = match name.name.as_str() {
                "print" => (ExprKind::Print(Box::new(arg)), Type::Unit),
                "to_string" => (ExprKind::Format(vec![arg]), Type::String),
                "to_int" => {
                    self.expect_type(&arg, Type::Float, |d| d);
                    (ExprKind::ToInt(Box::new(arg)), Type::Int)
                }
                _ => {
                    self.expect_type(&arg, Type::Int, |d| d);
                    (ExprKind::ToFloat(Box::new(arg)), Type::Float)
                }
            };
            return Expr { kind, ty, span };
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
        if self.check_arg_count(
            name,
            args.len(),
            signature.params.len(),
            Some(signature.span),
        ) {
            for (arg, &want) in args.iter().zip(&signature.params) {
                self.expect_type(arg, want, |d| {
                    d.note(signature.span, "function defined here")
                });
            }
        }
        Expr {
            kind: ExprKind::Call(id, args),
            ty: signature.ret,
            span,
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
        (_, Type::String, _) => "convert it with `to_string(...)`".to_string(),
        _ => return None,
    })
}

/// The candidate nearest to `name`, if any is close enough to be a typo.
fn closest<'n>(name: &str, candidates: impl Iterator<Item = &'n str>) -> Option<&'n str> {
    let limit = if name.chars().count() < 4 { 1 } else { 2 };
    candidates
        .map(|c| (edit_distance(name, c), c))
        .filter(|&(distance, _)| distance <= limit)
        .min()
        .map(|(_, c)| c)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let substitute = diagonal + usize::from(ca != cb);
            diagonal = row[j + 1];
            row[j + 1] = substitute.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}
