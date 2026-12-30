//! Functions and types in C: what stands in `extern "SDL3" { ... }`, and `unsafe { ... }`.
//!
//! Nobody can check that C does what is declared. What can be checked is that there is a form for each value
//! that C knows as well.

use cns_syntax::ast::{self, Mode, TypeExpr};
use cns_syntax::{Diagnostic, Span};

use crate::check::{Checker, Signature, error};
use crate::hir::*;
use crate::types::{POINTER, Types};

impl Types<'_> {
    /// Whether only C knows what is in this type.
    pub fn is_in_c(&self, ty: Type) -> bool {
        matches!(ty, Type::Struct(id) if self.structs.get(id).is_some_and(|of| of.in_c))
    }

    /// Reports a type of C where a value would have to be of it.
    pub fn check_known(&self, ty: Type, span: Span, diags: &mut Vec<Diagnostic>) -> Type {
        if !self.is_in_c(ty) {
            return ty;
        }
        let name = self.name(ty);
        let message = format!("only C knows what is in `{name}`");
        let help = format!("a program can have a pointer to one: `{POINTER}<{name}>`");
        diags.push(Diagnostic::new("E0366", span, message, "there are no values of it").help(help));
        Type::Error
    }

    /// `Pointer<Window>`
    pub fn pointer_type(&mut self, ty: &TypeExpr, diags: &mut Vec<Diagnostic>) -> Type {
        let [item] = &ty.args[..] else {
            let message = format!("`{POINTER}` needs 1 type");
            let label = format!("{} given", ty.args.len());
            let help = format!("for example `{POINTER}<UInt8>`");
            diags.push(Diagnostic::new("E0304", ty.span, message, label).help(help));
            return Type::Error;
        };
        let item = self.resolve_any(item, diags);
        self.pointer(item, ty.span, diags)
    }

    /// Checks that C and this program mean the same by what a pointer refers to.
    pub fn check_behind(&self, item: Type, span: Span, diags: &mut Vec<Diagnostic>) {
        let is_known = match item {
            Type::Error | Type::Bool | Type::Pointer(_) => true,
            // `raw.at` can make each Pointer.
            Type::Param(_) if self.raw == Some(self.module) => true,
            _ => self.is_in_c(item) || self.has_memory(item),
        };
        if is_known {
            return;
        }
        let name = self.name(item);
        let message = format!("a {POINTER} cannot refer to {name}");
        let help = match item {
            Type::Param(_) => format!("ask for a type that has one: `<{name}: Layout>`"),
            _ => self.layout_help(item),
        };
        let label = match item {
            Type::Param(_) => "not every type has a form in memory that others know",
            _ => "C keeps it in another way, or not at all",
        };
        diags.push(Diagnostic::new("E0366", span, message, label).help(help));
    }

    /// Whether this is a number or has a `Layout`. Unlike `memory`, this can be asked before that is known.
    pub fn has_memory(&self, ty: Type) -> bool {
        match ty {
            Type::Param(id) => self.params[id].allows(Constraint::Layout),
            Type::Struct(_) => self.asks_for(ty, Constraint::Layout).is_some(),
            Type::Array(id) => self.has_memory(self.arrays[id].item),
            _ => self.memory(ty).is_some(),
        }
    }

    /// What C gets for a value of this type.
    fn passed(&self, ty: Type) -> Option<Passed> {
        match ty {
            Type::Int | Type::Small(_) | Type::Float | Type::Float32 | Type::Bool => {
                Some(Passed::Itself)
            }
            Type::Pointer(_) => Some(Passed::Itself),
            Type::Enum(id) if self.enums[id].kind == EnumKind::Option => {
                // There is a pointer to nothing, but no such number.
                let inner = self.enums[id].variants[0].payload[0];
                let is_pointer = matches!(inner, Type::Pointer(_));
                let is_other = matches!(self.passed(inner), Some(Passed::Pointer | Passed::Func));
                match is_pointer {
                    true => Some(Passed::Itself),
                    false => is_other.then_some(Passed::Maybe),
                }
            }
            Type::String | Type::Bytes => Some(Passed::Pointer),
            Type::Func(_) => Some(Passed::Func),
            _ => self.has_memory(ty).then_some(Passed::Pointer),
        }
    }

    /// Whether a function in C can give this, or give it to a function that it calls back.
    fn comes_from_c(&self, ty: Type) -> bool {
        let text = |ty| ty == Type::String;
        match ty {
            Type::Enum(id) if self.enums[id].kind == EnumKind::Option => {
                let inner = self.enums[id].variants[0].payload[0];
                matches!(inner, Type::Pointer(_)) || text(inner)
            }
            Type::Unit => true,
            _ => text(ty) || self.passed(ty) == Some(Passed::Itself),
        }
    }

    /// Whether this can be behind a pointer that one side gets from the other in order to change it.
    fn can_change(&self, ty: Type) -> bool {
        let is_shared = matches!(ty, Type::String | Type::Bytes);
        matches!(self.passed(ty), Some(Passed::Itself | Passed::Pointer)) && !is_shared
    }

    /// Checks that C can call a function of this type. Gives nothing if so, or else what is wrong.
    fn no_callback(&self, id: FuncTypeId) -> Option<String> {
        let FuncType { params, ret, .. } = &self.functions[id];
        for &(mode, ty) in params {
            let name = self.name(ty);
            let fits = match mode {
                Mode::Read => self.comes_from_c(ty) || self.has_memory(ty),
                Mode::Mut => self.can_change(ty),
                Mode::Take => false,
            };
            if !fits && ty != Type::Error {
                return Some(match mode {
                    Mode::Read => format!("C cannot give {name} to it"),
                    Mode::Mut => format!("C cannot give it {name} to change"),
                    Mode::Take => "C gives nothing away, so there can be no `take`".to_string(),
                });
            }
        }
        // A text would have to be freed by somebody.
        let holds_text = |ty: Type| match ty {
            Type::Enum(id) => self.enums[id].variants[0].payload == [Type::String],
            _ => ty == Type::String,
        };
        let fits = *ret == Type::Error || self.comes_from_c(*ret) && !holds_text(*ret);
        (!fits).then(|| {
            format!(
                "C cannot do anything with the {} that it gives",
                self.name(*ret)
            )
        })
    }

    /// What to do instead of passing a value of this type to C, or getting one from there.
    fn c_help(&self, ty: Type) -> String {
        match ty {
            Type::Enum(id) if self.enums[id].kind == EnumKind::Option => {
                "of these, C knows `Option<Pointer<...>>` and others that it gets as a pointer; \
                 `None` is a pointer to nothing"
                    .to_string()
            }
            Type::Struct(_) | Type::Array(_) => self.layout_help(ty),
            Type::Enum(_) => "pass a number, such as an Int32".to_string(),
            Type::List(id) => match self.lists[id].item {
                Type::Small(Whole::UInt8) => "`.to_bytes()` makes Bytes of it, which C can get".to_string(),
                _ => self.layout_help(ty),
            },
            Type::Decimal | Type::Date | Type::Time | Type::Duration => self.layout_help(ty),
            _ => "C knows numbers, Bool, String, Bytes, functions, a Pointer, structs with a `Layout` and \
                  arrays of these"
                .to_string(),
        }
    }

    /// Checks the types in the declaration of a function in C.
    pub fn check_external(
        &self,
        func: &ast::Func,
        params: &[(Mode, Type)],
        ret: Type,
        diags: &mut Vec<Diagnostic>,
    ) {
        let name = &func.name;
        if name.name == "main" {
            let message = "`main` cannot be in C";
            let label = "the program starts at its own `main`";
            diags.push(Diagnostic::new("E0366", name.span, message, label));
        }
        if name.name.starts_with("cns_") {
            let message = format!("`{}` cannot be the name of a function in C", name.name);
            let label = "names that start with `cns_` belong to `cns` itself";
            diags.push(Diagnostic::new("E0366", name.span, message, label));
        }
        for (written, &(mode, ty)) in func.params.iter().zip(params) {
            if ty == Type::Error {
                continue;
            }
            let shown = self.name(ty);
            let passed = self.passed(ty);
            let (message, label, help) = match (mode, passed) {
                (Mode::Take, _) => (
                    "a function in C cannot take anything".to_string(),
                    "it is freed as if C had only read it".to_string(),
                    "leave out `take`".to_string(),
                ),
                (_, None) => (
                    format!("C cannot get {shown}"),
                    "there is no form for this in C".to_string(),
                    self.c_help(ty),
                ),
                (_, Some(Passed::Func | Passed::Maybe)) if self.callback(ty).is_some() => {
                    let wrong = self.callback(ty).and_then(|id| self.no_callback(id));
                    let Some(wrong) = wrong.filter(|_| mode == Mode::Read) else {
                        if mode == Mode::Mut {
                            self.never_changed(&shown, written.ty.span, diags);
                        }
                        continue;
                    };
                    (
                        "C cannot call such a function".to_string(),
                        wrong,
                        "a function that C calls gets numbers, Bool, String, a Pointer, or a struct \
                         with a `Layout`; it gives a number, a Bool, a Pointer or nothing"
                            .to_string(),
                    )
                }
                (Mode::Mut, _) if !self.can_change(ty) => {
                    self.never_changed(&shown, written.ty.span, diags);
                    continue;
                }
                _ => continue,
            };
            diags.push(Diagnostic::new("E0366", written.ty.span, message, label).help(help));
        }
        let Some(written) = &func.ret else { return };
        if ret != Type::Error && !self.comes_from_c(ret) {
            let shown = self.name(ret);
            let message = format!("a function in C cannot give {shown}");
            let label = "there is no form for this in C";
            let help = match self.has_memory(ret) {
                true => format!(
                    "if it gives a pointer to one, write `{POINTER}<{shown}>`; if it gets one to change, use a \
                     parameter with `mut`"
                ),
                false => "it can give a number, a Bool, a String, a Pointer, an Option of the last two, or \
                          nothing"
                    .to_string(),
            };
            diags.push(Diagnostic::new("E0366", written.span, message, label).help(help));
        }
    }

    /// The type of functions that this is, or that can be in it.
    fn callback(&self, ty: Type) -> Option<FuncTypeId> {
        match ty {
            Type::Func(id) => Some(id),
            Type::Enum(id) if self.enums[id].kind == EnumKind::Option => {
                match self.enums[id].variants[0].payload[0] {
                    Type::Func(id) => Some(id),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn never_changed(&self, shown: &str, span: Span, diags: &mut Vec<Diagnostic>) {
        let message = format!("C cannot change {shown}");
        let help = "with `mut`, it can change numbers, a Bool, a Pointer, a struct with a `Layout`, and an \
                    Array; for a text, pass an `Array<UInt8, 256>`, and look for the zero at its end";
        let label = "it only gets a copy, or a pointer to what others use too";
        diags.push(Diagnostic::new("E0366", span, message, label).help(help));
    }
}

/// How a value goes to C.
#[derive(Clone, Copy, PartialEq)]
enum Passed {
    /// A number, or a pointer that came from C.
    Itself,
    /// A pointer to it.
    Pointer,
    /// The address of a function.
    Func,
    /// A pointer to it, or to nothing.
    Maybe,
}

impl Checker<'_, '_> {
    /// Checks that a call to a function in C is in `unsafe`.
    pub fn check_unsafe(&mut self, signature: &Signature, name: &str, span: Span) {
        if !signature.in_c {
            return;
        }
        if self.is_in_unsafe() {
            return;
        }
        let message = format!("`{name}` is in C, and nobody can check what it does");
        let help =
            "if it is declared and used as it has to be, write `unsafe { ... }` around the call";
        self.diags.push(
            Diagnostic::new("E0367", span, message, "not in `unsafe`")
                .note(signature.span, "declared here")
                .help(help),
        );
    }

    /// Whether something that needs `unsafe` is in it.
    pub fn is_in_unsafe(&mut self) -> bool {
        let around = self.unsafes.last_mut();
        around.map(|is_needed| *is_needed = true).is_some()
    }

    /// Checks what is in `unsafe`.
    fn in_unsafe<T>(&mut self, span: Span, check: impl FnOnce(&mut Self) -> T) -> T {
        self.unsafes.push(false);
        let before = self.diags.len();
        let checked = check(self);
        let is_needed = self.unsafes.pop() == Some(true);
        if !is_needed && self.diags.len() == before {
            let end = span.start + "unsafe".len() as u32;
            let message = "nothing in this `unsafe` needs it";
            let label = "there is no call to C in it, no port, and nothing with raw memory";
            let help = "leave out `unsafe`, so that whoever looks for a mistake in memory does not look here";
            let diag = Diagnostic::new("E0368", Span { end, ..span }, message, label);
            self.diags.push(diag.help(help));
        }
        checked
    }

    /// `unsafe { ... }` where no value is needed.
    pub fn unsafe_stmt(&mut self, block: &ast::Block, span: Span) -> StmtKind {
        // A block of its own, in which names end.
        let otherwise = self.in_unsafe(span, |all| all.block(block));
        StmtKind::If {
            arms: Vec::new(),
            otherwise,
        }
    }

    /// `unsafe { ... }` for a value.
    pub fn unsafe_value(&mut self, block: &ast::Block, want: Option<Type>, span: Span) -> Expr {
        self.in_unsafe(span, |all| match &block.stmts[..] {
            [only] => match &only.kind {
                ast::StmtKind::Expr(value) => all.expr(value, want),
                ast::StmtKind::If(found) => all.if_expr(found, want, only.span),
                _ => all.no_value_in(block),
            },
            _ => all.no_value_in(block),
        })
    }

    fn no_value_in(&mut self, block: &ast::Block) -> Expr {
        self.block(block);
        let message = "this block does not produce a value";
        let help = "write only the value in it: `let ok = unsafe { start() }`";
        let diag = Diagnostic::new("E0329", block.span, message, "a value is needed here");
        self.diags.push(diag.help(help));
        error(block.span)
    }
}
