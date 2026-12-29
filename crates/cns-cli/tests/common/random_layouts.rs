//! Random types with a `Layout`, and values of them, as they are written here and in C.

use super::common::Random;

/// The types of numbers, what C calls them, and how many bytes they have.
pub const NUMBERS: [(&str, &str, usize); 10] = [
    ("UInt8", "uint8_t", 1),
    ("Int8", "int8_t", 1),
    ("UInt16", "uint16_t", 2),
    ("Int16", "int16_t", 2),
    ("UInt32", "uint32_t", 4),
    ("Int32", "int32_t", 4),
    ("UInt64", "uint64_t", 8),
    ("Int", "int64_t", 8),
    ("Float32", "float", 4),
    ("Float", "double", 8),
];

#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    Number(usize),
    Array(Box<Ty>, usize),
    /// One of those before.
    Struct(usize),
}

pub struct Struct {
    pub fields: Vec<(String, Ty)>,
    pub size: usize,
    pub align: usize,
}

pub struct Writer {
    pub random: Random,
    pub structs: Vec<Struct>,
}

impl Writer {
    pub fn ty(&mut self, depth: usize) -> Ty {
        match self.random.below(100) {
            percent if percent < 55 || depth > 2 => Ty::Number(self.random.below(NUMBERS.len())),
            percent if percent < 80 || self.structs.is_empty() => {
                let count = self.random.pick(&[1, 2, 3, 5]);
                Ty::Array(Box::new(self.ty(depth + 1)), count)
            }
            _ => Ty::Struct(self.random.below(self.structs.len())),
        }
    }

    /// Its size, and what its place is a multiple of.
    fn memory(&self, ty: &Ty) -> (usize, usize) {
        match ty {
            Ty::Number(number) => (NUMBERS[*number].2, NUMBERS[*number].2),
            Ty::Array(item, count) => {
                let (size, align) = self.memory(item);
                (size * count, align)
            }
            Ty::Struct(id) => (self.structs[*id].size, self.structs[*id].align),
        }
    }

    /// Adds a struct in which every gap is a field.
    pub fn add(&mut self) {
        let bytes = |count| Ty::Array(Box::new(Ty::Number(0)), count);
        let mut fields = Vec::new();
        let (mut size, mut align) = (0_usize, 1);
        for i in 0..1 + self.random.below(6) {
            let ty = self.ty(0);
            let (more, multiple) = self.memory(&ty);
            let start = size.next_multiple_of(multiple);
            if start > size {
                fields.push((format!("gap{i}"), bytes(start - size)));
            }
            fields.push((format!("f{i}"), ty));
            size = start + more;
            align = align.max(multiple);
        }
        let end = size.next_multiple_of(align);
        if end > size {
            fields.push(("rest".to_string(), bytes(end - size)));
        }
        self.structs.push(Struct {
            fields,
            size: end,
            align,
        });
    }

    pub fn name(&self, ty: &Ty) -> String {
        match ty {
            Ty::Number(number) => NUMBERS[*number].0.to_string(),
            Ty::Array(item, count) => format!("Array<{}, {count}>", self.name(item)),
            Ty::Struct(id) => format!("S{id}"),
        }
    }

    pub fn in_c(&self, ty: &Ty, name: &str) -> String {
        match ty {
            Ty::Number(number) => format!("{} {name}", NUMBERS[*number].1),
            Ty::Array(item, count) => self.in_c(item, &format!("{name}[{count}]")),
            Ty::Struct(id) => format!("struct S{id} {name}"),
        }
    }

    /// A value, as it is written here and in C.
    pub fn value(&mut self, ty: &Ty) -> (String, String) {
        match ty {
            Ty::Number(number) => self.number(*number),
            Ty::Array(item, count) => {
                let items = (0..*count).map(|_| self.value(item));
                let (here, there): (Vec<_>, Vec<_>) = items.unzip();
                (
                    format!("[{}]", here.join(", ")),
                    format!("{{{}}}", there.join(", ")),
                )
            }
            Ty::Struct(id) => {
                let fields = self.structs[*id].fields.clone();
                let fields = fields.into_iter().map(|(name, ty)| {
                    let (here, there) = self.value(&ty);
                    (format!("{name}: {here}"), there)
                });
                let (here, there): (Vec<_>, Vec<_>) = fields.unzip();
                (
                    format!("S{id} {{ {} }}", here.join(", ")),
                    format!("{{{}}}", there.join(", ")),
                )
            }
        }
    }

    pub fn number(&mut self, number: usize) -> (String, String) {
        let (name, _, size) = NUMBERS[number];
        if name.starts_with("Float") {
            let text = self.random.pick(&["0.5", "-1.25", "3.0", "0.1", "0.0"]);
            let end = if size == 4 { "f" } else { "" };
            return (text.to_string(), format!("{text}{end}"));
        }
        let bits = 8 * size as u32;
        let is_signed = !name.starts_with('U');
        let any = self.random.next() >> (64 - bits);
        let any = self.random.pick(&[any, 0, 1, u64::MAX >> (64 - bits)]);
        if !is_signed {
            return (any.to_string(), format!("UINT64_C({any})"));
        }
        // C has no way to write the lowest one, and here it needs a calculation.
        let unused = 64 - bits;
        let value = ((any << unused) as i64 >> unused).max(-i64::MAX);
        (value.to_string(), format!("INT64_C({value})"))
    }
}
