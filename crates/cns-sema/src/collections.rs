//! Lists and maps: literals, elements, methods, and loops over them.

use std::collections::HashMap;

use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, Span};

use crate::check::{Checker, error};
use crate::enums::GET_IT_OUT;
use crate::hir::*;
use crate::names::closest;
use crate::natives::float_help;
use crate::types::twice;

/// Those without a `Method` are functions in `std/lists`.
const LIST_METHODS: &[(&str, Option<Method>)] = &[
    ("len", Some(Method::Len)),
    ("get", Some(Method::Get)),
    ("push", Some(Method::Push)),
    ("insert", Some(Method::Insert)),
    ("pop", Some(Method::Pop)),
    ("remove", Some(Method::RemoveAt)),
    ("contains", None),
    ("slice", None),
    ("add", None),
    ("sort", Some(Method::Sort)),
    ("join", Some(Method::Join)),
    ("wait_all", Some(Method::WaitAll)),
    ("wait_all_ok", Some(Method::WaitAllOk)),
];
const MAP_METHODS: &[(&str, Option<Method>)] = &[
    ("len", Some(Method::Len)),
    ("get", Some(Method::Get)),
    ("has", Some(Method::Has)),
    ("remove", Some(Method::RemoveKey)),
    ("keys", Some(Method::Keys)),
    ("values", Some(Method::Values)),
];
pub fn is_list_method(name: &str) -> bool {
    LIST_METHODS.iter().any(|(known, _)| *known == name)
}

/// Only for `std/lists` itself.
const HIDDEN_METHODS: &[(&str, Option<Method>)] = &[
    ("len", Some(Method::Len)),
    ("push", Some(Method::Push)),
    ("take_out", Some(Method::TakeOut)),
];

impl Checker<'_, '_> {
    /// What selects an element of a List, Array or Map, and the type of the elements.
    fn element_types(&self, ty: Type) -> Option<(Type, Type)> {
        match ty {
            Type::Bytes => Some((Type::Int, Type::Int)),
            Type::List(id) => Some((Type::Int, self.types.lists[id].item)),
            Type::Array(id) => Some((Type::Int, self.types.arrays[id].item)),
            Type::Map(id) => {
                let map = &self.types.maps[id];
                Some((map.key, map.value))
            }
            _ => None,
        }
    }

    /// Reports that the type of an empty literal is not known. `want` may still
    /// be some other type.
    pub fn unknown_type(
        &mut self,
        what: &str,
        example: &str,
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        match want {
            Some(Type::Error) => {}
            Some(other) => {
                let other = self.types.name(other);
                self.diags.push(Diagnostic::new(
                    "E0310",
                    span,
                    format!("expected {other}, found {what}"),
                    format!("this is {what}"),
                ));
            }
            None => self.diags.push(
                Diagnostic::new(
                    "E0323",
                    span,
                    format!("the type of {what} is not known here"),
                    "could hold anything",
                )
                .help(format!("write the type, as in `var items: {example}`")),
            ),
        }
        error(span)
    }

    /// Checks one of the values in a literal. The first one settles the type if
    /// the surroundings did not.
    fn item(&mut self, item: &ast::Expr, ty: &mut Option<Type>) -> Expr {
        let value = self.value(item, *ty);
        let value = self.consume(value);
        match *ty {
            Some(ty) => self.expect_type(&value, ty, |d| d),
            None => *ty = Some(value.ty).filter(|&ty| ty != Type::Error),
        }
        value
    }

