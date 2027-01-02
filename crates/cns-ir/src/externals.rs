//! Lowering of functions in C. Each has a body that only calls it, so that everybody else can treat it like
//! any other function. What there is to do for each value is worked out here, and `native/externals.rs` writes it.

use std::rc::Rc;

use cns_bytecode::{Native, Number, Ty, Whole};
use cns_sema::hir::{self, Binding, FuncId, LocalId, Mode, Type};
use cns_syntax::Span;

use crate::arrays::number;
use crate::lower::{Lower, Slots};
use crate::mir::*;

/// A call to a function in C.
#[derive(Debug)]
pub struct InC {
    /// Where to find it.
    pub place: hir::InC,
    pub args: Vec<CArg>,
    pub result: Option<CValue>,
}

#[derive(Debug)]
pub struct CArg {
    pub value: CValue,
    /// Whether C may change it.
    pub changes: bool,
}

/// A value that goes to C or comes from there.
#[derive(Debug)]
pub struct CValue {
    /// Where it is, as for any other value.
    pub first: LocalId,
    pub count: usize,
    pub form: CForm,
}

/// What a value is in C.
#[derive(Debug)]
pub enum CForm {
    Whole(Whole),
    Float,
    Float32,
    Bool,
    Pointer,
    /// A pointer to a text with a zero at its end.
    Text,
    /// A pointer to the first byte.
    Bytes,
    /// A pointer to this.
    Kept(Kept),
    Func(CFunc),
    /// One of the last five. An Option says whether it is there, and has it so many slots after its start. If not, C
    /// gets a pointer to nothing.
    Maybe(Box<CForm>, usize),
}

/// How a value with a `Layout` is in memory.
#[derive(Debug)]
pub enum Kept {
    Number(Number),
    /// The fields, with their slots. Nothing is between them.
    Struct(Vec<(usize, Kept)>),
    Array(usize, Box<Kept>),
}

/// Functions that C can call.
#[derive(Debug)]
pub struct CFunc {
    /// All that can be meant. The value is a position here.
    pub named: Vec<FuncId>,
    /// The slots of these are the first ones in each of the functions.
    pub params: Vec<CArg>,
    pub result: Option<Box<CForm>>,
}

impl Kept {
    pub fn size(&self) -> usize {
        match self {
            Kept::Number(number) => number.size(),
            Kept::Struct(fields) => fields.iter().map(|(_, kept)| kept.size()).sum(),
            Kept::Array(count, item) => count * item.size(),
        }
    }

    /// Whether this is an Array whose elements are the same in native programs and in C.
    pub fn is_elements(&self) -> bool {
        matches!(self, Kept::Array(_, item) if item.is_flat())
    }

    /// Whether there are no arrays in it.
    fn is_flat(&self) -> bool {
        match self {
            Kept::Number(_) => true,
            Kept::Struct(fields) => fields.iter().all(|(_, kept)| kept.is_flat()),
            Kept::Array(..) => false,
        }
    }
}

impl CForm {
    /// Whether C gets a function for this.
    fn is_func(&self) -> bool {
        match self {
            CForm::Func(_) => true,
            CForm::Maybe(inner, _) => inner.is_func(),
            _ => false,
        }
    }

    /// The functions that C may call because of this.
    pub fn functions(&self) -> &[FuncId] {
        match self {
            CForm::Func(func) => &func.named,
            CForm::Maybe(inner, _) => inner.functions(),
            _ => &[],
        }
    }
}

impl InC {
    pub fn functions(&self) -> impl Iterator<Item = FuncId> + '_ {
        let all = self.args.iter().flat_map(|arg| arg.value.form.functions());
        all.copied()
    }

    /// Whether C can call functions of the program because of this.
    pub fn calls_back(&self) -> bool {
        self.args.iter().any(|arg| arg.value.form.is_func())
    }

    /// Where it writes to.
    pub fn writes(&self, local: LocalId) -> bool {
        let changed = self.args.iter().filter(|arg| arg.changes);
        let mut all = changed.map(|arg| &arg.value).chain(&self.result);
        all.any(|value| (value.first..value.first + value.count).contains(&local))
    }
}

