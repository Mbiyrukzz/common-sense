//! Programs for Godot: its classes as types, calls of their functions, and scripts, which are structs that Godot makes and calls.

use std::collections::{HashMap, HashSet};

use cns_godot::{Class, Classes, Function, GROUPS, Group, Kind, OBJECT, Param, Usual, Value};
use cns_syntax::ast::{self, Ident, Path};
use cns_syntax::{Diagnostic, GODOT, Program as Source, Span};

use crate::check::{Checker, Signature, error};
use crate::effects::{Use, What};
use crate::hir::*;
use crate::names::closest;
use crate::types::Types;

/// Makes an object. Godot has no function with this name, or the next one, that is called on a class.
const NEW: &str = "new";
/// Gives an object as one of this class, if it is that.
const FROM: &str = "from";

/// The type of what only Godot knows.
const RID: &str = "RID";
/// Whether all bits of another number are in this one.
const HAS: &str = "has";

/// What a program cannot have of Godot.
const NO_ADDRESS: &str = "only who extends Godot itself needs an address in C";
/// The enum and the structs in `std/godot.cns` for values that only Godot has like that.
const VARIANT: &str = "Variant";
const DICTIONARY: &str = "Dictionary";
const CALLABLE: &str = "Callable";
const SIGNAL: &str = "Signal";

/// Whether Godot counts who uses the objects of a class. All others are there until somebody frees them.
pub fn is_counted(class: ClassId) -> bool {
    Classes::all().get(class).is_counted
}

/// Why a program cannot name a class, and what to do instead.
fn refused(class: &Class) -> Option<(&'static str, &'static str, &'static str)> {
    if class.is_for_editor {
        let help = "a program runs in the game, where there is no editor";
        return Some(("is only in the editor of Godot", "not in a game", help));
    }
    None
}

