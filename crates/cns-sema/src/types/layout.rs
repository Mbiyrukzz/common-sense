//! Structs with a `Layout`: these are kept in memory as C does it, so that they can be made of bytes, and other
//! programs know what is where. No type has room that nobody has written down.

use cns_syntax::{Diagnostic, ast};

use super::Types;
use crate::arrays::OF_LAYOUTS;
use crate::hir::{Constraint, StructId, Type};

/// How much memory a struct with a `Layout` can take.
const MAX_SIZE: u64 = 16 << 20;

/// How much room a value takes in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub size: u64,
    /// It starts at a multiple of this.
    pub align: u64,
}

impl Memory {
    fn number(size: u64) -> Self {
        Memory { size, align: size }
    }
}

impl Types<'_> {
    /// How a type is kept in memory, if it says so.
    pub fn memory(&self, ty: Type) -> Option<Memory> {
        match ty {
            Type::Int | Type::Float => Some(Memory::number(8)),
            Type::Small(of) => Some(Memory::number(of.bits() as u64 / 8)),
            Type::Float32 => Some(Memory::number(4)),
            Type::Array(id) => {
                let array = &self.arrays[id];
                let item = self.memory(array.item)?;
                let size = item.size.saturating_mul(array.size as u64);
                Some(Memory { size, ..item })
            }
            Type::Struct(id) => *self.memories.get(&id)?,
            _ => None,
        }
    }

    /// Finds out how the declared structs are kept.
    pub fn lay_out(&mut self, count: usize) {
        for id in 0..count {
            self.lay_out_struct(id);
        }
    }

    fn lay_out_struct(&mut self, id: StructId) {
        let asks = self.asks_for(Type::Struct(id), Constraint::Layout);
        if asks.is_none() || self.memories.contains_key(&id) {
            return;
        }
        // One that contains itself has no size, which was reported.
        self.memories.insert(id, None);
        let mut all = Memory { size: 0, align: 1 };
        for index in 0..self.structs[id].fields.len() {
            let ty = self.structs[id].fields[index].ty;
            let mut inner = ty;
            while let Type::Array(id) = inner {
                inner = self.arrays[id].item;
            }
            if let Type::Struct(id) = inner {
                self.lay_out_struct(id);
            }
            let Some(field) = self.memory(ty) else {
                return;
            };
            let start = all.size.next_multiple_of(field.align);
            all.size = start.saturating_add(field.size).min(1 << 60);
            all.align = all.align.max(field.align);
        }
        all.size = all.size.next_multiple_of(all.align);
        self.memories.insert(id, Some(all));
    }

    /// Checks that a struct that says that it has a `Layout` can have one.
    pub fn check_layout(&self, id: StructId, decl: &ast::Struct, diags: &mut Vec<Diagnostic>) {
        let Some(asked) = self.asks_for(Type::Struct(id), Constraint::Layout) else {
            return;
        };
        let name = &decl.name.name;
        if !decl.type_params.is_empty() {
            let message = format!("`{name}` cannot have a `Layout`");
            let label = "it depends on the type parameters how large this is";
            let help = "write a struct without type parameters for each type that needs this";
            diags.push(Diagnostic::new("E0365", asked, message, label).help(help));
            return;
        }
        for func in &decl.funcs {
            let func = &func.name;
            if OF_LAYOUTS.contains(&func.name.as_str()) {
                let message = format!("the `Layout` of `{name}` has a `{}` already", func.name);
                diags.push(
                    Diagnostic::new("E0317", func.span, message, "choose another name")
                        .note(asked, "comes from this"),
                );
            }
        }
        let gap = |size: u64| {
            let mut names = (1..).map(|n| match n {
                1 => "gap".to_string(),
                n => format!("gap{n}"),
            });
            let is_free = |name: &String| decl.fields.iter().all(|f| f.name.name != *name);
            let name = names.find(is_free).unwrap_or_default();
            match size {
                1 => format!("`{name}: UInt8`"),
                size => format!("`{name}: Array<UInt8, {size}>`"),
            }
        };
        let bytes = |count: u64| match count {
            1 => "1 byte".to_string(),
            count => format!("{count} bytes"),
        };
        let mut all = Memory { size: 0, align: 1 };
        for (field, written) in self.structs[id].fields.iter().zip(&decl.fields) {
            let Some(memory) = self.memory(field.ty) else {
                if !self.lacks_reported(field.ty) {
                    let field_name = &field.name;
                    let message = format!(
                        "`{name}` cannot have a `Layout` because of its field `{field_name}`"
                    );
                    let label = format!("{} has none", self.name(field.ty));
                    diags.push(
                        Diagnostic::new("E0365", written.ty.span, message, label)
                            .note(asked, "asked for here")
                            .help(self.layout_help(field.ty)),
                    );
                }
                return;
            };
            let start = all.size.next_multiple_of(memory.align);
            if start > all.size {
                let size = start - all.size;
                let message = format!("there is a gap before `{}`", field.name);
                let label = format!(
                    "starts at a multiple of {}, which leaves out {}",
                    memory.align,
                    bytes(size)
                );
                let help = format!(
                    "write down what is there, with a field before this one: {}",
                    gap(size)
                );
                diags.push(
                    Diagnostic::new("E0365", written.name.span, message, label)
                        .note(asked, "a `Layout` has no gaps")
                        .help(help),
                );
                return;
            }
            all.size = start.saturating_add(memory.size);
            all.align = all.align.max(memory.align);
        }
        let end = all.size.next_multiple_of(all.align);
        if end > all.size {
            let size = end - all.size;
            let message = format!("there is a gap at the end of `{name}`");
            let label = format!(
                "its size is a multiple of {}, which leaves out {}",
                all.align,
                bytes(size)
            );
            let help = format!("write down what is there, with a last field: {}", gap(size));
            diags.push(
                Diagnostic::new("E0365", decl.name.span, message, label)
                    .note(asked, "a `Layout` has no gaps")
                    .help(help),
            );
        } else if all.size > MAX_SIZE {
            let message = format!("`{name}` is too large");
            let label = format!("one with a `Layout` can have {MAX_SIZE} bytes");
            diags.push(Diagnostic::new("E0365", decl.name.span, message, label));
        }
    }

    /// Whether it is known already why this has no layout.
    fn lacks_reported(&self, ty: Type) -> bool {
        match ty {
            Type::Error => true,
            Type::Array(id) => self.lacks_reported(self.arrays[id].item),
            Type::Struct(id) => self.memories.contains_key(&id),
            _ => false,
        }
    }

    /// What to do about a type that needs a layout.
    pub fn layout_help(&self, ty: Type) -> String {
        let help = match ty {
            Type::Array(id) => return self.layout_help(self.arrays[id].item),
            Type::Struct(_) if self.is_declared_here(ty) => {
                return format!(
                    "give it this trait: `struct {}: Layout`",
                    self.base_name(ty)
                );
            }
            Type::Bool | Type::Enum(_) => {
                "use a UInt8, and say in a method what its numbers mean; any byte can be there"
            }
            Type::Date | Type::Time | Type::Duration => {
                "use a number, with a name that says what it counts, such as `seconds: Int`"
            }
            Type::Pointer(_) => {
                "use a UInt64 for its address, of which `raw.at(...)` makes a Pointer"
            }
            Type::Decimal => "use whole numbers of a small unit, such as cents",
            Type::String | Type::Bytes => {
                "use an Array with a fixed number of bytes, such as `Array<UInt8, 32>`"
            }
            Type::List(id) => {
                let item = self.name(self.lists[id].item);
                return format!("use one with a fixed size, such as `Array<{item}, 16>`");
            }
            _ => {
                "these have one: Int, Float, the numbers of other sizes, arrays of what has one, and \
                 structs that say so"
            }
        };
        help.to_string()
    }
}
