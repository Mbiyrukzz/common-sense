use cns_bytecode::{CollectionIdx, Ty};
use cns_sema::hir::{Compound, OnlyOne, Place, Program, Step, Type};

/// Where structs and enums keep their values. Everything inside a value is
/// spread out over a run of slots; in a function, a slot is a local.
///
/// - A struct is its fields in order.
/// - An enum is an Int telling which variant it is, then room for the values of
///   any variant. Variants share slots where the types allow it.
/// - A Decimal is two Ints.
/// - A List or Map is one slot. Its elements are laid out in the same way, but
///   in the collection itself.
/// - A Task is one slot as well. Its result is somewhere else until it is done.
/// - So is a Channel. The values in it are laid out like elements.
/// - A Link is one slot, and has nothing in it.
pub struct Layouts<'p> {
    compound: Compound<'p>,
    structs: Vec<Option<StructLayout>>,
    enums: Vec<Option<EnumLayout>>,
    /// The slot types of all lists, then of all maps, tasks and channels, and then those of
    /// the two kinds of Link if the program needs them.
    slots: Vec<Ty>,
    /// The collections by their numbers in bytecode. Those that contain a type
    /// parameter are at the end, and do not get into the bytecode.
    order: Vec<Type>,
    closed: usize,
    /// For each type parameter, whether it has to be treated as moving.
    params: Vec<bool>,
    /// What each list holds.
    lists: Vec<Type>,
    /// The key and value of each map.
    maps: Vec<(Type, Type)>,
    /// What each task gives.
    tasks: Vec<Type>,
    /// What each channel carries.
    channels: Vec<Type>,
}

/// What bytecode has to know about a type of collection.
pub struct Contents<'a> {
    pub kind: Kind<'a>,
    /// The slots of an element, of the result of a task or of a value in a channel.
    pub parts: &'a [Ty],
}

pub enum Kind<'a> {
    List,
    /// With the slots of a key.
    Map(&'a [Ty]),
    Task,
    Channel,
    Link,
}

struct StructLayout {
    slots: Vec<Ty>,
    /// Where each field starts, and its type.
    fields: Vec<(usize, Type)>,
    moves: bool,
}

struct EnumLayout {
    slots: Vec<Ty>,
    /// For each variant, where each of its values starts, and its type.
    variants: Vec<Vec<(usize, Type)>>,
    moves: bool,
}

