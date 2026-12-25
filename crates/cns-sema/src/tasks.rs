//! Tasks: starting them, waiting for them, and keeping them in their scope.

use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, Span};

use crate::check::{Checker, error};
use crate::hir::*;

#[derive(Clone, Copy, PartialEq)]
enum TaskMethod {
    Wait,
    WaitAtMost,
    Cancel,
}

const METHODS: &[(&str, TaskMethod)] = &[
    ("wait", TaskMethod::Wait),
    ("wait_at_most", TaskMethod::WaitAtMost),
    ("cancel", TaskMethod::Cancel),
];

const STORE_FIRST: &str =
    "store the task first, as in `let task = spawn load(id)`; then write `task.wait()`";

/// True if this does something with the result of a call that a task cannot do,
/// as in `spawn load(id).wait()` or `spawn load(id)?`.
fn uses_result(expr: &ast::Expr) -> bool {
    let inner = match &expr.kind {
        ast::ExprKind::Try(inner) => inner,
        ast::ExprKind::MethodCall { base, name, .. }
            if METHODS.iter().any(|(known, _)| *known == name.name) =>
        {
            base
        }
        _ => return false,
    };
    matches!(
        inner.kind,
        ast::ExprKind::Call { .. } | ast::ExprKind::MethodCall { .. }
    )
}

impl Checker<'_, '_> {
    /// `spawn call`
    pub fn spawn(&mut self, call: &ast::Expr, want: Option<Type>, span: Span) -> Expr {
        if self.task_scopes.is_empty() {
            let message = "`spawn` needs a `scope` around it";
            self.diags.push(
                Diagnostic::new("E0346", span, message, "nothing would wait for this task")
                    .help("write `scope { ... }` around the tasks, in this function"),
            );
        }
        let want = want.and_then(|ty| self.task_result(ty));
        let before = self.diags.len();
        let checked = self.expr(call, want);
        let early = uses_result(call);
        if checked.ty == Type::Error {
            if early && let Some(diag) = self.diags[before..].last_mut() {
                diag.help = Some(STORE_FIRST.to_string());
            }
            return error(span);
        }
        let ExprKind::Call(func, args) = checked.kind else {
            let message = "only a call of a function can be a task";
            let help = match early {
                true => STORE_FIRST,
                false => "put this in a function, and spawn that",
            };
            self.diags
                .push(Diagnostic::new("E0347", call.span, message, "not such a call").help(help));
            return error(span);
        };
        let mut values = Vec::new();
        for arg in args {
            let value = match arg {
                Arg::Value(value) => value,
                Arg::Mut(target) => {
                    let text = self.text(&target);
                    let message = format!("a task cannot change `{text}`");
                    let label = "could change while others use it";
                    self.diags
                        .push(Diagnostic::new("E0348", target.span, message, label).help(
                            "let the function `take` the value and return the changed one, \
                             which `wait()` then gives",
                        ));
                    continue;
                }
            };
            if self.types.holds_task(value.ty) {
                self.leaves_scope(value.span, "given to another task", "give it the result");
            } else if matches!(value.kind, ExprKind::Place(_)) || value.is_borrowed() {
                // The function only reads it, so the task would get a copy.
                self.check_copied(value.ty, value.span);
            }
            values.push(value);
        }
        let ty = self.types.task(checked.ty, span, self.diags);
        Expr {
            kind: ExprKind::Spawn(func, values),
            ty,
            span,
        }
    }