    /// `[1, 2, 3]`, which is an Array if one is needed.
    pub fn list(&mut self, items: &[ast::Expr], want: Option<Type>, span: Span) -> Expr {
        let array = match want {
            Some(ty @ Type::Array(id)) => Some((ty, id)),
            _ => None,
        };
        let mut item_ty = match want {
            Some(Type::List(id)) => Some(self.types.lists[id].item),
            Some(Type::Array(id)) => Some(self.types.arrays[id].item),
            // After a mistake elsewhere, not knowing the type is not another one.
            Some(Type::Error) => Some(Type::Error),
            _ => None,
        };
        if items.is_empty() && item_ty.is_none() {
            return self.unknown_type("an empty List", "List<Int> = []", want, span);
        }
        // An item such as `None` goes last, so that the others can tell what it is.
        let (last, first): (Vec<_>, Vec<_>) =
            (0..items.len()).partition(|&i| item_ty.is_none() && self.leaves_open(&items[i]));
        let mut checked: Vec<Option<Expr>> = items.iter().map(|_| None).collect();
        for i in first.into_iter().chain(last) {
            checked[i] = Some(self.item(&items[i], &mut item_ty));
        }
        let items: Vec<Expr> = checked.into_iter().flatten().collect();
        if let Some((_, id)) = array {
            self.check_size(id, items.len(), span);
        }
        let ty = match (array, item_ty) {
            (Some((ty, _)), _) => ty,
            (None, Some(item)) => self.types.list(item, span, self.diags),
            (None, None) => Type::Error,
        };
        Expr {
            kind: ExprKind::List(items),
            ty,
            span,
        }
    }

    pub fn map(
        &mut self,
        entries: &[(ast::Expr, ast::Expr)],
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let (mut key_ty, mut value_ty) = match want {
            Some(ty @ Type::Map(_)) => self.element_types(ty).unzip(),
            Some(Type::Error) => (Some(Type::Error), Some(Type::Error)),
            _ => (None, None),
        };
        if entries.is_empty() && key_ty.is_none() {
            return self.unknown_type("an empty Map", "Map<String, Int> = [:]", want, span);
        }
        let mut checked = Vec::new();
        let mut seen: HashMap<String, Span> = HashMap::new();
        for (key, value) in entries {
            let key = self.item(key, &mut key_ty);
            let literal = match &key.kind {
                ExprKind::Int(n) => Some(n.to_string()),
                ExprKind::Bool(b) => Some(b.to_string()),
                ExprKind::Str(s) => Some(format!("\"{}\"", s.escape_debug())),
                _ => None,
            };
            if let Some(name) = literal {
                let span = key.span;
                if let Some(first) = seen.insert(name.clone(), span) {
                    self.diags.push(twice("key", &Ident { name, span }, first));
                }
            }
            checked.push((key, self.item(value, &mut value_ty)));
        }
        let ty = match (key_ty, value_ty) {
            (Some(key), Some(value)) => self.types.map(key, value, span, self.diags),
            _ => Type::Error,
        };
        Expr {
            kind: ExprKind::Map(checked),
            ty,
            span,
        }
    }

    /// `base[key]`. If `base` is only a name, that is the `name`.
    pub fn element(&mut self, base: Expr, name: Option<&str>, key: &ast::Expr, span: Span) -> Expr {
        let types = self.element_types(base.ty);
        let key = self.value(key, types.map(|(key, _)| key));
        let Some((key_ty, ty)) = types else {
            if base.ty != Type::Error {
                let name = self.types.name(base.ty);
                let mut diag = Diagnostic::new(
                    "E0331",
                    base.span,
                    format!("{name} has no elements"),
                    "`[...]` works on List, Array, Map and Bytes",
                );
                if base.ty == Type::String {
                    diag = diag.help("take a part with `.slice(start, end)`, or use `.chars()`");
                }
                self.diags.push(diag);
            }
            return error(span);
        };
        self.expect_type(&key, key_ty, |d| d);
        if ty == Type::Error {
            return error(span);
        }
        self.check_position(&base, name, &key);
        if base.ty == Type::Bytes {
            let kind = ExprKind::Native(Native::ByteAt, vec![base, key]);
            return Expr { kind, ty, span };
        }
        let element = Element {
            of: base,
            key,
            path: Vec::new(),
        };
        Expr {
            kind: ExprKind::Element(Box::new(element)),
            ty,
            span,
        }
    }