impl<'p> Layouts<'p> {
    pub fn new(program: &'p Program) -> Self {
        let lists = program.lists.iter().enumerate();
        let lists = lists.map(|(id, list)| (Type::List(id), list.is_open));
        let maps = program.maps.iter().enumerate();
        let maps = maps.map(|(id, map)| (Type::Map(id), map.is_open));
        let tasks = program.tasks.iter().enumerate();
        let tasks = tasks.map(|(id, task)| (Type::Task(id), task.is_open));
        let channels = program.channels.iter().enumerate();
        let channels = channels.map(|(id, channel)| (Type::Channel(id), channel.is_open));
        let mut fields = program.structs.iter().flat_map(|s| &s.fields);
        let has_links = fields.any(|field| field.ty == Type::Link);
        let links = [(Type::Link, false), (Type::OwnLink, false)].into_iter();
        let links = links.filter(|_| has_links);
        let all = lists.chain(maps).chain(tasks).chain(channels).chain(links);
        let all: Vec<(Type, bool)> = all.collect();
        let (mut order, mut slots) = (Vec::new(), vec![Ty::Int; all.len()]);
        let mut closed = 0;
        for wanted in [false, true] {
            closed = order.len();
            for (i, &(ty, _)) in all.iter().enumerate().filter(|(_, c)| c.1 == wanted) {
                // If this wraps, code generation reports that there are too many.
                slots[i] = Ty::Collection(CollectionIdx(order.len() as u16));
                order.push(ty);
            }
        }
        let mut layouts = Layouts {
            compound: program.compound(),
            structs: program.structs.iter().map(|_| None).collect(),
            enums: program.enums.iter().map(|_| None).collect(),
            slots,
            order,
            closed,
            params: program.params.iter().map(|param| param.moves()).collect(),
            lists: program.lists.iter().map(|list| list.item).collect(),
            maps: program.maps.iter().map(|m| (m.key, m.value)).collect(),
            tasks: program.tasks.iter().map(|task| task.result).collect(),
            channels: program.channels.iter().map(|c| c.item).collect(),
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
                self.structs[id] = Some(StructLayout {
                    slots,
                    fields,
                    moves: program.structs[id].moves(),
                });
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

    /// What a List holds.
    pub fn item(&self, list: Type) -> Type {
        match list {
            Type::List(id) => self.lists[id],
            _ => unreachable!("checked to be a List"),
        }
    }

    /// The slots a value of this type takes up.
    pub fn slots(&self, ty: Type) -> &[Ty] {
        match ty {
            // A function is the position among those that are values of its type.
            Type::Int | Type::Func(_) => &[Ty::Int],
            // See `cns_bytecode::Native` for what they count.
            Type::Date | Type::Time | Type::Duration => &[Ty::Int],
            // See `cns_bytecode::whole`.
            Type::Small(_) => &[Ty::Int],
            Type::Float | Type::Float32 => &[Ty::Float],
            // See `cns_bytecode::Decimal`.
            Type::Decimal => &[Ty::Int, Ty::Int],
            Type::Bool => &[Ty::Bool],
            Type::String => &[Ty::Str],
            Type::Bytes => &[Ty::Bytes],
            Type::Struct(id) => &self.structs[id].as_ref().expect("laid out").slots,
            Type::Enum(id) => &self.enums[id].as_ref().expect("laid out").slots,
            Type::List(id) => &self.slots[id..=id],
            Type::Map(id) => &self.slots[self.lists.len() + id..][..1],
            Type::Task(id) => &self.slots[self.lists.len() + self.maps.len() + id..][..1],
            Type::Channel(id) => {
                let before = self.lists.len() + self.maps.len() + self.tasks.len();
                &self.slots[before + id..][..1]
            }
            Type::Link => &self.slots[self.slots.len() - 2..][..1],
            Type::OwnLink => &self.slots[self.slots.len() - 1..],
            // Only in generic functions, which are not run. All that counts is
            // that there is something to keep track of.
            Type::Param(_) => &[Ty::Int],
            Type::Unit => &[],
            Type::Trait(_) => unreachable!("no value has a trait as its type"),
            Type::Error => unreachable!("a checked program has no unknown types"),
        }
    }

    /// The types of collection, in the order of their numbers in bytecode.
    pub fn collections(&self) -> Vec<Contents<'_>> {
        let used = self.order[..self.closed].iter();
        used.map(|&ty| {
            let (kind, item) = match ty {
                Type::Link | Type::OwnLink => (Kind::Link, Type::Unit),
                Type::List(id) => (Kind::List, self.lists[id]),
                Type::Map(id) => {
                    let (key, value) = self.maps[id];
                    (Kind::Map(self.slots(key)), value)
                }
                Type::Task(id) => (Kind::Task, self.tasks[id]),
                Type::Channel(id) => (Kind::Channel, self.channels[id]),
                _ => unreachable!("only collections have a number"),
            };
            let parts = self.slots(item);
            Contents { kind, parts }
        })
        .collect()
    }

    pub fn collection(&self, idx: CollectionIdx) -> Type {
        self.order[idx.idx()]
    }

    /// Where part of an element starts within the element, and its type.
    pub fn element(&self, collection: Type, path: &[Step]) -> (usize, Type) {
        let item = match collection {
            Type::List(id) => self.lists[id],
            Type::Map(id) => self.maps[id].1,
            _ => unreachable!("only collections have elements"),
        };
        self.follow(item, path)
    }

    /// The types of the lists with the keys and the values of a map.
    pub fn entries(&self, map: Type) -> (Type, Type) {
        let Type::Map(id) = map else {
            unreachable!("only maps have entries");
        };
        let list = |item| {
            let id = self.lists.iter().position(|&known| known == item);
            Type::List(id.expect("the checker added these"))
        };
        let (key, value) = self.maps[id];
        (list(key), list(value))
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
        self.follow(variable, &place.path)
    }

    fn follow(&self, ty: Type, path: &[Step]) -> (usize, Type) {
        path.iter().fold((0, ty), |(start, ty), &step| {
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
            Type::Struct(id) => self.structs[id].as_ref().expect("laid out").moves,
            Type::List(_) | Type::Map(_) | Type::Task(_) | Type::OwnLink => true,
            Type::Enum(id) => self.enums[id].as_ref().expect("laid out").moves,
            Type::Param(id) => self.params[id],
            _ => false,
        }
    }

    /// Why a value of this type cannot be copied, if that is so.
    pub fn only_one(&self, ty: Type) -> Option<OnlyOne> {
        self.compound.only_one(ty)
    }

    /// Whether this is the slot of a transaction.
    pub fn is_transaction(&self, slot: Ty) -> bool {
        matches!(slot, Ty::Collection(idx) if self.collection(idx) == Type::OwnLink)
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
