//! Lowering of what a program asks Godot for, and of what Godot calls. What there is to do for each value is worked out here, and
//! `native/godot.rs` writes it.

use std::ops::Range;
use std::rc::Rc;

use cns_bytecode::{Native, Ty};
use cns_godot::{Classes, Group, Text, Value};
use cns_sema::hir::{
    self, Asked, Binding, ClassId, Expr, ExprKind, FuncId, InEditor, LocalId, Mode, Type,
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
}

pub struct Field {
    pub name: String,
    /// Where it starts.
    pub first: usize,
    pub form: InEditor,
}

/// A function of a script that Godot calls.
pub struct Called {
    /// What Godot calls it, with the `_` at the start.
    pub name: &'static str,
    pub func: FuncId,
    /// Whether it gives the struct back, as it may have changed it. That comes before the result.
    pub changes: bool,
    /// What follows after the struct.
    pub params: Vec<(LocalId, Form)>,
    pub gives: Option<Form>,
}

impl Form {
    /// How many slots it has, and where.
    fn slots(self) -> Range<usize> {
        match self {
            Form::Group(group) => 0..group.count,
            Form::Maybe(_, at) => 0..at + 1,
            _ => 0..1,
        }
    }
}

impl ToGodot {
    /// The slots that it reads.
    pub fn looks_at(&self) -> impl Iterator<Item = LocalId> + '_ {
        let args = self.args.iter().filter_map(|arg| match arg {
            Given::Slots(first, form) => Some((*first, *form)),
            Given::Known(..) => None,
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
            Value::Other(_) => unreachable!("the checker refuses these"),
        }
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
        let others: Vec<&Expr> = args.iter().filter(|arg| known(arg).is_none()).collect();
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
                let object = (next(), layouts.object(class, args[0].ty));
                (Some(object), Vec::new(), Some(layouts.object(class, ty)))
            }
            Asked::Call(class, func) => {
                let has_object = args.len() > func.params.len();
                let object = has_object.then(|| (next(), Form::Object(class)));
                let args = args.iter().skip(has_object.into()).zip(&func.params);
                let given = args.map(|(arg, param)| match (param.value, known(arg)) {
                    (Value::Text(text), Some(known)) => Given::Known(known, text),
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
        let calls = script.calls.iter().map(|&(called, func)| {
            let written = &program.funcs[func];
            let mut next = layouts.slots(ty).len();
            let params = written.locals[1..written.params].iter().zip(&called.params);
            let params = params.map(|(local, param)| {
                let first = next;
                next += layouts.slots(local.ty).len();
                (first, layouts.for_godot(param.value, local.ty))
            });
            Called {
                name: called.name,
                func,
                changes: written.locals[0].binding == Binding::Param(Mode::Mut),
                params: params.collect(),
                gives: called
                    .gives
                    .map(|value| layouts.for_godot(value, written.ret)),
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
        }
    });
    scripts.collect()
}