    pub fn method(
        &mut self,
        base: Expr,
        name: &Ident,
        args: &[ast::Arg],
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        if let Some(declared) = self.types.declared_type(base.ty) {
            return self.declared_method(base, declared, name, args, want, span);
        }
        if let Type::Array(id) = base.ty {
            return self.array_method(base, id, name, args, span);
        }
        if let Type::Pointer(id) = base.ty {
            return self.pointer_method(base, id, name, args, span);
        }
        if let Type::Object(class) = base.ty {
            return self.object_method(base, class, name, args, span);
        }
        if let Type::Named(kind) = base.ty {
            return self.kind_method(base, kind, name, args, span);
        }
        if base.ty == Type::Rid {
            return self.rid_method(base, name, args, span);
        }
        if let Type::Param(id) = base.ty {
            return self.param_method(base, id, name, args, want, span);
        }
        let base = match self.native_method(base, name, args, span) {
            Ok(result) => return result,
            Err(base) => base,
        };
        if let ("to_bytes", Type::List(id)) = (name.name.as_str(), base.ty) {
            return self.bytes_of(base, self.types.lists[id].item, name, args, span);
        }
        let methods = match base.ty {
            Type::List(_) if self.forms.lists == Some(self.types.module) => HIDDEN_METHODS,
            Type::List(_) => LIST_METHODS,
            Type::Map(_) => MAP_METHODS,
            Type::Task(id) => {
                let result = self.types.tasks[id].result;
                return self.task_method(base, result, name, args, span);
            }
            Type::Channel(id) => {
                let item = self.types.channels[id].item;
                return self.channel_method(base, item, name, args, span);
            }
            _ => {
                for arg in args {
                    self.value(&arg.expr, None);
                }
                if base.ty != Type::Error {
                    let help = float_help(base.ty, &name.name, self.types);
                    let other = || match self.enum_kind(base.ty) {
                        Some(EnumKind::Option | EnumKind::Result) => GET_IT_OUT.to_string(),
                        _ => format!("write a function: `{}(value)`", name.name),
                    };
                    self.diags.push(
                        Diagnostic::new(
                            "E0206",
                            name.span,
                            format!("{} has no methods", self.types.name(base.ty)),
                            "called like a method",
                        )
                        .help(help.unwrap_or_else(other)),
                    );
                }
                return error(span);
            }
        };
        let Some(on) = self.known_method(base.ty, methods, name, args) else {
            return error(span);
        };

        let Some((key, item)) = self.element_types(base.ty) else {
            return error(span);
        };
        // A type with an order of its own is sorted by a function too.
        let on = on.filter(|on| *on != Method::Sort || !self.types.is_ordered(item));
        let Some(on) = on else {
            return self.list_function(base, item, name, args, want, span);
        };
        if let Method::WaitAll | Method::WaitAllOk = on {
            return self.wait_for_all(base, on, item, name, args, span);
        }
        let params: &[Type] = match on {
            Method::Len | Method::Pop | Method::Sort | Method::Keys | Method::Values => &[],
            Method::Get | Method::Has | Method::RemoveAt | Method::RemoveKey | Method::TakeOut => {
                &[key]
            }
            Method::Push => &[item],
            Method::Insert => &[key, item],
            Method::Join => &[Type::String],
            Method::WaitAll | Method::WaitAllOk => unreachable!("checked before"),
            Method::ToList => unreachable!("only on an Array"),
            Method::Send | Method::Receive | Method::Close => {
                unreachable!("not on a List or Map")
            }
        };
        let values = self.method_args(name, args, params);
        if on.changes() {
            self.check_target(&base, name, "changed by this method");
        }
        self.check_items(on, item, name);
        if on == Method::Values && !self.check_copied(item, name.span) {
            return error(span);
        }
        if !self.check_arg_count(name, args.len(), params.len(), None) {
            return error(span);
        }
        let ty = match on {
            Method::Len => Type::Int,
            Method::Has => Type::Bool,
            Method::Push | Method::Insert | Method::Sort => Type::Unit,
            Method::Join => Type::String,
            Method::RemoveAt | Method::TakeOut => item,
            Method::Get | Method::Pop | Method::RemoveKey => {
                self.types.option(item, span, self.diags)
            }
            Method::Keys => self.types.list(key, span, self.diags),
            Method::Values => self.types.list(item, span, self.diags),
            _ => return error(span),
        };
        Expr {
            kind: ExprKind::Method {
                on,
                base: Box::new(base),
                args: values,
            },
            ty,
            span,
        }
    }

