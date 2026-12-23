use cns_bytecode::Ty;
use cns_sema::hir::{Place, Struct, StructId, Type};

/// Where each struct keeps its values. A struct is laid out as its fields in
/// order, with structs inside it spread out in place, so it takes up a run of
/// slots. In a function, a slot is a local.
pub struct Layouts {
    structs: Vec<Option<Layout>>,
}

struct Layout {
    slots: Vec<Ty>,
    /// Where each field starts, and its type.
    fields: Vec<(usize, Type)>,
}

impl Layouts {
    pub fn new(structs: &[Struct]) -> Self {
        let mut layouts = Layouts {
            structs: structs.iter().map(|_| None).collect(),
        };
        for id in 0..structs.len() {
            layouts.add(id, structs);
        }
        layouts
    }

    /// The checker ruled out cycles and limits how deep this can go.
    fn add(&mut self, id: StructId, structs: &[Struct]) {
        if self.structs[id].is_some() {
            return;
        }
        let mut layout = Layout {
            slots: Vec::new(),
            fields: Vec::new(),
        };
        for field in &structs[id].fields {
            if let Type::Struct(inner) = field.ty {
                self.add(inner, structs);
            }
            layout.fields.push((layout.slots.len(), field.ty));
            layout.slots.extend_from_slice(self.slots(field.ty));
        }
        self.structs[id] = Some(layout);
    }

    fn get(&self, id: StructId) -> &Layout {
        self.structs[id].as_ref().expect("every struct is laid out")
    }

    /// The slots a value of this type takes up.
    pub fn slots(&self, ty: Type) -> &[Ty] {
        match ty {
            Type::Int => &[Ty::Int],
            Type::Float => &[Ty::Float],
            Type::Bool => &[Ty::Bool],
            Type::String => &[Ty::Str],
            Type::Struct(id) => &self.get(id).slots,
            Type::Unit => &[],
            Type::Error => unreachable!("a checked program has no unknown types"),
        }
    }

    /// Where a field starts within its struct, and its type.
    pub fn field(&self, ty: Type, index: usize) -> (usize, Type) {
        match ty {
            Type::Struct(id) => self.get(id).fields[index],
            _ => unreachable!("only structs have fields"),
        }
    }

    /// Where a place starts within its variable, and its type.
    pub fn place(&self, variable: Type, place: &Place) -> (usize, Type) {
        place
            .path
            .iter()
            .fold((0, variable), |(start, ty), &index| {
                let (offset, ty) = self.field(ty, index);
                (start + offset, ty)
            })
    }
}