impl Lower<'_> {
    /// The body of a function in C.
    pub fn call_c(&mut self, func: &hir::Func, place: &hir::InC) {
        let span = func.name_span;
        // In the VM, this is where it ends. Bytecode still has to be complete.
        let name = self.temp(Type::String);
        self.assign(name.first, Rvalue::Str(func.name.clone()), span);
        self.native(Native::InC, &[name], Type::Unit, name.first, span);

        let params = func.locals[..func.params].iter();
        let params: Vec<(Mode, Type)> = params
            .map(|local| match local.binding {
                Binding::Param(mode) => (mode, local.ty),
                _ => unreachable!("these are parameters"),
            })
            .collect();
        let args = self.c_args(&params);
        let mut given = self.returned();
        let result = (func.ret != Type::Unit).then(|| {
            let slots = self.new_slots(func.ret);
            self.start_with_nothing(func.ret, slots, span);
            given.extend(slots.iter());
            CValue {
                first: slots.first,
                count: slots.count,
                form: self.c_form(func.ret),
            }
        });
        let call = InC {
            place: place.clone(),
            args,
            result,
        };
        self.emit(StmtKind::CallC(Rc::new(call)), span);
        self.end(Terminator::Return(given), span);
    }

    /// Writes something to these slots, for values that then come from C or from Godot.
    pub fn start_with_nothing(&mut self, ty: Type, slots: Slots, span: Span) {
        if let Type::Enum(_) = ty {
            // This is `None`, or `Nil` of a value that can be anything.
            let is_empty = |variant: &usize| self.layouts.payload(ty, *variant).is_empty();
            let nothing = (0..).find(is_empty).expect("each of these has one");
            return self.finish_variant(ty, nothing, slots.first, span);
        }
        for slot in slots.iter() {
            let nothing = match self.locals[slot] {
                Ty::Int => Rvalue::Int(0),
                Ty::Float => Rvalue::Float(0.0),
                Ty::Bool => Rvalue::Bool(false),
                Ty::Str => Rvalue::Str(String::new()),
                // A list, or something that Godot counts.
                Ty::Collection(_) => Rvalue::New,
                Ty::Bytes => {
                    self.no_bytes(slot, span);
                    continue;
                }
            };
            self.assign(slot, nothing, span);
        }
    }

    /// What C does with these parameters, which are the first locals of a function.
    fn c_args(&self, params: &[(Mode, Type)]) -> Vec<CArg> {
        let mut first = 0;
        let args = params.iter().map(|&(mode, ty)| {
            let count = self.layouts.slots(ty).len();
            let value = CValue {
                first,
                count,
                form: self.c_form(ty),
            };
            first += count;
            let changes = mode == Mode::Mut;
            CArg { value, changes }
        });
        args.collect()
    }

    fn c_form(&self, ty: Type) -> CForm {
        match ty {
            Type::Float => CForm::Float,
            Type::Float32 => CForm::Float32,
            Type::Bool => CForm::Bool,
            Type::Pointer(_) => CForm::Pointer,
            Type::String => CForm::Text,
            Type::Bytes => CForm::Bytes,
            Type::Enum(_) => {
                let (start, inner) = self.layouts.payload(ty, 0)[0];
                CForm::Maybe(Box::new(self.c_form(inner)), start)
            }
            Type::Func(id) => {
                let hir::FuncType { params, ret, named } = &self.program.functions[id];
                CForm::Func(CFunc {
                    named: named.clone(),
                    params: self.c_args(params),
                    result: (*ret != Type::Unit).then(|| Box::new(self.c_form(*ret))),
                })
            }
            _ => match ty.whole() {
                Some(of) => CForm::Whole(of),
                None => CForm::Kept(self.kept(ty)),
            },
        }
    }

    fn kept(&self, ty: Type) -> Kept {
        match ty {
            Type::Struct(_) => {
                let fields = 0..self.layouts.field_count(ty);
                let fields = fields.map(|index| {
                    let (start, ty) = self.layouts.field(ty, index);
                    (start, self.kept(ty))
                });
                Kept::Struct(fields.collect())
            }
            Type::Array(_) => {
                let (item, count) = self.layouts.array(ty);
                Kept::Array(count, Box::new(self.kept(item)))
            }
            _ => Kept::Number(number(ty).expect("checked to be a number")),
        }
    }
}
