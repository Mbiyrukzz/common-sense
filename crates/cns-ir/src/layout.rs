use cns_bytecode::Ty;
use cns_sema::hir::{Place, Program, Step, Type};

/// Where structs and enums keep their values. Everything inside a value is
/// spread out over a run of slots; in a function, a slot is a local.
///
/// - A struct is its fields in order.
/// - An enum is an Int telling which variant it is, then room for the values of
///   any variant. Variants share slots where the types allow it.
pub struct Layouts {
    structs: Vec<Option<StructLayout>>,
    enums: Vec<Option<EnumLayout>>,
}

struct StructLayout {
    slots: Vec<Ty>,
    /// Where each field starts, and its type.
    fields: Vec<(usize, Type)>,
}

struct EnumLayout {
    slots: Vec<Ty>,
    /// For each variant, where each of its values starts, and its type.
    variants: Vec<Vec<(usize, Type)>>,
    moves: bool,
}

impl Layouts {
    pub fn new(program: &Program) -> Self {
        let mut layouts = Layouts {
            structs: program.structs.iter().map(|_| None).collect(),
            enums: program.enums.iter().map(|_| None).collect(),
        };
        for id in 0..program.structs.len() {
            layouts.add(Type::Struct(id), program);
        }
        for id in 0..program.enums.len() {
            layouts.add(Type::Enum(id), program);
        }
        layouts
    }

    /// The checker ruled out cycles and limits how deep this can go.
    fn add(&mut self, ty: Type, program: &Program) {
        match ty {
            Type::Struct(id) if self.structs[id].is_none() => {
                let types = program.structs[id].fields.iter().map(|field| field.ty);
                let (slots, fields) = self.run(types, program);
                self.structs[id] = Some(StructLayout { slots, fields });
            }
            Type::Enum(id) if self.enums[id].is_none() => {
                let mut slots = vec![Ty::Int];
                let mut variants = Vec::new();
                for variant in &program.enums[id].variants {
                    let (run, mut values) = self.run(variant.payload.iter().copied(), program);
                    let start = place_run(&mut slots, &run);
                    values.iter_mut().for_each(|(offset, _)| *offset += start);
                    variants.push(values);
                }
                self.enums[id] = Some(EnumLayout {
                    slots,
                    variants,
                    moves: program.enums[id].moves,
                });
            }
            _ => {}
        }
    }

    /// Lays out values one after another.
    fn run(
        &mut self,
        types: impl Iterator<Item = Type>,
        program: &Program,
    ) -> (Vec<Ty>, Vec<(usize, Type)>) {
        let mut slots = Vec::new();
        let mut starts = Vec::new();
        for ty in types {
            self.add(ty, program);
            starts.push((slots.len(), ty));
            slots.extend_from_slice(self.slots(ty));
        }
        (slots, starts)
    }

    /// The slots a value of this type takes up.
    pub fn slots(&self, ty: Type) -> &[Ty] {
        match ty {
            Type::Int => &[Ty::Int],
            Type::Float => &[Ty::Float],
            Type::Bool => &[Ty::Bool],
            Type::String => &[Ty::Str],
            Type::Struct(id) => &self.structs[id].as_ref().expect("laid out").slots,
            Type::Enum(id) => &self.enums[id].as_ref().expect("laid out").slots,
            Type::Unit => &[],
            Type::Error => unreachable!("a checked program has no unknown types"),
        }
    }

    /// Where the values of each variant start, and their types.
    fn variants(&self, ty: Type) -> &[Vec<(usize, Type)>] {
        match ty {
            Type::Enum(id) => &self.enums[id].as_ref().expect("laid out").variants,
            _ => unreachable!("only enums have variants"),
        }
    }

    pub fn payload(&self, ty: Type, variant: usize) -> &[(usize, Type)] {
        &self.variants(ty)[variant]
    }

    /// Where a field starts within its struct, and its type.
    pub fn field(&self, ty: Type, index: usize) -> (usize, Type) {
        match ty {
            Type::Struct(id) => self.structs[id].as_ref().expect("laid out").fields[index],
            _ => unreachable!("only structs have fields"),
        }
    }

    /// Where a place starts within its variable, and its type.
    pub fn place(&self, variable: Type, place: &Place) -> (usize, Type) {
        place.path.iter().fold((0, variable), |(start, ty), &step| {
            let (offset, ty) = match step {
                Step::Field(index) => self.field(ty, index),
                Step::Payload { variant, index } => self.payload(ty, variant)[index],
            };
            (start + offset, ty)
        })
    }

    /// True if values of this type are moved rather than copied.
    pub fn moves(&self, ty: Type) -> bool {
        match ty {
            Type::Struct(_) => true,
            Type::Enum(id) => self.enums[id].as_ref().expect("laid out").moves,
            _ => false,
        }
    }
}

/// Finds room for one variant's values after the tag, reusing slots of other
/// variants with the same types and adding slots as needed.
fn place_run(slots: &mut Vec<Ty>, run: &[Ty]) -> usize {
    let start = (1..=slots.len())
        .find(|&start| slots[start..].iter().zip(run).all(|(a, b)| a == b))
        .expect("the end always fits");
    let shared = slots.len() - start;
    slots.extend(run.iter().skip(shared));
    start
}