    /// `list.to_bytes()`.
    fn bytes_of(
        &mut self,
        base: Expr,
        item: Type,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Expr {
        self.method_args(name, args, &[]);
        if ![Type::Small(Whole::UInt8), Type::Error].contains(&item) {
            let message = format!("a List of {} is not made of bytes", self.types.name(item));
            let label = "not for these elements";
            self.diags.push(
                Diagnostic::new("E0345", name.span, message, label)
                    .help("this works on a List<UInt8>; `to_uint8(...)` makes one of an Int"),
            );
            return error(span);
        }
        if !self.check_arg_count(name, args.len(), 0, None) {
            return error(span);
        }
        Expr {
            kind: ExprKind::Native(Native::ListToBytes, vec![base]),
            ty: Type::Bytes,
            span,
        }
    }

    /// Calls the function in `std/lists` that does what this method says.
    fn list_function(
        &mut self,
        base: Expr,
        item: Type,
        name: &Ident,
        args: &[ast::Arg],
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let fits = match name.name.as_str() {
            "contains" if !self.types.allows(item, Constraint::Equal) => {
                let message = format!("a List of {} cannot be searched", self.types.name(item));
                let help = self.types.constraint_help(item, Constraint::Equal);
                let help = help.unwrap_or_else(|| match self.types.could_be_plain(item) {
                    true => self.types.plain_help(item),
                    false => "`contains` compares with `==`, which this type does not have; \
                              compare what matters in a loop"
                        .to_string(),
                });
                let label = "not for these elements";
                self.diags
                    .push(Diagnostic::new("E0345", name.span, message, label).help(help));
                false
            }
            "slice" => self.check_copied(item, name.span),
            _ => true,
        };
        let index = self.forms.in_lists(&name.name).filter(|_| fits);
        let Some(index) = index else {
            for arg in args {
                self.value(&arg.expr, None);
            }
            return error(span);
        };
        let before = self.diags.len();
        let func = (index, &self.signatures[index]);
        let ty = base.ty;
        let called = self.call_declared(func, name, Some((base, ty)), args, want, span);
        let is_one = format!("found {}", self.types.name(item));
        for diag in &mut self.diags[before..] {
            // Nobody has to know that there is such a function.
            diag.notes.retain(|(at, _)| *at != func.1.span);
            if name.name == "add" && diag.code == "E0310" && diag.message.ends_with(&is_one) {
                diag.help = Some("`push` adds one element".to_string());
            }
        }
        called
    }

    /// Checks that the elements of a List can do what one of its methods needs.
    pub fn check_items(&mut self, on: Method, item: Type, name: &Ident) -> bool {
        let (fits, message, help) = match on {
            Method::Sort => (
                self.types.allows(item, Constraint::Sortable),
                format!("a List of {} has no order", self.types.name(item)),
                &*self.types.order_help(item),
            ),
            Method::Join => (
                matches!(item, Type::String | Type::Error),
                format!("a List of {} cannot be joined", self.types.name(item)),
                "`join` works on a List of String; add the text form of each element to one",
            ),
            Method::WaitAll | Method::WaitAllOk if !matches!(item, Type::Task(_)) => (
                item == Type::Error,
                format!("a List of {} has no tasks", self.types.name(item)),
                "this waits for the tasks in a List of Task",
            ),
            Method::WaitAllOk => (
                self.task_result(item).is_some_and(|ty| {
                    ty == Type::Error || self.enum_kind(ty) == Some(EnumKind::Result)
                }),
                "`wait_all_ok` needs tasks that give a Result".to_string(),
                "use `wait_all`, which works with all tasks",
            ),
            _ => return true,
        };
        if fits {
            return true;
        }
        let known = self.types.constraint_help(item, Constraint::Sortable);
        let known = known.filter(|_| on == Method::Sort);
        self.diags.push(
            Diagnostic::new("E0345", name.span, message, "not for these elements")
                .help(known.unwrap_or(help.to_string())),
        );
        false
    }

    /// Finds a built-in method, or reports that `ty` has no such method.
    pub fn known_method<M: Copy>(
        &mut self,
        ty: Type,
        methods: &[(&str, M)],
        name: &Ident,
        args: &[ast::Arg],
    ) -> Option<M> {
        let found = methods.iter().find(|(known, _)| *known == name.name);
        if let Some(&(_, on)) = found {
            return Some(on);
        }
        for arg in args {
            self.value(&arg.expr, None);
        }
        let names = || methods.iter().map(|&(known, _)| known);
        let help = float_help(ty, &name.name, self.types).unwrap_or_else(|| {
            match closest(&name.name, names()) {
                Some(similar) => format!("did you mean `{similar}`?"),
                None => format!("its methods: {}", names().collect::<Vec<_>>().join(", ")),
            }
        });
        self.diags.push(
            Diagnostic::new(
                "E0316",
                name.span,
                format!("{} has no method `{}`", self.types.name(ty), name.name),
                "unknown method",
            )
            .help(help),
        );
        None
    }

    /// Checks the arguments of a built-in method, but not how many there are.
    pub fn method_args(&mut self, name: &Ident, args: &[ast::Arg], params: &[Type]) -> Vec<Expr> {
        let mut values = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let want = params.get(i).copied();
            let value = self.value(&arg.expr, want);
            if arg.mutable {
                self.not_changed(name, value.span, None);
            }
            let value = self.consume(value);
            if let Some(want) = want {
                self.expect_type(&value, want, |d| d);
            }
            values.push(value);
        }
        values
    }