    /// `task.wait()` and the others
    pub fn task_method(
        &mut self,
        task: Expr,
        result: Type,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Expr {
        let known = self.known_method(task.ty, METHODS, name, args);
        let task = self.consume(task);
        let given = args.iter();
        let given = given.map(|arg| self.value(&arg.expr, Some(Type::Duration)));
        let mut given: Vec<Expr> = given.collect();
        let Some(method) = known else {
            return error(span);
        };
        let wanted = usize::from(method == TaskMethod::WaitAtMost);
        if !self.check_arg_count(name, args.len(), wanted, None) {
            return error(span);
        }
        let task = Box::new(task);
        let (kind, ty) = match method {
            TaskMethod::Wait => (ExprKind::Wait(task), result),
            TaskMethod::Cancel => (ExprKind::Cancel(task), Type::Unit),
            TaskMethod::WaitAtMost => {
                let duration = given.remove(0);
                self.expect_type(&duration, Type::Duration, |d| d);
                let ty = match result {
                    Type::Unit => Type::Bool,
                    _ => self.types.option(result, span, self.diags),
                };
                (ExprKind::WaitAtMost(task, Box::new(duration)), ty)
            }
        };
        Expr { kind, ty, span }
    }

    /// `tasks.wait_all()` and `tasks.wait_all_ok()`, on a List of `item`.
    pub fn wait_for_all(
        &mut self,
        tasks: Expr,
        on: Method,
        item: Type,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Expr {
        let tasks = self.consume(tasks);
        let args = self.method_args(name, args, &[]);
        if !self.check_items(on, item, name) {
            return error(span);
        }
        let result = match item {
            Type::Task(id) => self.types.tasks[id].result,
            _ => return error(span),
        };
        let ty = if on == Method::WaitAllOk {
            let (value, failure) = (self.payload(result, 0), self.payload(result, 1));
            let (Some(value), Some(failure)) = (value, failure) else {
                return error(span);
            };
            let values = self.types.list(value, span, self.diags);
            self.types.result(values, failure, span, self.diags)
        } else if result == Type::Unit {
            Type::Unit
        } else {
            self.types.list(result, span, self.diags)
        };
        if !self.check_arg_count(name, args.len(), 0, None) {
            return error(span);
        }
        let base = Box::new(tasks);
        Expr {
            kind: ExprKind::Method { on, base, args },
            ty,
            span,
        }
    }

    /// What a Task gives, if this is one and it gives something.
    pub fn task_result(&self, ty: Type) -> Option<Type> {
        match ty {
            Type::Task(id) => Some(self.types.tasks[id].result).filter(|&ty| ty != Type::Unit),
            _ => None,
        }
    }

    fn leaves_scope(&mut self, span: Span, label: &str, instead: &str) {
        let message = "a Task has to stay in its scope";
        self.diags.push(
            Diagnostic::new("E0349", span, message, label)
                .help(format!("wait for it first, and {instead}")),
        );
    }

    /// Checks a value that a function returns, which leaves all scopes.
    pub fn check_returned(&mut self, ty: Type, span: Span) {
        if !self.task_scopes.is_empty() && self.types.holds_task(ty) {
            self.leaves_scope(span, "returned from the scope", "return the result");
        }
    }

    /// Checks that a variable that changes cannot be a way out of the scope.
    /// `text` is how the source refers to it.
    pub fn check_stays(&mut self, local: LocalId, text: &str, span: Span) {
        let Some(&(outer, opened)) = self.task_scopes.last() else {
            return;
        };
        let ty = self.locals[local].ty;
        if local >= outer || !self.types.holds_task(ty) {
            return;
        }
        let name = self.locals[local].name.clone();
        let declared = self.locals[local].span;
        let message = format!("cannot change `{text}` in this scope, because it can hold a Task");
        self.diags.push(
            Diagnostic::new("E0349", span, message, "a Task has to stay in its scope")
                .note(declared, format!("`{name}` is from outside"))
                .note(opened, "the scope starts here")
                .help("declare the variable inside the scope"),
        );
    }

    /// Reports a copy of something that has only one owner.
    pub fn check_copied(&mut self, ty: Type, span: Span) -> bool {
        let Some(what) = self.types.only_one(ty) else {
            return true;
        };
        let help = match what {
            OnlyOne::Task => "only one place can wait for a task; copy its result instead",
            OnlyOne::Transaction => {
                "only one place can end a transaction; a function can use it without a copy, or \
                 `take` it"
            }
        };
        self.diags.push(
            Diagnostic::new(
                "E0350",
                span,
                format!("{} cannot be copied", what.name()),
                format!("this is {}", self.types.name(ty)),
            )
            .help(help),
        );
        false
    }

    /// Reports the Results that nobody looks at, because their task is in a
    /// variable that is never used.
    pub fn check_forgotten(&mut self) {
        // This was reported with the function as written.
        if self.origin.is_some() {
            return;
        }
        for (id, local) in self.locals.iter().enumerate() {
            let result = self.task_result(local.ty);
            let is_result = result.is_some_and(|ty| self.enum_kind(ty) == Some(EnumKind::Result));
            if !is_result
                || local.name == "_"
                || self.used.contains(&id)
                || !matches!(local.binding, Binding::Let | Binding::Var)
            {
                continue;
            }
            let name = &local.name;
            self.diags.push(
                Diagnostic::new(
                    "E0326",
                    local.span,
                    format!("the Result of `{name}` is ignored"),
                    "it may be an error",
                )
                .help(format!(
                    "wait for it with `{name}.wait()`, or write `let _ = spawn ...`"
                )),
            );
        }
    }
}