impl Types<'_> {
    /// The classes of Godot, if this is its module.
    fn classes_in(&self, module: usize) -> Option<&'static Classes> {
        (Some(module) == self.godot).then(Classes::all)
    }

    /// What Godot has with this name, if this is its module: a class that a program can use, numbers that belong to no class, or an RID.
    pub fn godot_type(&self, module: usize, name: &str) -> Option<Type> {
        let classes = self.classes_in(module)?;
        if let Some(class) = classes.named(name) {
            let is_there = refused(classes.get(class)).is_none();
            return is_there.then_some(Type::Object(class));
        }
        if name == RID {
            return Some(Type::Rid);
        }
        classes.kind_named("", name).map(Type::Named)
    }

    /// The names of all these.
    pub fn godot_types(&self, module: usize) -> impl Iterator<Item = &'static str> + use<> {
        let classes = self.classes_in(module).into_iter();
        classes.flat_map(|all| {
            let classes = (0..all.count()).map(|id| all.get(id));
            let classes = classes.filter(|class| refused(class).is_none());
            let kinds = all.kinds().iter().filter(|kind| kind.class.is_empty());
            let others = kinds.map(|kind| kind.name).chain([RID]);
            classes.map(|class| class.name).chain(others)
        })
    }

    /// The numbers with this name in a class of Godot, or in one that it belongs to, as in `godot.Node.ProcessMode`.
    pub fn numbers_in(&self, module: usize, class: &str, name: &str) -> Option<Type> {
        let classes = self.classes_in(module)?;
        let found = match classes.named(class) {
            Some(id) => {
                let mut line = classes.line(id);
                line.find_map(|id| classes.kind_named(classes.get(id).name, name))
            }
            // Such as `Variant.Type`.
            None => classes.kind_named(class, name),
        };
        found.map(Type::Named)
    }

    /// The error if nothing has the name `module.class.name`.
    pub fn no_numbers_in(&self, index: usize, path: &Path, class: &Ident) -> Diagnostic {
        let name = &path.name;
        let module = path.module.as_ref().map_or("", |module| &module.name);
        let base = format!("{module}.{}", class.name);
        let found = self.classes_in(index).and_then(|classes| {
            let id = classes.named(&class.name)?;
            Some((classes, id))
        });
        let Some((classes, id)) = found else {
            let message = match self.public_type(index, &class.name) {
                Some(_) => format!("`{base}` has no types in it"),
                None => format!("module `{module}` has no `{}`", class.name),
            };
            let mut diag = Diagnostic::new("E0304", class.span, message, "not a class of Godot");
            if let Some(similar) = closest(&class.name, self.public_types(index)) {
                diag = diag.help(format!("did you mean `{module}.{similar}`?"));
            }
            return diag;
        };
        let message = format!("`{base}` has no type `{}`", name.name);
        let diag = Diagnostic::new("E0304", name.span, message, "not a type");
        let line: Vec<&str> = classes.line(id).map(|id| classes.get(id).name).collect();
        let kinds = classes.kinds().iter();
        let kinds = kinds.filter(|kind| line.contains(&kind.class));
        match closest(&name.name, kinds.map(|kind| kind.name)) {
            Some(similar) => diag.help(format!("did you mean `{base}.{similar}`?")),
            None => diag,
        }
    }

    /// What Godot has a name for: a number in a class and all that it belongs to, or in none. It has a type of its own if it is one of
    /// several.
    fn number(&self, class: Option<ClassId>, name: &str, span: Span) -> Option<Expr> {
        let number = Classes::all().number(class, name)?;
        Some(Expr {
            kind: ExprKind::Int(number.value),
            ty: number.kind.map_or(Type::Int, Type::Named),
            span,
        })
    }

    /// Such as `godot.KEY_SPACE`, if this is its module.
    pub fn godot_number(&self, module: usize, name: &str, span: Span) -> Option<Expr> {
        self.classes_in(module)?;
        self.number(None, name, span)
    }

    /// The names of all these.
    pub fn godot_numbers(&self, module: usize) -> impl Iterator<Item = &'static str> + use<> {
        let classes = self.classes_in(module).into_iter();
        classes.flat_map(|all| all.numbers_of(""))
    }

    /// Such as `godot.Node.ProcessMode` or `godot.Key`.
    pub fn kind_name(&self, kind: KindId) -> String {
        let Kind { class, name, .. } = Classes::all().kind(kind);
        let module = self.godot.map_or(GODOT, |godot| self.module_name(godot));
        match class.is_empty() {
            true => format!("{module}.{name}"),
            false => format!("{module}.{class}.{name}"),
        }
    }

    /// The same for an RID.
    pub fn rid_name(&self) -> String {
        let module = self.godot.map_or(GODOT, |godot| self.module_name(godot));
        format!("{module}.{RID}")
    }

    /// A number of this kind, as a program writes it.
    pub fn example(&self, kind: KindId) -> Option<String> {
        let found = Classes::all().kind(kind);
        let (name, _) = found.names.first()?;
        let base = self.kind_name(kind);
        // It is next to the name of the kind, and not in it.
        let base = base.rsplit_once('.').map_or("", |(base, _)| base);
        let base = match Classes::all().named(found.class) {
            // These are in no class, although their kind has a name with two parts, such as `Variant.Type`.
            None if !found.class.is_empty() => base.rsplit_once('.').map_or("", |(base, _)| base),
            _ => base,
        };
        Some(format!("{base}.{name}"))
    }

    /// Such as `godot.Node3D`.
    pub fn class_name(&self, class: ClassId) -> String {
        let module = self.godot.map_or(GODOT, |godot| self.module_name(godot));
        format!("{module}.{}", Classes::all().get(class).name)
    }

    /// The error for a class that Godot has, but that a program cannot use.
    pub fn refused_class(&self, index: usize, module: &Ident, name: &Ident) -> Option<Diagnostic> {
        let classes = self.classes_in(index)?;
        let (why, label, help) = refused(classes.get(classes.named(&name.name)?))?;
        let message = format!("`{}.{}` {why}", module.name, name.name);
        Some(Diagnostic::new("E0369", name.span, message, label).help(help))
    }

    /// The error for a class that is used like a struct, as in `godot.Node3D { }`.
    pub fn class_as_struct(&self, path: &Path, class: ClassId) -> Diagnostic {
        let message = format!("`{path}` is a class of Godot, not a struct");
        let mut diag = Diagnostic::new("E0304", path.span(), message, "has no fields");
        diag.help = self.making(class);
        diag
    }

    /// How to get an object of a class, if a program can make one or there is only this one.
    pub fn making(&self, class: ClassId) -> Option<String> {
        let (class, name) = (Classes::all().get(class), self.class_name(class));
        if class.is_single {
            return Some(format!(
                "call its functions on the class, as in `{name}.name(...)`"
            ));
        }
        class
            .can_be_made
            .then(|| format!("to make one, write `{name}.new()`"))
    }

    /// Whether what has the type `from` is also a `to`: an object of a class that belongs to the other, or an Option of one.
    pub fn is_above(&self, from: Type, to: Type) -> bool {
        let option = |ty| match ty {
            Type::Enum(id) if self.enums[id].kind == EnumKind::Option => self.args(ty).first(),
            _ => None,
        };
        match (from, to) {
            (Type::Object(from), Type::Object(to)) => Classes::all().is_a(from, to),
            _ => match (option(from), option(to)) {
                (Some(&from @ Type::Object(_)), Some(&to @ Type::Object(_))) => {
                    self.is_above(from, to)
                }
                _ => false,
            },
        }
    }

    /// An object of Godot as one of the class that is wanted, if its own belongs to that. Gives back all other values.
    pub fn raised(&self, value: Expr, want: Type) -> Expr {
        if value.ty == want || !self.is_above(value.ty, want) {
            return value;
        }
        let option = |ty| self.args(ty).first().copied();
        let object = |ty| match ty {
            Type::Object(class) => Some(class),
            _ => match option(ty) {
                Some(Type::Object(class)) => Some(class),
                _ => None,
            },
        };
        let (span, ty) = (value.span, want);
        let kind = match (object(value.ty), object(want)) {
            // The program has these in two ways.
            (Some(from), Some(to)) if is_counted(from) != is_counted(to) => {
                ExprKind::Godot(Asked::Hold(from), vec![value])
            }
            _ => ExprKind::Up(Box::new(value)),
        };
        Expr { kind, ty, span }
    }

    /// The same for two objects that are compared.
    pub fn side_by_side(&self, left: Expr, right: Expr) -> (Expr, Expr) {
        match (left.ty, right.ty) {
            (Type::Object(_), Type::Object(_)) => {
                let right = self.raised(right, left.ty);
                (self.raised(left, right.ty), right)
            }
            _ => (left, right),
        }
    }

    /// The enum or struct with this name in `std/godot.cns`.
    fn own_type(&self, name: &'static str) -> Option<Type> {
        self.ids.get(&(self.godot?, name)).copied()
    }

    /// The type of something that Godot takes or gives. Nothing if a program cannot have it.
    pub fn of_godot(
        &mut self,
        value: Value,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<Type> {
        Some(match value {
            Value::Whole(_) => Type::Int,
            Value::Float => Type::Float,
            Value::Bool => Type::Bool,
            Value::Text(_) => Type::String,
            Value::Group(group) => self.group_type(group)?,
            Value::Object(class) => Type::Object(class),
            Value::Named(kind) => Type::Named(kind),
            Value::Rid => Type::Rid,
            Value::Bytes => Type::Bytes,
            Value::List(_, of) => {
                let item = self.of_godot(*of, span, diags)?;
                self.list(item, span, diags)
            }
            Value::Any => self.own_type(VARIANT)?,
            Value::Dictionary => self.own_type(DICTIONARY)?,
            Value::Callable => self.own_type(CALLABLE)?,
            Value::Signal => self.own_type(SIGNAL)?,
            Value::Other(_) => return None,
        })
    }

    /// Whether this is what somebody else can call.
    pub fn is_callable(&self, ty: Type) -> bool {
        self.own_type(CALLABLE) == Some(ty)
    }

    /// What Godot has for a value of this type, which a function of a script gets from others or gives them. Nothing if it has none.
    fn given_by_others(
        &mut self,
        ty: Type,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<FromOthers> {
        let some = |value, is_needed| Some(FromOthers { value, is_needed });
        match ty {
            Type::Object(class) => return some(Value::Object(class), true),
            Type::Named(kind) => return some(Value::Named(kind), true),
            Type::Enum(id) if self.enums[id].kind == EnumKind::Option => {
                return match self.args(ty).first() {
                    Some(&Type::Object(class)) => some(Value::Object(class), false),
                    _ => None,
                };
            }
            _ if self.own_type(VARIANT) == Some(ty) => return some(Value::Any, true),
            _ => {}
        }
        // Of the packed arrays with whole numbers and with Floats, those with 64 bits have room for all.
        let all = Classes::all().types().enumerate();
        let all = all.filter(|(number, _)| ![30, 32].contains(number));
        for value in all.filter_map(|(_, value)| value) {
            if self.of_godot(value, span, diags) == Some(ty) {
                return some(value, true);
            }
        }
        None
    }

    /// The struct for numbers that belong together in Godot.
    fn group_type(&self, group: &Group) -> Option<Type> {
        let vector = self.vector_type(group.name);
        vector.or_else(|| self.ids.get(&(self.godot?, group.name)).copied())
    }

    /// What this struct is for Godot, if it is one of those.
    fn group(&self, ty: Type) -> Option<&'static Group> {
        GROUPS
            .iter()
            .find(|group| self.group_type(group) == Some(ty))
    }

    /// A struct of Floats or Ints, and of others like it, with these numbers in its fields.
    fn filled(&self, ty: Type, numbers: &mut impl Iterator<Item = f64>, span: Span) -> Expr {
        let kind = match ty {
            Type::Struct(id) => {
                let fields = self.structs[id].fields.iter().enumerate();
                let fields = fields.map(|(i, field)| (i, self.filled(field.ty, numbers, span)));
                ExprKind::Struct(fields.collect())
            }
            Type::Int => ExprKind::Int(numbers.next().unwrap_or_default() as i64),
            _ => ExprKind::Float(numbers.next().unwrap_or_default()),
        };
        Expr { kind, ty, span }
    }

    /// The name of that type, or what Godot calls it. An object that can be missing is an Option.
    fn godot_name(&self, value: Value, is_there: bool) -> String {
        let own = |name| {
            let ty = self.own_type(name);
            ty.map_or(name.to_string(), |ty| self.name(ty))
        };
        let name = match value {
            Value::Whole(_) => "Int".to_string(),
            Value::Float => "Float".to_string(),
            Value::Bool => "Bool".to_string(),
            Value::Text(_) => "String".to_string(),
            Value::Bytes => "Bytes".to_string(),
            Value::Group(group) => {
                let ty = self.group_type(group);
                ty.map_or(group.name.to_string(), |ty| self.name(ty))
            }
            Value::Object(class) => self.class_name(class),
            Value::Named(kind) => self.kind_name(kind),
            Value::Rid => self.rid_name(),
            Value::List(_, of) => format!("List<{}>", self.godot_name(*of, true)),
            Value::Any => own(VARIANT),
            Value::Dictionary => own(DICTIONARY),
            Value::Callable => own(CALLABLE),
            Value::Signal => own(SIGNAL),
            Value::Other(name) => name.to_string(),
        };
        match value {
            Value::Object(_) if !is_there => format!("Option<{name}>"),
            _ => name,
        }
    }

    /// What is between the parentheses and behind them, if one writes down a function of Godot.
    fn types_of(&self, func: &Function, first: Option<&str>) -> String {
        let params = func.params.iter().map(|param| {
            let ty = self.godot_name(param.value, param.is_needed);
            let usual = param
                .usual
                .as_ref()
                .map_or(String::new(), |usual| match usual {
                    Usual::Whole(value) => match param.value {
                        Value::Named(kind) => format!(" = {}", written_as(kind, *value)),
                        _ => format!(" = {value}"),
                    },
                    Usual::Float(value) => format!(" = {value:?}"),
                    Usual::Bool(value) => format!(" = {value}"),
                    Usual::Text(text) => format!(" = {text:?}"),
                    Usual::Nothing if matches!(param.value, Value::Object(_)) => {
                        " = None".to_string()
                    }
                    Usual::Nothing if matches!(param.value, Value::List(..)) => " = []".to_string(),
                    Usual::Nothing | Usual::Group(_) | Usual::Other => " = ...".to_string(),
                });
            format!("{}: {ty}{usual}", param.name)
        });
        let params: Vec<String> = first.map(String::from).into_iter().chain(params).collect();
        let gives = func.gives.map_or(String::new(), |gives| {
            format!(" -> {}", self.godot_name(gives, func.gives_always))
        });
        format!("({}){gives}", params.join(", "))
    }

    /// What Godot has for the parameters and the result of a function of a script, if others can call it.
    fn for_others(
        &mut self,
        func: &Signature,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<(Vec<FromOthers>, Option<FromOthers>)> {
        if self.not_for_others(func, diags).is_some() {
            return None;
        }
        let params = func.params.iter().skip(1);
        let params = params.map(|&(_, ty)| self.given_by_others(ty, func.span, diags));
        let params: Option<Vec<FromOthers>> = params.collect();
        Some((params?, self.given_by_others(func.ret, func.span, diags)))
    }

    /// Why others cannot call a function of a script.
    fn not_for_others(&mut self, func: &Signature, diags: &mut Vec<Diagnostic>) -> Option<String> {
        if !func.has_self {
            return Some("it has no `self`".to_string());
        }
        if !func.own.is_empty() {
            return Some("it has type parameters".to_string());
        }
        if func.params[0].0 == Mode::Take {
            return Some("it takes the script away".to_string());
        }
        for &(mode, ty) in &func.params[1..] {
            if mode == Mode::Mut {
                return Some("it changes one of its parameters".to_string());
            }
            if self.given_by_others(ty, func.span, diags).is_none() {
                return Some(format!("one of its parameters is {}", self.name(ty)));
            }
        }
        if func.ret == Type::Unit {
            return None;
        }
        // As soon as the function is over, nobody would have an object that Godot counts.
        let is_any = |class| Classes::all().get(class).name == OBJECT;
        match self.given_by_others(func.ret, func.span, diags) {
            Some(gives) if !matches!(gives.value, Value::Object(class) if is_any(class)) => None,
            _ => Some(format!("it gives {}", self.name(func.ret))),
        }
    }

    /// The fields of a script that Godot's editor shows. It has no way to show those of other types.
    fn in_editor(&self, script: StructId) -> Vec<(usize, InEditor)> {
        let fields = self.structs[script].fields.iter().enumerate();
        let fields = fields.filter(|(_, field)| field.private.is_none());
        let fields = fields.filter_map(|(index, field)| {
            let form = match field.ty {
                Type::Float => InEditor::Float,
                Type::Float32 => InEditor::Float32,
                Type::Bool => InEditor::Bool,
                Type::String => InEditor::Text,
                Type::Enum(id) => {
                    let found = &self.enums[id];
                    let is_empty = |variant: &Variant| variant.payload.is_empty();
                    if found.kind != EnumKind::Declared || !found.variants.iter().all(is_empty) {
                        return None;
                    }
                    let names = found.variants.iter().map(|variant| variant.name.clone());
                    InEditor::Choice(names.collect())
                }
                Type::Named(kind) => InEditor::Named(kind),
                ty => match self.group(ty) {
                    Some(group) => InEditor::Group(group),
                    None => InEditor::Whole(ty.whole()?),
                },
            };
            Some((index, form))
        });
        fields.collect()
    }

    /// Why a function cannot be used, in a call with this many arguments.
    fn missing(&self, func: &Function, given: usize) -> Option<String> {
        let mut params = func.params.iter().enumerate();
        let missing = params.find(|(i, param)| match &param.usual {
            Some(usual) if *i >= given => *usual == Usual::Other,
            _ => !param.value.is_known(),
        });
        let one = |value| {
            let ty = self.godot_name(value, true);
            let article = if ty.starts_with(['A', 'E', 'I', 'O', 'U']) {
                "an"
            } else {
                "a"
            };
            format!("{article} `{ty}`")
        };
        if let Some((_, param)) = missing {
            return Some(format!(
                "its parameter `{}` is {}",
                param.name,
                one(param.value)
            ));
        }
        let gives = func.gives.filter(|gives| !gives.is_known())?;
        Some(format!("it gives {}", one(gives)))
    }
}

impl Checker<'_, '_> {
    /// `object.name(args)`.
    pub fn object_method(
        &mut self,
        base: Expr,
        class: ClassId,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Expr {
        match self.class_function(class, name, true) {
            Some(func) => self.ask(class, func, Some(base), name, args, span),
            None => self.nothing_with(args, span),
        }
    }

    /// `godot.Input.name(args)`, or `godot.Input.name` if there are no `args`.
    pub fn on_class(
        &mut self,
        class: ClassId,
        name: &Ident,
        args: Option<&[ast::Arg]>,
        span: Span,
    ) -> Expr {
        let Some(args) = args else {
            if let Some(number) = self.types.number(Some(class), &name.name, span) {
                return number;
            }
            let is_own = [NEW, FROM].contains(&name.name.as_str());
            if !name.name.contains(char::is_lowercase) {
                // Functions have other names.
                self.no_number(class, name);
            } else if is_own || self.class_function(class, name, false).is_some() {
                let base = self.types.class_name(class);
                self.not_a_value(&base, name, &format!("{}(...)", name.name));
            }
            return error(span);
        };
        match name.name.as_str() {
            NEW => return self.new_object(class, name, args, span),
            FROM => return self.object_as(class, name, args, span),
            _ => {}
        }
        match self.class_function(class, name, false) {
            Some(func) => self.ask(class, func, None, name, args, span),
            None => self.nothing_with(args, span),
        }
    }

    /// Reports that a class has no number with this name.
    fn no_number(&mut self, class: ClassId, name: &Ident) {
        let classes = Classes::all();
        let base = self.types.class_name(class);
        let message = format!("`{base}` has no `{}`", name.name);
        let diag = Diagnostic::new("E0311", name.span, message, "cannot be used here");
        let own = classes.line(class);
        let own = own.flat_map(|id| classes.numbers_of(classes.get(id).name));
        let outside = classes.number(None, &name.name).is_some();
        let help = match closest(&name.name, own) {
            _ if outside => {
                let module = base.split('.').next().unwrap_or(GODOT);
                Some(format!("it belongs to no class: `{module}.{}`", name.name))
            }
            Some(similar) => Some(format!("did you mean `{base}.{similar}`?")),
            None => None,
        };
        self.diags.push(match help {
            Some(help) => diag.help(help),
            None => diag,
        });
    }

    /// `godot.Key.name(args)`, or `godot.Key.name` if there are no `args`.
    pub fn on_kind(
        &mut self,
        kind: KindId,
        name: &Ident,
        args: Option<&[ast::Arg]>,
        span: Span,
    ) -> Expr {
        let base = self.types.kind_name(kind);
        let args = match (name.name.as_str(), args) {
            (FROM, Some(args)) => args,
            (FROM, None) => {
                self.not_a_value(&base, name, "from(...)");
                return error(span);
            }
            (_, args) => {
                let found = Classes::all().kind(kind);
                let message = format!("`{base}` has no `{}`", name.name);
                let diag = Diagnostic::new("E0311", name.span, message, "cannot be used here");
                // Most names have that of their kind in front of them.
                let mut names = found.names.iter().map(|(known, _)| *known);
                let known = names.find(|known| {
                    let end = known.strip_suffix(name.name.as_str());
                    end.is_some_and(|start| start.is_empty() || start.ends_with('_'))
                });
                let example = self.types.example(kind);
                let example = example.map(|example| match known {
                    Some(known) => {
                        let start = example.rsplit_once('.').map_or("", |(start, _)| start);
                        format!("write `{start}.{known}`")
                    }
                    None => format!("its names are not in it, as in `{example}`"),
                });
                self.diags.push(match example {
                    Some(help) => diag.help(help),
                    None => diag,
                });
                return self.nothing_with(args.unwrap_or_default(), span);
            }
        };
        let mut values = self.method_args(name, args, &[Type::Int]);
        if !self.check_arg_count(name, args.len(), 1, None) || values[0].ty != Type::Int {
            return error(span);
        }
        same_as(values.remove(0), Type::Named(kind), span)
    }

    /// `held.has(godot.KEY_MASK_CTRL)`.
    pub fn kind_method(
        &mut self,
        base: Expr,
        kind: KindId,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Expr {
        let ty = base.ty;
        if !Classes::all().kind(kind).is_set {
            let own = self.types.name(ty);
            let message = format!("{own} has no methods");
            let diag = Diagnostic::new("E0206", name.span, message, "called like a method");
            self.diags.push(diag.help("it is a number: compare it with `==`, or use `match`; `to_int(...)` gives it as an Int"));
            return self.nothing_with(args, span);
        }
        if self.known_method(ty, &[(HAS, ())], name, args).is_none() {
            return error(span);
        }
        let mut values = self.method_args(name, args, &[ty]);
        if !self.check_arg_count(name, args.len(), 1, None) || values[0].ty != ty {
            return error(span);
        }
        // Nothing of it may be missing. This looks at each of them once.
        let whole = |kind| Expr {
            kind,
            ty: Type::Int,
            span,
        };
        let (all, wanted) = (
            same_as(base, Type::Int, span),
            same_as(values.remove(0), Type::Int, span),
        );
        let others = whole(ExprKind::Unary(UnOp::BitNot, Box::new(all)));
        let missing = whole(ExprKind::Binary(
            BinOp::BitAnd,
            Box::new(others),
            Box::new(wanted),
        ));
        let nothing = whole(ExprKind::Int(0));
        Expr {
            kind: ExprKind::Binary(BinOp::Eq, Box::new(missing), Box::new(nothing)),
            ty: Type::Bool,
            span,
        }
    }

    /// `place.is_valid()`, where `place` is an RID.
    pub fn rid_method(&mut self, base: Expr, name: &Ident, args: &[ast::Arg], span: Span) -> Expr {
        let found = self.known_method(base.ty, &[("is_valid", ())], name, args);
        if found.is_none() || !self.check_arg_count(name, args.len(), 0, None) {
            return error(span);
        }
        let nothing = Expr {
            kind: ExprKind::Int(0),
            ty: Type::Int,
            span,
        };
        let number = same_as(base, Type::Int, span);
        Expr {
            kind: ExprKind::Binary(BinOp::Ne, Box::new(number), Box::new(nothing)),
            ty: Type::Bool,
            span,
        }
    }

    /// `|` and `&` on two numbers of a kind of which several can be together. Gives them back if this is something else.
    pub fn joined(
        &self,
        op: BinOp,
        left: Expr,
        right: Expr,
        span: Span,
    ) -> Result<Expr, Box<(Expr, Expr)>> {
        let ty = left.ty;
        let is_set = matches!(ty, Type::Named(kind) if Classes::all().kind(kind).is_set);
        if !is_set || ty != right.ty || !matches!(op, BinOp::BitOr | BinOp::BitAnd) {
            return Err(Box::new((left, right)));
        }
        let [left, right] = [left, right].map(|side| {
            let span = side.span;
            Box::new(same_as(side, Type::Int, span))
        });
        let number = Expr {
            kind: ExprKind::Binary(op, left, right),
            ty: Type::Int,
            span,
        };
        Ok(same_as(number, ty, span))
    }

    /// For a call that is wrong in any case: reports what is wrong in its arguments.
    fn nothing_with(&mut self, args: &[ast::Arg], span: Span) -> Expr {
        for arg in args {
            self.value(&arg.expr, None);
        }
        error(span)
    }

    /// The function with this name that can be called on an object of a class, or on the class itself. Gives nothing after
    /// reporting that there is none.
    fn class_function(
        &mut self,
        class: ClassId,
        name: &Ident,
        on_object: bool,
    ) -> Option<&'static Function> {
        let classes = Classes::all();
        let base = self.types.class_name(class);
        let is_own = [NEW, FROM].contains(&name.name.as_str());
        let Some((_, func)) = classes.function(class, &name.name) else {
            let message = format!("`{base}` has no function `{}`", name.name);
            let diag = Diagnostic::new("E0316", name.span, message, "unknown function");
            let help = match is_own && on_object {
                true => Some(format!("write `{base}.{}(...)`", name.name)),
                false => similar_function(class, &name.name, on_object),
            };
            self.diags.push(match help {
                Some(help) => diag.help(help),
                None => diag.help(
                    "its functions are in the documentation of Godot, and have the same names here",
                ),
            });
            return None;
        };
        let is_single = classes.get(class).is_single;
        let diag = if func.is_virtual {
            let message = format!("only Godot calls `{}`", name.name);
            let known = name.name.trim_start_matches('_');
            let types = self.types.types_of(func, Some("mut self"));
            Diagnostic::new("E0369", name.span, message, "not for programs")
                .help(format!("a script can have it, as `fn {known}{types}`"))
        } else if on_object && func.is_static {
            let message = format!("`{}` is not called on an object", name.name);
            Diagnostic::new("E0340", name.span, message, "belongs to the class")
                .help(format!("write `{base}.{}(...)`", name.name))
        } else if !on_object && !func.is_static && !is_single {
            let message = format!("`{}` is called on an object, not on `{base}`", name.name);
            Diagnostic::new("E0340", name.span, message, "which one is meant?")
                .help(format!("write `node.{}(...)`", name.name))
        } else {
            return Some(func);
        };
        self.diags.push(diag);
        None
    }

    /// Calls a function of Godot, on an `object` if it belongs to one.
    fn ask(
        &mut self,
        class: ClassId,
        func: &'static Function,
        object: Option<Expr>,
        name: &Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Expr {
        let before = self.diags.len();
        let written = format!("{}{}", func.name, self.types.types_of(func, None));
        if let Some(why) = self.types.missing(func, args.len()) {
            let message = format!(
                "`{}.{}` is not for programs",
                self.types.class_name(class),
                func.name
            );
            let diag = Diagnostic::new("E0369", name.span, message, why);
            self.diags.push(diag.help(NO_ADDRESS));
            return self.nothing_with(args, span);
        }
        let mut values: Vec<Expr> = object.into_iter().collect();
        let is_failed = values.iter().any(|value| value.ty == Type::Error);
        for (i, arg) in args.iter().enumerate() {
            let value = match func.params.get(i) {
                Some(param) => self.for_godot(arg, param, name, &written),
                None => self.value(&arg.expr, None),
            };
            values.push(value);
        }
        let most = func.params.len();
        let least = func.params.iter().filter(|param| param.usual.is_none());
        let least = least.count();
        if !(least..=most).contains(&args.len()) {
            let plural = if most == 1 { "" } else { "s" };
            let count = match least == most {
                true => format!("{most} argument{plural}"),
                false => format!("{least} to {most} arguments"),
            };
            let message = format!("`{}` takes {count}, not {}", name.name, args.len());
            self.diags.push(
                Diagnostic::new("E0315", name.span, message, "wrong number of arguments")
                    .help(format!("it is `{written}`")),
            );
            return error(span);
        }
        let usual = func.params[args.len()..].iter();
        let usual: Vec<Expr> = usual.map(|param| self.usual(param, name.span)).collect();
        values.extend(usual);
        let asked = Asked::Call(class, func);
        self.note_use(What::Godot(asked), span);
        let ty = match func.gives {
            None => Type::Unit,
            Some(value) => {
                let ty = self.types.of_godot(value, span, self.diags);
                let ty = ty.unwrap_or(Type::Error);
                match value {
                    Value::Object(_) if !func.gives_always => {
                        self.types.option(ty, span, self.diags)
                    }
                    _ => ty,
                }
            }
        };
        // Otherwise, what comes out is clear, so whatever follows can be checked. Nothing is no value to miss.
        if ty == Type::Unit && (is_failed || self.diags.len() > before) {
            return error(span);
        }
        let kind = ExprKind::Godot(asked, values);
        Expr { kind, ty, span }
    }

    /// `godot.Callable.new(self, "start")`: a function of a script or of an object of Godot, which somebody else can call then.
    pub fn new_callable(&mut self, ty: Type, name: &Ident, args: &[ast::Arg], span: Span) -> Expr {
        if !self.check_arg_count(name, args.len(), 2, None) {
            return self.nothing_with(args, span);
        }
        let before = self.diags.len();
        let object = self.value(&args[0].expr, None);
        let wanted = self.value(&args[1].expr, Some(Type::String));
        self.expect_type(&wanted, Type::String, |diag| {
            with_help(diag, "Callable.new(object, name: String)")
        });
        for (arg, value) in args.iter().zip([&object, &wanted]) {
            if arg.mutable {
                self.not_changed(name, value.span, None);
            }
        }
        // Where the object is, and what comes out, is clear in each case.
        let failed = Expr { ty, ..error(span) };
        if self.diags.len() > before || object.ty == Type::Error {
            return failed;
        }
        let ExprKind::Str(text) = &wanted.kind else {
            let message = "the name of the function has to be a text in the source";
            let label = "nobody knows this before the game starts";
            let help = "write it as in `\"start\"`; if only the game knows it, `node.call(name, [...])` can call it";
            self.diags
                .push(Diagnostic::new("E0369", wanted.span, message, label).help(help));
            return failed;
        };
        let func = Ident {
            name: text.clone(),
            span: wanted.span,
        };
        let object = match object.ty {
            Type::Object(class) => match self.class_function(class, &func, true) {
                Some(_) => object,
                None => return failed,
            },
            Type::Struct(id) if self.is_script(object.ty) => {
                match self.node_of(id, &func, object) {
                    Some(node) => node,
                    None => return failed,
                }
            }
            _ => {
                let found = self.types.name(object.ty);
                let message = format!("expected a script or an object of Godot, found {found}");
                let label = format!("this is {found}");
                let help = "this says whose function it is; in a script, that is mostly `self`";
                self.diags
                    .push(Diagnostic::new("E0310", object.span, message, label).help(help));
                return failed;
            }
        };
        self.note_use(What::Godot(Asked::Callable), span);
        Expr {
            kind: ExprKind::Godot(Asked::Callable, vec![object, wanted]),
            ty,
            span,
        }
    }

    fn is_script(&self, ty: Type) -> bool {
        let script = self.types.script;
        script.is_some_and(|script| self.types.has_trait(ty, script).is_some())
    }

    /// The node of a script, if others can call this function of it. Otherwise, this reports why they cannot.
    fn node_of(&mut self, script: StructId, func: &Ident, value: Expr) -> Option<Expr> {
        let ty = Type::Struct(script);
        let own = self.types.name(ty);
        let Some((_, new)) = self.member(ty, NEW) else {
            // This was reported.
            return None;
        };
        let Some(&(_, node @ Type::Object(class))) = new.params.first() else {
            return None;
        };
        let classes = Classes::all();
        let called = classes.function(class, &format!("_{}", func.name));
        let diag = if let Some((index, found)) = self.member(ty, &func.name) {
            if called.is_some_and(|(_, called)| called.is_virtual) {
                let message = format!("Godot calls `{}` itself", func.name);
                let help =
                    "put what it does into a function with another name, which both can call";
                Diagnostic::new("E0370", func.span, message, "has no name for others").help(help)
            } else if classes.function(class, &func.name).is_some() {
                let class = self.types.class_name(class);
                let message = format!("a `{class}` has a function `{}` as well", func.name);
                let label = "Godot would call that one";
                Diagnostic::new("E0370", func.span, message, label)
                    .note(found.span, "the one of the script")
                    .help("choose another name")
            } else if let Some(why) = self.types.not_for_others(found, self.diags) {
                let message = format!("Godot cannot call `{own}.{}`", func.name);
                Diagnostic::new("E0369", func.span, message, why)
                    .note(found.span, "declared here")
                    .help("it can give and take numbers, Bool, String, Bytes, objects, what `godot` has, and lists of these without objects")
            } else {
                self.note_use(
                    What::Call {
                        func: index,
                        types: Vec::new(),
                    },
                    func.span,
                );
                return self.node_in(script, node, value);
            }
        } else {
            let message = format!("`{own}` has no function `{}`", func.name);
            let diag = Diagnostic::new("E0316", func.span, message, "unknown function");
            match closest(&func.name, self.member_names(ty, true).into_iter()) {
                Some(similar) => diag.help(format!("did you mean `{similar}`?")),
                None => diag.help(format!("add `fn {}(mut self)` to it", func.name)),
            }
        };
        self.diags.push(diag);
        None
    }

    /// The field of a script with its node.
    fn node_in(&mut self, script: StructId, node: Type, value: Expr) -> Option<Expr> {
        let mut fields = self.types.structs[script].fields.iter();
        let Some(field) = fields.find(|field| field.ty == node) else {
            let own = self.types.name(Type::Struct(script));
            let class = self.types.name(node);
            let message = format!("`{own}` does not keep its node");
            self.diags.push(
                Diagnostic::new("E0369", value.span, message, "nobody knows where it is").help(
                    format!("add a field for what `{NEW}` gets, such as `node: {class}`"),
                ),
            );
            return None;
        };
        let name = Ident {
            name: field.name.clone(),
            span: value.span,
        };
        let span = value.span;
        let node = self.field(value, &name, span);
        (node.ty != Type::Error).then_some(node)
    }

    /// What to compare to find out whether two objects are the same. The program has the number of most of them, and asks for it if Godot
    /// counts who uses an object. Gives back all other values.
    pub fn compared(&mut self, value: Expr) -> Expr {
        let class = match value.ty {
            Type::Object(class) => class,
            Type::Named(_) | Type::Rid => {
                let span = value.span;
                return same_as(value, Type::Int, span);
            }
            _ => return value,
        };
        let number = Classes::all().function(class, "get_instance_id");
        let Some((_, number)) = number.filter(|_| is_counted(class)) else {
            return value;
        };
        let (asked, span) = (Asked::Call(class, number), value.span);
        self.note_use(What::Godot(asked), span);
        Expr {
            kind: ExprKind::Godot(asked, vec![value]),
            ty: Type::Int,
            span,
        }
    }

    /// One argument of a call to Godot.
    fn for_godot(&mut self, arg: &ast::Arg, param: &Param, name: &Ident, written: &str) -> Expr {
        let want = self.types.of_godot(param.value, arg.expr.span, self.diags);
        let Some(want) = want else {
            return self.value(&arg.expr, None);
        };
        let can_be_missing = matches!(param.value, Value::Object(_)) && !param.is_needed;
        let option = can_be_missing.then(|| self.types.option(want, arg.expr.span, self.diags));
        let value = self.value(&arg.expr, option.or(Some(want)));
        if arg.mutable {
            self.not_changed(name, value.span, None);
        }
        let span = value.span;
        if let Some(option) = option {
            if value.ty == option {
                return value;
            }
            let value = self.types.raised(value, want);
            self.expect_type(&value, want, |diag| with_help(diag, written));
            return Expr {
                kind: ExprKind::Variant(0, vec![value]),
                ty: option,
                span,
            };
        }
        self.expect_type(&value, want, |diag| with_help(diag, written));
        match param.value {
            // The others have all 64 bits.
            Value::Whole(of) if of.bits() < 64 && value.ty == Type::Int => {
                self.number_as(of.into(), value, span)
            }
            _ => value,
        }
    }

    /// What Godot takes for a parameter that a call leaves out.
    fn usual(&mut self, param: &Param, span: Span) -> Expr {
        let plain = |kind, ty| Expr { kind, ty, span };
        match (&param.usual, param.value) {
            (Some(Usual::Whole(value)), Value::Named(kind)) => {
                plain(ExprKind::Int(*value), Type::Named(kind))
            }
            (Some(Usual::Whole(value)), Value::Any) => {
                let ty = self.types.own_type(VARIANT).unwrap_or(Type::Error);
                let number = plain(ExprKind::Int(*value), Type::Int);
                plain(ExprKind::Variant(cns_godot::INT.into(), vec![number]), ty)
            }
            (Some(Usual::Whole(value)), _) => plain(ExprKind::Int(*value), Type::Int),
            (Some(Usual::Nothing), Value::Rid) => plain(ExprKind::Int(0), Type::Rid),
            (Some(Usual::Float(value)), _) => plain(ExprKind::Float(*value), Type::Float),
            (Some(Usual::Bool(value)), _) => plain(ExprKind::Bool(*value), Type::Bool),
            (Some(Usual::Text(text)), _) => plain(ExprKind::Str(text.to_string()), Type::String),
            (Some(Usual::Group(values)), Value::Group(group)) => {
                let Some(ty) = self.types.group_type(group) else {
                    return error(span);
                };
                self.types.filled(ty, &mut values.iter().copied(), span)
            }
            (Some(Usual::Nothing), Value::Object(class)) => {
                let ty = self.types.option(Type::Object(class), span, self.diags);
                plain(ExprKind::Variant(1, Vec::new()), ty)
            }
            (Some(Usual::Nothing), value) => {
                let ty = self.types.of_godot(value, span, self.diags);
                let kind = ExprKind::Godot(Asked::Nothing, Vec::new());
                plain(kind, ty.unwrap_or(Type::Error))
            }
            // `missing` has found these before.
            _ => error(span),
        }
    }

    /// `godot.Node3D.new()`.
    fn new_object(&mut self, class: ClassId, name: &Ident, args: &[ast::Arg], span: Span) -> Expr {
        let classes = Classes::all();
        let found = classes.get(class);
        let base = self.types.class_name(class);
        if found.is_single {
            let message = format!("there is only one `{base}`");
            let mut diag = Diagnostic::new("E0369", name.span, message, "cannot be made");
            diag.help = self.types.making(class);
            self.diags.push(diag);
            return self.nothing_with(args, span);
        }
        if !found.can_be_made {
            // Everything is an `Object`, and most of what a game makes is a node.
            let base_of_all = if found.name == OBJECT {
                classes.named("Node")
            } else {
                None
            };
            let all = (0..classes.count()).filter(|&id| classes.is_a(id, class));
            let mut all = base_of_all.into_iter().chain(all);
            let other = all.find(|&id| {
                let class = classes.get(id);
                class.can_be_made && !class.is_single && refused(class).is_none()
            });
            let message = format!("`{base}` cannot be made");
            let label = "only says what other classes have in common";
            let mut diag = Diagnostic::new("E0369", name.span, message, label);
            if let Some(other) = other {
                let other = self.types.class_name(other);
                diag = diag.help(format!("make one that belongs to it, such as `{other}`"));
            }
            self.diags.push(diag);
            return self.nothing_with(args, span);
        }
        for arg in args {
            self.value(&arg.expr, None);
        }
        if !self.check_arg_count(name, args.len(), 0, None) {
            return error(span);
        }
        let asked = Asked::New(class);
        self.note_use(What::Godot(asked), span);
        Expr {
            kind: ExprKind::Godot(asked, Vec::new()),
            ty: Type::Object(class),
            span,
        }
    }

    /// `godot.Camera3D.from(node)`, where `node` can also be an Option.
    fn object_as(&mut self, class: ClassId, name: &Ident, args: &[ast::Arg], span: Span) -> Expr {
        let values = args.iter().map(|arg| {
            let value = self.value(&arg.expr, None);
            if arg.mutable {
                self.not_changed(name, value.span, None);
            }
            value
        });
        let mut values: Vec<Expr> = values.collect();
        if !self.check_arg_count(name, args.len(), 1, None) {
            return error(span);
        }
        let value = values.remove(0);
        let inner = match self.enum_kind(value.ty) {
            Some(EnumKind::Option) => self.payload(value.ty, 0),
            _ => None,
        };
        let base = self.types.class_name(class);
        let from = match inner.unwrap_or(value.ty) {
            Type::Object(from) => from,
            Type::Error => return error(span),
            _ => {
                let found = self.types.name(value.ty);
                let message = format!("expected an object of Godot, found {found}");
                let label = format!("this is {found}");
                self.diags
                    .push(
                        Diagnostic::new("E0310", value.span, message, label).help(format!(
                            "`{base}.{FROM}` gives an object as a `{base}`, if it is one"
                        )),
                    );
                return error(span);
            }
        };
        let classes = Classes::all();
        if !classes.is_a(from, class) && !classes.is_a(class, from) {
            let found = self.types.class_name(from);
            let message = format!("a `{found}` is never a `{base}`");
            let label = format!("this is {}", self.types.name(value.ty));
            self.diags
                .push(Diagnostic::new("E0310", value.span, message, label));
            return error(span);
        }
        let value = match inner {
            Some(_) => value,
            None => Expr {
                span: value.span,
                ty: self.types.option(value.ty, span, self.diags),
                kind: ExprKind::Variant(0, vec![value]),
            },
        };
        let asked = Asked::From(class);
        self.note_use(What::Godot(asked), span);
        let ty = self.types.option(Type::Object(class), span, self.diags);
        Expr {
            kind: ExprKind::Godot(asked, vec![value]),
            ty,
            span,
        }
    }
}

/// The same value as one of another type, where both are an Int in an expression.
pub fn same_as(value: Expr, ty: Type, span: Span) -> Expr {
    let kind = match value.kind {
        ExprKind::Int(number) => ExprKind::Int(number),
        _ => ExprKind::Up(Box::new(value)),
    };
    Expr { kind, ty, span }
}

/// How one writes a number of this kind, without what it belongs to.
fn written_as(kind: KindId, value: i64) -> String {
    let mut names = Classes::all().kind(kind).names.iter();
    let found = names.find(|(_, number)| *number == value);
    found.map_or(value.to_string(), |(name, _)| name.to_string())
}

/// Adds what a function of Godot takes, unless there is better advice.
fn with_help(diag: Diagnostic, written: &str) -> Diagnostic {
    match diag.help {
        Some(_) => diag,
        None => diag.help(format!("it is `{written}`")),
    }
}

/// How to get to what somebody took for a field of an object.
pub fn field_help(class: ClassId, name: &str) -> Option<String> {
    let has = |name: &str| {
        let found = Classes::all().function(class, name);
        found.is_some_and(|(_, func)| !func.is_virtual && !func.is_static)
    };
    let gives = ["get", "is"].map(|start| format!("{start}_{name}"));
    let gives = gives.into_iter().find(|name| has(name));
    let changes = Some(format!("set_{name}")).filter(|name| has(name));
    match (gives, changes) {
        (Some(gives), Some(changes)) => Some(format!(
            "`.{gives}()` gives it, and `.{changes}(...)` changes it"
        )),
        (Some(gives), None) => Some(format!("`.{gives}()` gives it")),
        (None, Some(changes)) => Some(format!("`.{changes}(...)` changes it")),
        (None, None) if has(name) => Some(format!("to call the function, write `.{name}(...)`")),
        (None, None) => None,
    }
}

/// What somebody may have meant who wrote the name of a function that a class does not have.
fn similar_function(class: ClassId, name: &str, on_object: bool) -> Option<String> {
    if let Some(help) = field_help(class, name).filter(|_| on_object) {
        return Some(help);
    }
    let classes = Classes::all();
    if name == "free" && on_object && classes.is_node(class) {
        return Some(
            "`.queue_free()` removes a node, as soon as nothing uses it any more".to_string(),
        );
    }
    let is_single = classes.get(class).is_single;
    let all = classes.line(class).flat_map(|id| classes.functions(id));
    let all = all.filter(|func| match on_object {
        _ if func.is_virtual => false,
        true => !func.is_static,
        false => func.is_static || is_single,
    });
    let own = [NEW, FROM].into_iter().filter(|_| !on_object);
    let similar = closest(name, all.map(|func| func.name).chain(own))?;
    Some(format!("did you mean `{similar}`?"))
}

/// Finds the structs that say that they are a script, and checks that Godot can make and call them.
pub fn scripts(
    program: &Source,
    types: &mut Types,
    members: &HashMap<(Type, &str), usize>,
    signatures: &[Signature],
    diags: &mut Vec<Diagnostic>,
) -> Vec<Script> {
    let Some(wanted) = types.script else {
        return Vec::new();
    };
    let modules = || program.modules.iter().enumerate();
    let enums = modules().flat_map(|(_, module)| &module.file.enums);
    for (id, decl) in enums.enumerate() {
        if let Some(span) = types.has_trait(Type::Enum(id), wanted) {
            let message = format!("`{}` is an enum, which cannot be a script", decl.name.name);
            let label = "only for structs";
            diags.push(Diagnostic::new("E0370", span, message, label));
        }
    }
    let mut scripts: Vec<Script> = Vec::new();
    let structs = modules().flat_map(|(m, module)| {
        let all = module.file.structs.iter();
        all.map(move |decl| (m, decl))
    });
    for (ty, (module, decl)) in structs.enumerate() {
        let Some(span) = types.has_trait(Type::Struct(ty), wanted) else {
            continue;
        };
        types.module = module;
        let name = &decl.name;
        if !decl.type_params.is_empty() {
            let message = format!("the script `{}` has type parameters", name.name);
            let label = "nobody says what they are";
            let help = "Godot makes the scripts, and knows nothing about types of cns";
            diags.push(Diagnostic::new("E0370", name.span, message, label).help(help));
            continue;
        }
        if let Some(class) = Classes::all().named(&name.name) {
            let message = format!("Godot has a class `{}` as well", name.name);
            let label = "a script is a class there";
            let class = types.class_name(class);
            diags.push(
                Diagnostic::new("E0370", name.span, message, label).help(format!(
                    "choose another name; for what Godot has, write `{class}`"
                )),
            );
            continue;
        }
        if let Some(first) = scripts.iter().find(|script| script.name == name.name) {
            let message = format!("two scripts are called `{}`", name.name);
            diags.push(
                Diagnostic::new("E0370", name.span, message, "the second one")
                    .note(first.span, "the first one")
                    .help("in Godot, all of them are in one place, so each needs its own name"),
            );
            continue;
        }
        let Some((new, class)) = script_new(ty, decl, span, types, members, signatures, diags)
        else {
            continue;
        };
        let fields = types.in_editor(ty);
        for (index, _) in &fields {
            let field = &decl.fields[*index].name;
            // Godot calls the functions for a field like this.
            let mut all = ["get", "set", "is"]
                .into_iter()
                .map(|start| format!("{start}_{}", field.name));
            let all = all.find_map(|name| Classes::all().function(class, &name));
            if let Some((_, func)) = all {
                let class = types.class_name(class);
                let message = format!("a `{class}` has something called `{}` as well", field.name);
                let label = format!("see `{}`", func.name);
                diags.push(
                    Diagnostic::new("E0370", field.span, message, label).help(
                        "fields are in the editor next to what the node has, so choose another name, or make this one `private`",
                    ),
                );
            }
        }
        let mut script = Script {
            name: name.name.clone(),
            ty,
            span: name.span,
            class,
            fields,
            new: signatures[new].id,
            calls: Vec::new(),
            written: vec![new],
            shared: Vec::new(),
        };
        let accessors: HashSet<String> = script
            .fields
            .iter()
            .flat_map(|(index, _)| {
                let field = &decl.fields[*index].name.name;
                ["get", "set"].map(|start| format!("{start}_{field}"))
            })
            .collect();
        for func in &decl.funcs {
            let index = members.get(&(Type::Struct(ty), func.name.name.as_str()));
            // The second one with a name was reported.
            let index = index.filter(|&&index| signatures[index].span == func.name.span);
            let Some(&index) = index else { continue };
            if let Some(called) = script_call(class, func, &signatures[index], types, diags) {
                script.calls.push((called, signatures[index].id));
                script.written.push(index);
                continue;
            }
            // What Godot has by this name stays what it is, and so does what the editor calls for a field.
            let has = |name: &str| Classes::all().function(class, name).is_some();
            let name = &func.name.name;
            if has(name) || has(&format!("_{name}")) || accessors.contains(name) {
                continue;
            }
            if let Some((params, gives)) = types.for_others(&signatures[index], diags) {
                script.shared.push(Shared {
                    name: name.clone(),
                    func: signatures[index].id,
                    written: index,
                    params,
                    gives,
                });
            }
        }
        scripts.push(script);
    }
    scripts
}

/// The function of a script that says what it is a kind of, by its position, and the class that it says.
fn script_new(
    ty: StructId,
    decl: &ast::Struct,
    span: Span,
    types: &Types,
    members: &HashMap<(Type, &str), usize>,
    signatures: &[Signature],
    diags: &mut Vec<Diagnostic>,
) -> Option<(usize, ClassId)> {
    let name = &decl.name.name;
    let node = types.class_name(Classes::all().named("Node3D")?);
    let right = format!("fn {NEW}(node: {node}) -> {name}");
    let Some(&index) = members.get(&(Type::Struct(ty), NEW)) else {
        let message = format!("the script `{name}` has no `{NEW}`");
        let label = "this asks for it";
        diags.push(
            Diagnostic::new("E0370", span, message, label)
                .help(format!("add `{right}`, with the class that its node has")),
        );
        return None;
    };
    let signature = &signatures[index];
    if signature.ret == Type::Error || signature.params.iter().any(|(_, ty)| *ty == Type::Error) {
        return None;
    }
    let class = match signature.params[..] {
        [(Mode::Read | Mode::Take, Type::Object(class))]
            if !signature.has_self
                && signature.ret == Type::Struct(ty)
                && Classes::all().is_node(class) =>
        {
            class
        }
        _ => {
            let message = format!("`{NEW}` is not what Godot needs");
            diags.push(
                Diagnostic::new("E0370", signature.span, message, "declared differently")
                    .note(span, "asked for here")
                    .help(format!("write `{right}`, with the class that its node has")),
            );
            return None;
        }
    };
    if !Classes::all().get(class).can_be_made {
        let class = types.class_name(class);
        let message = format!("a script cannot be a `{class}`");
        let label = "only says what other classes have in common";
        diags.push(
            Diagnostic::new("E0370", signature.span, message, label)
                .help("choose one that belongs to it"),
        );
        return None;
    }
    Some((index, class))
}

/// What Godot calls a function in a script by, if it calls it at all. Checks that it has the right types.
fn script_call(
    class: ClassId,
    func: &ast::Func,
    signature: &Signature,
    types: &mut Types,
    diags: &mut Vec<Diagnostic>,
) -> Option<&'static Function> {
    let name = &func.name;
    let virtuals = |name: &str| {
        let found = Classes::all().function(class, name);
        found.map(|(_, func)| func).filter(|func| func.is_virtual)
    };
    if let Some(called) = virtuals(&name.name) {
        let known = called.name.trim_start_matches('_');
        let message = format!("here, this function is called `{known}`");
        let label = "without the `_`";
        diags.push(Diagnostic::new("E0370", name.span, message, label));
        return None;
    }
    let called = virtuals(&format!("_{}", name.name))?;
    let is_taken = signature.params.first();
    let is_taken = signature.has_self && is_taken.is_some_and(|(mode, _)| *mode == Mode::Take);
    let mark = if is_taken { "mut self" } else { "self" };
    let mark = match func.receiver.as_ref().map(|receiver| receiver.mode) {
        Some(Mode::Read) => mark,
        _ => "mut self",
    };
    let right = format!("fn {}{}", name.name, types.types_of(called, Some(mark)));
    if let Some(why) = types.missing(called, called.params.len()) {
        let message = format!("Godot calls `{}`, which is not for programs", called.name);
        diags.push(
            Diagnostic::new("E0369", name.span, message, why).help(format!(
                "{NO_ADDRESS}; for a function that only the program calls, choose another name"
            )),
        );
        return None;
    }
    let types_of_all = signature.params.iter().map(|&(_, ty)| ty);
    if types_of_all
        .chain([signature.ret])
        .any(|ty| ty == Type::Error)
    {
        return None;
    }
    let mut wanted = |value: Value, is_there: bool| {
        let ty = types.of_godot(value, name.span, diags);
        let ty = ty.unwrap_or(Type::Error);
        match value {
            Value::Object(_) if !is_there => types.option(ty, name.span, diags),
            _ => ty,
        }
    };
    let params = called.params.iter();
    let params: Vec<Type> = params.map(|p| wanted(p.value, p.is_needed)).collect();
    let gives = called.gives;
    let gives = gives.map_or(Type::Unit, |value| wanted(value, called.gives_always));
    let given = signature.params.iter().skip(1);
    let fits = signature.has_self
        && !is_taken
        && func.type_params.is_empty()
        && given.clone().all(|(mode, _)| *mode != Mode::Mut)
        && given.map(|&(_, ty)| ty).eq(params)
        && signature.ret == gives;
    if fits {
        return Some(called);
    }
    let message = format!("Godot calls `{}`, but not like this", name.name);
    diags.push(
        Diagnostic::new("E0370", name.span, message, "declared differently").help(format!(
            "write `{right}`, or choose another name if only the program calls it"
        )),
    );
    None
}

/// Reports functions of scripts that nobody calls, if their name is nearly one that Godot calls.
pub fn check_forgotten(
    scripts: &[Script],
    members: &HashMap<(Type, &str), usize>,
    signatures: &[Signature],
    uses: &[Use],
    diags: &mut Vec<Diagnostic>,
) {
    if scripts.is_empty() {
        return;
    }
    let called = uses.iter().filter_map(|used| match used.what {
        What::Call { func, .. } => Some(func),
        _ => None,
    });
    let called: HashSet<usize> = called.collect();
    let classes = Classes::all();
    for (&(ty, name), &index) in members {
        let Some(script) = scripts.iter().find(|s| Type::Struct(s.ty) == ty) else {
            continue;
        };
        let func = &signatures[index];
        let is_known = script.written.contains(&index) || called.contains(&index);
        if is_known || func.public || func.is_derived || !func.has_self {
            continue;
        }
        let all = classes
            .line(script.class)
            .flat_map(|id| classes.functions(id));
        let all = all.filter(|func| func.is_virtual);
        let all = all.map(|func| func.name.trim_start_matches('_'));
        if let Some(similar) = closest(name, all) {
            let message = format!("nobody calls `{name}`");
            let label = format!("Godot calls `{similar}`");
            diags.push(
                Diagnostic::new("E0370", func.span, message, label)
                    .help(format!("did you mean `{similar}`?")),
            );
        }
    }
}