    /// Checks that `target` is a variable, or a part of one, that may change.
    pub fn check_target(&mut self, target: &Expr, func: &Ident, label: &str) {
        if let Some(place) = target.root() {
            let text = self.text(target);
            self.check_mutable(&place.clone(), &text, target.span, label);
        } else if target.ty != Type::Error {
            self.diags.push(
                Diagnostic::new(
                    "E0319",
                    target.span,
                    format!("`{}` needs a variable to change", func.name),
                    "this is only a value",
                )
                .help("store it with `var` first"),
            );
        }
    }

    /// The variables of a loop over `items`: for the position or key, and for
    /// the element. Names that are `_` are left out.
    pub fn loop_variables(
        &mut self,
        names: &[Ident],
        items: &Expr,
    ) -> (Option<LocalId>, Option<LocalId>) {
        if let Type::Channel(id) = items.ty {
            let item = self.types.channels[id].item;
            return (None, self.received(names, item));
        }
        let types = self.element_types(items.ty);
        if types.is_none() && items.ty != Type::Error {
            let mut diag = Diagnostic::new(
                "E0332",
                items.span,
                format!("cannot loop over {}", self.types.name(items.ty)),
                "`for` needs a List, an Array, a Map, a Channel, Bytes or a range",
            );
            if items.ty == Type::Int {
                diag = diag.help("to count, write a range: `for i in 0..n`");
            }
            if items.ty == Type::String {
                diag = diag.help("loop over its characters: `for c in text.chars()`");
            }
            self.diags.push(diag);
        }
        let (key_ty, item_ty) = types.unwrap_or((Type::Error, Type::Error));
        if let (Type::Map(_), [name]) = (items.ty, names) {
            self.diags.push(
                Diagnostic::new(
                    "E0332",
                    name.span,
                    "a loop over a Map needs two names",
                    "for the key or for the value?",
                )
                .help("write `for key, value in ...`, with `_` for one you do not need"),
            );
        }
        if let Type::Map(_) = items.ty {
            // The loop goes through these.
            self.types.list(key_ty, items.span, self.diags);
            self.types.list(item_ty, items.span, self.diags);
        }
        let (key, item) = match names {
            [key, item] => (Some(key), Some(item)),
            [item] => (None, Some(item)),
            _ => (None, None),
        };
        let mut declare = |name: Option<&Ident>, ty| {
            let name = name.filter(|name| name.name != "_")?;
            Some(self.declare(name, ty, Binding::Loop).local)
        };
        (declare(key, key_ty), declare(item, item_ty))
    }
}
