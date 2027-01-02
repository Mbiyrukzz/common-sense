//! Lowering of what a program asks Godot for, and of what Godot calls. What there is to do for each value is worked out here, and
//! `native/godot.rs` writes it.

use std::ops::Range;
use std::rc::Rc;

use cns_bytecode::{Native, Ty};
use cns_godot::{Classes, Group, OBJECT, Text, Value};
use cns_sema::hir::{
    self, Asked, Binding, ClassId, Expr, ExprKind, FromOthers, FuncId, InEditor, LocalId, Mode,
    Type,
};
use cns_syntax::Span;

use crate::layout::Layouts;
use crate::lower::{Lower, Slots};
use crate::mir::*;

/// Something that Godot does for the program.
#[derive(Debug)]
pub struct ToGodot {
    pub asked: Asked,
    /// The object that it is for, if there is one.
    pub object: Option<(LocalId, Form)>,
    pub args: Vec<Given>,
    /// Where the result goes, and what it is for Godot.
    pub results: Range<LocalId>,
    pub gives: Option<Form>,
}

#[derive(Debug)]
pub enum Given {
    /// What is in the slots from this one on.
    Slots(LocalId, Form),
    /// A text that is in the source. Godot gets the same one each time.
    Known(String, Text),
    /// An empty one of the type with this number, such as a list.
    Nothing(u8),
}

/// What a value is for Godot. Here, it has the slots of its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// All of them have 64 bits there.
    Whole,
    Float,
    Bool,
    Text(Text),
    /// Several numbers, which have 32 bits there.
    Group(&'static Group),
    Object(ClassId),
    /// An Option of an object, which is so many slots after the start.
    Maybe(ClassId, usize),
    /// What Godot has in a form of its own, by its position in `Layouts::made`. It has so many slots.
    Made(usize, usize),
}

/// A value that somebody has to make for Godot out of what the program has, and the other way round, such as a list. The C gets a
/// table of these, and `cns_godot.c` does what they say.
#[derive(Debug)]
pub struct Made {
    /// What it is for Godot, and for the program.
    pub value: Value,
    pub ty: Type,
    pub slots: Vec<Ty>,
    pub shape: Shape,
}

/// What is in it. The numbers are positions in `Layouts::made`.
#[derive(Debug)]
pub enum Shape {
    /// Only one value, which is in something else.
    One(Form),
    /// A List of these.
    List(usize),
    Bytes,
    /// For each type in `Variant.Type` what that is, and the slot where it starts. Without values, there is nothing for it.
    Any(Vec<Option<(usize, usize)>>),
    /// A List in which each element has a key and a value, which are both of this kind. The value starts at this slot.
    Dictionary(usize, usize),
    /// Something that the program only keeps.
    Kept,
}

impl Made {
    /// What can be in it.
    pub fn parts(&self) -> Vec<usize> {
        match &self.shape {
            Shape::One(_) | Shape::Bytes | Shape::Kept => Vec::new(),
            Shape::List(item) | Shape::Dictionary(item, _) => vec![*item],
            Shape::Any(all) => all.iter().flatten().map(|&(part, _)| part).collect(),
        }
    }
}

/// A struct that Godot makes and calls.
pub struct Script {
    pub name: String,
    /// The class that it belongs to.
    pub class: &'static str,
    /// Where it is declared.
    pub span: Span,
    /// Those of all its fields.
    pub slots: Vec<Ty>,
    /// The fields that somebody can change in the editor.
    pub fields: Vec<Field>,
    pub new: FuncId,
    pub calls: Vec<Called>,
    /// What others can call by its name.
    pub shared: Vec<Called>,
}

pub struct Field {
    pub name: String,
    /// Where it starts.
    pub first: usize,
    pub form: InEditor,
}

/// A function of a script that Godot calls.
pub struct Called {
    /// What Godot calls it. Its own ones have a `_` at the start.
    pub name: String,
    pub func: FuncId,
    /// Whether it gives the struct back, as it may have changed it. That comes before the result.
    pub changes: bool,
    /// What follows after the struct.
    pub params: Vec<(LocalId, Form)>,
    pub gives: Option<Form>,
    /// For one that others can call: what these parameters and the result are for Godot.
    pub types: Vec<FromOthers>,
    pub result: Option<FromOthers>,
}

