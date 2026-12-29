//! Random structs with a `Layout`, which the C compiler gets as well: each has the same size and the same bytes there. This also
//! reads all of them back, from any position, in the VM and natively.

#[allow(dead_code)]
mod common;

use std::fmt::Write;
use std::process::Command;

use common::{Random, cns, folder};

/// The types of numbers, what C calls them, and how many bytes they have.
const NUMBERS: [(&str, &str, usize); 10] = [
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

#[derive(Clone, Debug)]
enum Ty {
    Number(usize),
    Array(Box<Ty>, usize),
    /// One of those before.
    Struct(usize),
}

struct Struct {
    fields: Vec<(String, Ty)>,
    size: usize,
    align: usize,
}

struct Writer {
    random: Random,
    structs: Vec<Struct>,
}

impl Writer {
    fn ty(&mut self, depth: usize) -> Ty {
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
    fn add(&mut self) {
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

    fn name(&self, ty: &Ty) -> String {
        match ty {
            Ty::Number(number) => NUMBERS[*number].0.to_string(),
            Ty::Array(item, count) => format!("Array<{}, {count}>", self.name(item)),
            Ty::Struct(id) => format!("S{id}"),
        }
    }

    fn in_c(&self, ty: &Ty, name: &str) -> String {
        match ty {
            Ty::Number(number) => format!("{} {name}", NUMBERS[*number].1),
            Ty::Array(item, count) => self.in_c(item, &format!("{name}[{count}]")),
            Ty::Struct(id) => format!("struct S{id} {name}"),
        }
    }

    /// A value, as it is written here and in C.
    fn value(&mut self, ty: &Ty) -> (String, String) {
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

    fn number(&mut self, number: usize) -> (String, String) {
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

#[test]
fn layouts_are_those_of_c() {
    const COUNT: usize = 40;
    // Any other number tries others.
    let seed = std::env::var("LAYOUTS").map_or(0, |seed| seed.parse().unwrap());
    let mut writer = Writer {
        random: Random(0x9E37_79B9_7F4A_7C15 ^ seed),
        structs: Vec::new(),
    };
    let mut here = String::from(
        "fn show(bytes: Bytes) {
    var line = \"${bytes.len()}:\"
    for byte in bytes { line = \"${line} ${byte}\" }
    print(line)
}\n",
    );
    let mut there = String::from(
        "#include <stdint.h>
#include <stdio.h>
static void show(const void *at, size_t size) {
    printf(\"%zu:\", size);
    for (size_t i = 0; i < size; i++) printf(\" %d\", ((const unsigned char *)at)[i]);
    puts(\"\");
}\n",
    );
    let (mut here_main, mut there_main) = (String::new(), String::new());
    for i in 0..COUNT {
        // Later ones have more of the others to choose from, and become large.
        if i % 10 == 0 {
            writer.structs.truncate(3);
        }
        writer.add();
        let id = writer.structs.len() - 1;
        let new = &writer.structs[id];
        let fields = |write: &dyn Fn(&str, &Ty) -> String, end: &str| -> String {
            let fields = new.fields.iter();
            fields
                .map(|(name, ty)| format!("    {}{end}\n", write(name, ty)))
                .collect()
        };
        let here_fields = fields(&|name, ty| format!("{name}: {}", writer.name(ty)), "");
        let there_fields = fields(&|name, ty| writer.in_c(ty, name), ";");
        let ty = Ty::Struct(id);
        let (one, one_c) = writer.value(&ty);
        let (other, other_c) = writer.value(&ty);
        // Each struct has a number of its own, although later ones take the place of others.
        let rename = |text: String| {
            let mut text = text;
            for known in (0..=id).rev() {
                let number = match known {
                    0..3 => known,
                    _ => i - (id - known),
                };
                text = text.replace(&format!("S{known}"), &format!("@{number}"));
            }
            text.replace('@', "T")
        };
        let name = rename(format!("S{id}"));
        here += &rename(format!(
            "struct S{id}: Layout {{\n{here_fields}}}
fn test{i}() {{
    let one = {one}
    print(S{id}.SIZE)
    let bytes = one.to_bytes()
    show(bytes)
    let both: Array<S{id}, 2> = [{other}, one]
    show(both.to_bytes())
    print(is_there(S{id}.from_bytes(both.to_bytes(), S{id}.SIZE), one))
    print(is_there(S{id}.from_bytes(\"a\".to_bytes() + bytes, 1), one))
    print(is_there(S{id}.from_bytes(bytes, 1), one))
}}\n"
        ));
        there += &rename(format!(
            "struct S{id} {{\n{there_fields}}};
static void test{i}(void) {{
    static struct S{id} one = {one_c}, both[2] = {{{other_c}, {one_c}}};
    printf(\"%zu\\n\", sizeof(struct S{id}));
    show(&one, sizeof one);
    show(both, sizeof both);
    puts(\"true\\ntrue\\nfalse\");
}}\n"
        ));
        assert!(name.starts_with('T'));
        writeln!(here_main, "    test{i}()").unwrap();
        writeln!(there_main, "    test{i}();").unwrap();
    }
    write!(
        here,
        "fn is_there<T: Plain>(found: Option<T>, wanted: T) -> Bool {{
    return match found {{
        Some(value) => value == wanted
        None => false
    }}
}}
fn main() {{\n{here_main}}}\n"
    )
    .unwrap();
    write!(there, "int main(void) {{\n{there_main}}}\n").unwrap();

    let dir = folder("layouts", &[]);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("here.cns"), here).unwrap();
    std::fs::write(dir.join("there.c"), there).unwrap();
    let compiler = std::env::var("CC").unwrap_or("cc".to_string());
    let made = Command::new(compiler)
        .args(["-o", "there", "there.c"])
        .current_dir(&dir)
        .output();
    let made = made.expect("there is a C compiler");
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let run = |name: &str| {
        let output = Command::new(dir.join(name)).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            output.status.code(),
            text(output.stdout),
            text(output.stderr),
        )
    };
    let (_, wanted, _) = run("there");
    assert_eq!(wanted.lines().count(), 6 * COUNT);

    let (code, _, err) = cns(&dir, &["build", "--native", "here.cns", "-o", "here"]);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = cns(&dir, &["run", "here.cns"]);
    for (how, (code, out, err)) in [("VM", (Some(code), out, err)), ("native", run("here"))] {
        assert_eq!((code, err.as_str()), (Some(0), ""), "{how}");
        for (i, (got, wanted)) in out.lines().zip(wanted.lines()).enumerate() {
            assert_eq!(got, wanted, "{how}: test{}, line {}", i / 6, i % 6);
        }
        assert_eq!(out, wanted, "{how}");
    }
}