impl Form {
    /// How many slots it has, and where.
    fn slots(self) -> Range<usize> {
        match self {
            Form::Group(group) => 0..group.count,
            Form::Maybe(_, at) => 0..at + 1,
            Form::Made(_, count) => 0..count,
            _ => 0..1,
        }
    }
}

impl ToGodot {
    /// The slots that it reads.
    pub fn looks_at(&self) -> impl Iterator<Item = LocalId> + '_ {
        let args = self.args.iter().filter_map(|arg| match arg {
            Given::Slots(first, form) => Some((*first, *form)),
            Given::Known(..) | Given::Nothing(_) => None,
        });
        let all = self.object.iter().copied().chain(args);
        all.flat_map(|(first, form)| form.slots().map(move |at| first + at))
    }
}

impl Layouts<'_> {
    /// What a value of this type is for Godot, which calls it `value`.
    fn for_godot(&self, value: Value, ty: Type) -> Form {
        match value {
            Value::Whole(_) | Value::Named(_) | Value::Rid => Form::Whole,
            Value::Float => Form::Float,
            Value::Bool => Form::Bool,
            Value::Text(text) => Form::Text(text),
            Value::Group(group) => Form::Group(group),
            Value::Object(class) => self.object(class, ty),
            Value::Bytes
            | Value::List(..)
            | Value::Any
            | Value::Dictionary
            | Value::Callable
            | Value::Signal => Form::Made(self.made(value, ty), self.slots(ty).len()),
            Value::Other(_) => unreachable!("the checker refuses these"),
        }
    }

    /// The position of such a value in `made`, after adding it with all that can be in it.
    fn made(&self, value: Value, ty: Type) -> usize {
        let is_same = |known: &Made| known.value == value && known.ty == ty;
        if let Some(known) = self.made.borrow().iter().position(is_same) {
            return known;
        }
        // It can be in itself, so it has to be there before its parts are.
        let id = self.made.borrow().len();
        self.made.borrow_mut().push(Made {
            value,
            ty,
            slots: self.slots(ty).to_vec(),
            shape: Shape::Kept,
        });
        let shape = match value {
            Value::Bytes => Shape::Bytes,
            Value::List(_, of) => Shape::List(self.made(*of, self.item(ty))),
            Value::Any => {
                let all = Classes::all().types().enumerate();
                let all = all.map(|(variant, value)| {
                    let (start, ty) = *self.payload(ty, variant).first()?;
                    Some((self.made(value?, ty), start))
                });
                Shape::Any(all.collect())
            }
            Value::Dictionary => {
                let (_, entries) = self.field(ty, 0);
                let entry = self.item(entries);
                let (_, key) = self.field(entry, 0);
                let (second, _) = self.field(entry, 1);
                Shape::Dictionary(self.made(Value::Any, key), second)
            }
            Value::Callable | Value::Signal => Shape::Kept,
            one => Shape::One(self.for_godot(one, ty)),
        };
        self.made.borrow_mut()[id].shape = shape;
        id
    }

    /// The same for an object, or an Option of one.
    fn object(&self, class: ClassId, ty: Type) -> Form {
        match ty {
            Type::Enum(_) => Form::Maybe(class, self.payload(ty, 0)[0].0),
            _ => Form::Object(class),
        }
    }
}

impl Lower<'_> {
    /// Asks Godot for something. The result ends up in the slots from `dst` on, which are written after all arguments are read.
    pub fn godot(&mut self, asked: Asked, args: &[Expr], ty: Type, dst: LocalId, span: Span) {
        let known = |arg: &Expr| match &arg.kind {
            ExprKind::Str(text) => Some(text.clone()),
            _ => None,
        };
        let is_nothing = |arg: &Expr| matches!(arg.kind, ExprKind::Godot(Asked::Nothing, _));
        let others = args.iter();
        let others = others.filter(|arg| known(arg).is_none() && !is_nothing(arg));
        let others: Vec<&Expr> = others.collect();
        let mut slots = self.operands(&others).into_iter().map(|slots| slots.first);
        let count = self.layouts.slots(ty).len();
        if !self.is_native {
            // In the VM, this is where it ends. Bytecode still has to be complete.
            let name = self.temp(Type::String);
            self.assign(name.first, Rvalue::Str(asked.name()), span);
            self.native(Native::InGodot, &[name], Type::Unit, name.first, span);
            let results = Slots {
                first: dst,
                count,
                owned: true,
            };
            return self.start_with_nothing(ty, results, span);
        }
        let layouts = self.layouts;
        let mut next = || {
            slots
                .next()
                .expect("there is one for each that is not known")
        };
        let (object, given, gives) = match asked {
            Asked::New(class) => (None, Vec::new(), Some(Form::Object(class))),
            Asked::From(class) => {
                let Type::Object(from) = layouts.payload(args[0].ty, 0)[0].1 else {
                    unreachable!("the checker makes an Option of an object");
                };
                let object = (next(), layouts.object(from, args[0].ty));
                (Some(object), Vec::new(), Some(layouts.object(class, ty)))
            }
            Asked::Hold(class) => {
                let object = (next(), layouts.object(class, args[0].ty));
                let any = Classes::all().named(OBJECT);
                let any = any.expect("all classes belong to it");
                (Some(object), Vec::new(), Some(layouts.object(any, ty)))
            }
            Asked::Callable => {
                let Type::Object(class) = args[0].ty else {
                    unreachable!("the checker finds the node of a script");
                };
                let object = (next(), Form::Object(class));
                let name = known(&args[1]).expect("the checker asks for a text");
                (Some(object), vec![Given::Known(name, Text::Name)], None)
            }
            Asked::Nothing => unreachable!("this is only an argument"),
            Asked::Call(class, func) => {
                let has_object = args.len() > func.params.len();
                let object = has_object.then(|| (next(), Form::Object(class)));
                let args = args.iter().skip(has_object.into()).zip(&func.params);
                let given = args.map(|(arg, param)| match (param.value, known(arg)) {
                    (Value::Text(text), Some(known)) => Given::Known(known, text),
                    (value, _) if is_nothing(arg) => Given::Nothing(value.number()),
                    _ => Given::Slots(next(), layouts.for_godot(param.value, arg.ty)),
                });
                let gives = func.gives.map(|value| layouts.for_godot(value, ty));
                (object, given.collect(), gives)
            }
        };
        let asked = ToGodot {
            asked,
            object,
            args: given,
            results: dst..dst + count,
            gives,
        };
        self.emit(StmtKind::Godot(Rc::new(asked)), span);
    }
}

/// What Godot makes and calls, for a native program.
pub fn scripts(program: &hir::Program, layouts: &Layouts) -> Vec<Script> {
    let scripts = program.scripts.iter().map(|script| {
        let ty = Type::Struct(script.ty);
        let fields = script.fields.iter().map(|(index, form)| Field {
            name: program.structs[script.ty].fields[*index].name.clone(),
            first: layouts.field(ty, *index).0,
            form: form.clone(),
        });
        let called = |name: &str, func: FuncId, values: Vec<Value>, gives: Option<Value>| {
            let written = &program.funcs[func];
            let mut next = layouts.slots(ty).len();
            let params = written.locals[1..written.params].iter().zip(values);
            let params = params.map(|(local, value)| {
                let first = next;
                next += layouts.slots(local.ty).len();
                (first, layouts.for_godot(value, local.ty))
            });
            Called {
                name: name.to_string(),
                func,
                changes: written.locals[0].binding == Binding::Param(Mode::Mut),
                params: params.collect(),
                gives: gives.map(|value| layouts.for_godot(value, written.ret)),
                types: Vec::new(),
                result: None,
            }
        };
        let calls = script.calls.iter().map(|&(own, func)| {
            let values = own.params.iter().map(|param| param.value);
            called(own.name, func, values.collect(), own.gives)
        });
        let shared = script.shared.iter().map(|shared| {
            let values = shared.params.iter().map(|param| param.value);
            let gives = shared.gives.map(|gives| gives.value);
            let called = called(&shared.name, shared.func, values.collect(), gives);
            Called {
                types: shared.params.clone(),
                result: shared.gives,
                ..called
            }
        });
        Script {
            name: script.name.clone(),
            class: Classes::all().get(script.class).name,
            span: script.span,
            slots: layouts.slots(ty).to_vec(),
            fields: fields.collect(),
            new: script.new,
            calls: calls.collect(),
            shared: shared.collect(),
        }
    });
    scripts.collect()
}
