//! Raw memory. Random programs write, copy and read all kinds of values, in the VM and natively, and know what has to
//! be where. At the end C looks at the same memory. The rest is about mistakes, and about devices, for which each access
//! counts.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;
#[allow(dead_code)]
#[path = "common/random_layouts.rs"]
mod random_layouts;

use std::path::Path;
use std::process::{Command, Output};

use common::Random;
use native::{build_watched, cns, scratch, text};
use random_layouts::{NUMBERS, Ty, Writer};

/// No value in the memory is larger.
const MOST_BYTES: usize = 160;

/// Memory that the program has allocated.
struct Area {
    name: String,
    item: Ty,
    count: usize,
    /// What has to be there. `None` if nobody has written it.
    bytes: Vec<Option<u8>>,
    is_there: bool,
}

struct Programs {
    types: Writer,
    areas: Vec<Area>,
    /// The statements so far, and what C knows about the memory.
    main: String,
    functions: Vec<String>,
    c: String,
    checks: usize,
}

impl Programs {
    fn random(&mut self) -> &mut Random {
        &mut self.types.random
    }

    fn size(&self, ty: &Ty) -> usize {
        match ty {
            Ty::Number(number) => NUMBERS[*number].2,
            Ty::Array(item, count) => count * self.size(item),
            Ty::Struct(id) => self.types.structs[*id].size,
        }
    }

    /// The bytes of some value.
    fn value(&mut self, ty: &Ty) -> Vec<u8> {
        match ty {
            Ty::Number(number) => {
                let (name, _, size) = NUMBERS[*number];
                let quarters = self.random().below(4000) as f64 / 4.0 - 500.0;
                match name {
                    "Float" => quarters.to_le_bytes().to_vec(),
                    "Float32" => (quarters as f32).to_le_bytes().to_vec(),
                    _ => {
                        let any = self.random().next() >> 7;
                        let any = self.random().pick(&[any, 0, 1, u64::MAX]);
                        any.to_le_bytes()[..size].to_vec()
                    }
                }
            }
            Ty::Array(item, count) => (0..*count).flat_map(|_| self.value(item)).collect(),
            Ty::Struct(id) => {
                let fields = self.types.structs[*id].fields.clone();
                fields.iter().flat_map(|(_, ty)| self.value(ty)).collect()
            }
        }
    }

    /// These bytes as a value in the source, if they are one that is easy to write.
    fn written(&self, ty: &Ty, bytes: &[u8]) -> Option<String> {
        match ty {
            Ty::Number(number) => {
                let (name, _, size) = NUMBERS[*number];
                let mut all = [0; 8];
                all[..size].copy_from_slice(bytes);
                let whole = u64::from_le_bytes(all);
                let float = match name {
                    "Float" => f64::from_le_bytes(all),
                    "Float32" => f32::from_bits(whole as u32).into(),
                    _ if name.starts_with('U') => return Some(whole.to_string()),
                    _ => {
                        let unused = 64 - 8 * size;
                        let signed = (whole << unused) as i64 >> unused;
                        return (signed != i64::MIN).then(|| signed.to_string());
                    }
                };
                let is_simple = float.abs() < 1000.0 && (float * 4.0).fract() == 0.0;
                let is_minus_zero = float == 0.0 && float.is_sign_negative();
                (is_simple && !is_minus_zero).then(|| format!("{float:?}"))
            }
            Ty::Array(item, _) => {
                let items = bytes.chunks(self.size(item));
                let items = items.map(|bytes| self.written(item, bytes));
                let items: Option<Vec<String>> = items.collect();
                Some(format!("[{}]", items?.join(", ")))
            }
            Ty::Struct(id) => {
                let mut rest = bytes;
                let fields = self.types.structs[*id].fields.iter().map(|(name, ty)| {
                    let (first, after) = rest.split_at(self.size(ty));
                    rest = after;
                    Some(format!("{name}: {}", self.written(ty, first)?))
                });
                let fields: Option<Vec<String>> = fields.collect();
                Some(format!("S{id} {{ {} }}", fields?.join(", ")))
            }
        }
    }

    fn line(&mut self, line: &str) {
        self.main += &format!("    {line}\n");
    }

    /// Lets the program compare something.
    fn check(&mut self, is_fine: &str) {
        self.checks += 1;
        let number = self.checks;
        self.line(&format!("check({number}, {is_fine})"));
    }

    fn allocate(&mut self) {
        // The programs write every value out, and the C compiler is slow with long ones.
        let mut item = self.types.ty(0);
        while self.size(&item) > MOST_BYTES {
            item = self.types.ty(0);
        }
        let count = 1 + self.random().below(9);
        let name = format!("p{}", self.areas.len());
        let ty = self.types.name(&item);
        self.line(&format!(
            "let {name}: Pointer<{ty}> = unsafe {{ raw.allocate({count}) }}"
        ));
        let bytes = vec![None; count * self.size(&item)];
        let area = Area {
            name,
            item,
            count,
            bytes,
            is_there: true,
        };
        self.areas.push(area);
    }

    /// One of the areas that are there.
    fn area(&mut self) -> usize {
        let there = self.areas.iter().enumerate();
        let there: Vec<usize> = there
            .filter(|(_, area)| area.is_there)
            .map(|(i, _)| i)
            .collect();
        self.random().pick(&there)
    }

    /// A Pointer into an area, and the position in it that this means.
    fn pointer(&mut self, area: usize) -> (String, usize) {
        let Area { name, count, .. } = &self.areas[area];
        let (name, count) = (name.clone(), *count);
        let start = self.random().below(count);
        match self.random().below(4) {
            0 => (format!("{name}.plus({start})"), start),
            1 => (format!("{name}.plus(same({start}))"), start),
            2 => (
                format!("again({name}.plus({count})).plus({start} - {count})"),
                start,
            ),
            _ => (name, 0),
        }
    }

    fn position(&mut self, at: isize) -> String {
        match self.random().percent(50) {
            true => format!("same({at})"),
            false => at.to_string(),
        }
    }

    /// Does something in a function of its own. One that does all of it would take the C compiler minutes.
    fn act(&mut self) {
        let before = std::mem::take(&mut self.main);
        self.change();
        let body = std::mem::replace(&mut self.main, before);
        if body.contains("raw.allocate(") {
            self.main += &body;
            return;
        }
        let is_used = |area: &&Area| {
            let ends = [".", ",", ")"];
            ends.iter()
                .any(|end| body.contains(&format!("{}{end}", area.name)))
        };
        let used: Vec<&Area> = self.areas.iter().filter(is_used).collect();
        let names: Vec<&str> = used.iter().map(|area| area.name.as_str()).collect();
        let params: Vec<String> = used
            .iter()
            .map(|area| format!("{}: Pointer<{}>", area.name, self.types.name(&area.item)))
            .collect();
        let number = self.functions.len();
        let function = format!("fn act{number}({}) {{\n{body}}}\n", params.join(", "));
        self.main += &format!("    act{number}({})\n", names.join(", "));
        self.functions.push(function);
    }

    /// Does something, and notes what has to be in the memory after that.
    fn change(&mut self) {
        let i = self.area();
        let (item, count) = (self.areas[i].item.clone(), self.areas[i].count);
        let size = self.size(&item);
        let (pointer, start) = self.pointer(i);
        let at = self.random().below(count);
        let by = self.position(at as isize - start as isize);
        let bytes_at = at * size..(at + 1) * size;
        match self.random().below(100) {
            0..30 => {
                let value = self.value(&item);
                let Some(written) = self.written(&item, &value) else {
                    return;
                };
                let ty = self.types.name(&item);
                self.line("if true {");
                self.line(&format!("    let value: {ty} = {written}"));
                match self.random().percent(30) {
                    true => self.line(&format!("    write_at({pointer}, {by}, value)")),
                    false => self.line(&format!("    unsafe {{ {pointer}.write({by}, value) }}")),
                }
                self.line("}");
                self.set(i, bytes_at.start, &value);
            }
            30..55 => {
                let known: Option<Vec<u8>> =
                    self.areas[i].bytes[bytes_at].iter().copied().collect();
                let Some(written) = known.and_then(|bytes| self.written(&item, &bytes)) else {
                    return;
                };
                let read = match self.random().percent(30) {
                    true => format!("read_at({pointer}, {by})"),
                    false => format!("unsafe {{ {pointer}.read({by}) }}"),
                };
                self.check(&format!("{read} == {written}"));
            }
            55..65 => {
                let value = self.value(&item);
                let Some(written) = self.written(&item, &value) else {
                    return;
                };
                let many = self.random().below(count - start + 1);
                self.line(&format!(
                    "unsafe {{ raw.fill({pointer}, {written}, same({many})) }}"
                ));
                for k in 0..many {
                    self.set(i, (start + k) * size, &value);
                }
            }
            65..78 => {
                // To another place in the same, or in one with the same type.
                let others = 0..self.areas.len();
                let fits = |k: &usize| self.areas[*k].is_there && self.areas[*k].item == item;
                let others: Vec<usize> = others.filter(fits).collect();
                let to = self.random().pick(&others);
                let (target, first) = self.pointer(to);
                let most = (count - start).min(self.areas[to].count - first);
                let many = self.random().below(most + 1);
                self.line(&format!(
                    "unsafe {{ raw.copy({pointer}, {target}, {many}) }}"
                ));
                let bytes = self.areas[i].bytes[start * size..(start + many) * size].to_vec();
                self.areas[to].bytes[first * size..][..bytes.len()].copy_from_slice(&bytes);
            }
            78..86 => {
                let from = start * size;
                let many = self.random().below((count * size - from).min(60) + 1);
                let known: Option<Vec<u8>> = self.areas[i].bytes[from..from + many]
                    .iter()
                    .copied()
                    .collect();
                let Some(known) = known else { return };
                let list = known.iter().map(u8::to_string).collect::<Vec<_>>();
                self.check(&format!(
                    "unsafe {{ {pointer}.read_bytes({many}) }} == bytes([{}])",
                    list.join(", ")
                ));
            }
            86..91 => {
                let from = start * size;
                let many = self.random().below((count * size - from).min(12) + 1);
                let new: Vec<u8> = (0..many).map(|_| self.random().below(256) as u8).collect();
                let list = new.iter().map(u8::to_string).collect::<Vec<_>>();
                self.line(&format!(
                    "unsafe {{ {pointer}.write_bytes(bytes([{}])) }}",
                    list.join(", ")
                ));
                self.set(i, from, &new);
            }
            91..97 => {
                // As a number of another type.
                let other = Ty::Number(self.random().below(NUMBERS.len()));
                let (step, name) = (self.size(&other), self.types.name(&other));
                let from = self.random().below(count * size / step + 1) * step;
                if from + step > count * size {
                    return;
                }
                let place = self.areas[i].name.clone();
                self.line("if true {");
                self.line(&format!(
                    "    let other: Pointer<{name}> = raw.at({place}.address() + {from})"
                ));
                let known = &self.areas[i].bytes[from..from + step];
                let known: Option<Vec<u8>> = known.iter().copied().collect();
                if let Some(written) = known.and_then(|bytes| self.written(&other, &bytes)) {
                    self.check(&format!("unsafe {{ other.read(0) }} == {written}"));
                }
                let value = self.value(&other);
                if let Some(written) = self.written(&other, &value) {
                    self.line(&format!("    unsafe {{ other.write(0, {written}) }}"));
                    self.set(i, from, &value);
                }
                self.line("}");
            }
            _ => {
                let there = self.areas.iter().filter(|area| area.is_there).count();
                if there > 2 {
                    let name = self.areas[i].name.clone();
                    self.line(&format!("unsafe {{ raw.free({name}) }}"));
                    self.areas[i].is_there = false;
                    self.allocate();
                }
            }
        }
        let far = at * size;
        let Area { name, is_there, .. } = &self.areas[i];
        if *is_there {
            let name = name.clone();
            self.check(&format!(
                "{name}.plus(same({at})).address() == {name}.address() + {far}"
            ));
        }
    }

    fn set(&mut self, area: usize, start: usize, bytes: &[u8]) {
        for (to, &byte) in self.areas[area].bytes[start..].iter_mut().zip(bytes) {
            *to = Some(byte);
        }
    }

    /// Lets C look at everything, and frees it.
    fn end(&mut self) {
        for i in 0..self.areas.len() {
            if !self.areas[i].is_there {
                continue;
            }
            let bytes = &self.areas[i].bytes;
            let known = bytes.iter().enumerate();
            let known = known.filter_map(|(at, byte)| Some(format!("{{{at}, {}}}", (*byte)?)));
            let known: Vec<String> = known.collect();
            self.c += &format!(
                "bool look{i}(const uint8_t *at) {{
    static const struct {{ int at, byte; }} all[] = {{ {} {{-1, 0}} }};
    for (int i = 0; all[i].at >= 0; i++) if (at[all[i].at] != all[i].byte) return false;
    return true;
}}\n",
                known.iter().map(|k| format!("{k}, ")).collect::<String>()
            );
            let name = self.areas[i].name.clone();
            self.line("if in_c {");
            self.check(&format!("unsafe {{ look{i}(raw.at({name}.address())) }}"));
            self.line("}");
            self.line(&format!("unsafe {{ raw.free({name}) }}"));
        }
    }
}

const START: &str = r#"
fn same(n: Int) -> Int { return n }
fn again<T: Layout>(pointer: Pointer<T>) -> Pointer<T> { return raw.at(pointer.address()) }
fn read_at<T: Layout>(from: Pointer<T>, at: Int) -> T { return unsafe { from.read(at) } }
fn write_at<T: Layout>(to: Pointer<T>, at: Int, value: T) { unsafe { to.write(at, value) } }
fn bytes(all: List<UInt8>) -> Bytes { return all.to_bytes() }
fn check(number: Int, is_fine: Bool) { if !is_fine { print("wrong: ${number}") } }
"#;

fn random_program(seed: u64, dir: &Path) {
    let mut programs = Programs {
        types: Writer {
            random: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            structs: Vec::new(),
        },
        areas: Vec::new(),
        main: String::new(),
        functions: Vec::new(),
        c: "#include <stdbool.h>\n#include <stdint.h>\n".to_string(),
        checks: 0,
    };
    let mut start = "import std/raw\n".to_string() + START;
    for id in 0..5 {
        programs.types.add();
        let new = &programs.types.structs[id];
        let fields = new.fields.iter();
        let fields = fields.map(|(name, ty)| format!("    {name}: {}\n", programs.types.name(ty)));
        start += &format!(
            "struct S{id}: Layout {{\n{}}}\n",
            fields.collect::<String>()
        );
    }
    for _ in 0..4 {
        programs.allocate();
    }
    for _ in 0..80 {
        programs.act();
    }
    programs.end();
    let Programs {
        main,
        functions,
        c,
        areas,
        ..
    } = programs;
    start += &functions.concat();
    for (i, _) in areas.iter().enumerate().filter(|(_, area)| area.is_there) {
        start += &format!("extern \"look.c\" {{ fn look{i}(at: Pointer<UInt8>) -> Bool }}\n");
    }
    let main = format!(
        "{start}fn test(in_c: Bool) {{\n{main}    print(\"done\")\n}}
fn main() {{
    let in_c = Env.args().len() > 0
    test(in_c)
    scope {{ for i in 0..2 {{ let _ = spawn test(in_c) }} }}
}}\n"
    );
    std::fs::write(dir.join("main.cns"), main).unwrap();
    std::fs::write(dir.join("look.c"), c).unwrap();
}

fn is_fine(output: &Output, how: &str) {
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    let found = (output.status.code(), out.as_str(), err.as_str());
    assert_eq!(found, (Some(0), "done\ndone\ndone\n", ""), "{how}");
}

/// `CNS_FIRST` says which is the first, and `CNS_PROGRAMS` how many.
#[test]
fn what_was_written_is_there() {
    let number = |name: &str| std::env::var(name).ok().map(|n| n.parse().unwrap());
    let first: usize = number("CNS_FIRST").unwrap_or(1);
    let count = number("CNS_PROGRAMS").unwrap_or(6);
    let dir = scratch("random");
    native::in_parallel(count, |i| {
        let seed = first + i;
        let dir = dir.join(seed.to_string());
        std::fs::create_dir(&dir).unwrap();
        random_program(seed as u64, &dir);
        let main = dir.join("main.cns");
        let main = main.to_str().unwrap();
        is_fine(&cns(&["run", main]), &format!("{main} in the VM"));
        is_fine(&cns(&["run", "--native", main, "--", "c"]), main);

        // Slower, and it looks at its own memory.
        let written = cns(&["build", "--c", dir.to_str().unwrap(), main]);
        assert!(written.status.success(), "{}", text(&written.stderr));
        let watched = dir.join("watched");
        build_watched(&dir, &watched)?;
        let output = Command::new(&watched).arg("c").output().unwrap();
        is_fine(&output, &format!("{main} watched"));
        std::fs::remove_dir_all(dir).unwrap();
        Ok(())
    });
}

/// Runs a program that does this, and gives the exit code, the output and the report.
fn run(dir: &Path, body: &str, options: &[&str]) -> (Option<i32>, String, String) {
    let main = dir.join("main.cns");
    let source = format!("import std/raw\nfn main() {{\n{body}\n}}\n");
    std::fs::write(&main, source).unwrap();
    let output = cns(&[&["run"], options, &[main.to_str().unwrap()]].concat());
    (
        output.status.code(),
        text(&output.stdout),
        text(&output.stderr),
    )
}

/// These are in both, and at the same places.
const EVERYWHERE: &[(&str, &str)] = &[
    (
        "let a: Pointer<Int> = raw.at(none)",
        "[R0032] Stopped: a Pointer always refers to something, and the address 0 stands for nothing",
    ),
    (
        "let a: Pointer<Int> = raw.at(80 + none)\nlet b = a.plus(-10)",
        "[R0032] Stopped: a Pointer always refers to something, and the address 0 stands for nothing",
    ),
    (
        "let a: Pointer<Int> = raw.at(80 + none)\nlet b = a.plus(-11)",
        "[R0032] Stopped: there is no address this far away",
    ),
    (
        "let a: Pointer<UInt8> = raw.at(~none)\nlet b = a.plus(1)",
        "[R0032] Stopped: there is no address this far away",
    ),
    (
        "let a: Pointer<Int> = raw.at(80 + none)\nunsafe { a.write(1 << 61, 5) }",
        "[R0032] Stopped: there is no address this far away",
    ),
    (
        "let a: Pointer<Int> = raw.at(80 + none)\nunsafe { raw.copy(a, a, 1 << 61) }",
        "[R0032] Stopped: there is no address this far away",
    ),
    (
        "let a: Pointer<Int> = unsafe { raw.allocate(minus) }",
        "[R0020] Stopped: there cannot be -1 elements",
    ),
    (
        "let a: Pointer<Int> = unsafe { raw.allocate(1 << 61) }",
        "[R0010] Stopped: the program needs more memory than it may use",
    ),
    (
        "let a: Pointer<Int> = unsafe { raw.allocate(1 << 40) }",
        "[R0010] Stopped: the program needs more memory than it may use",
    ),
    (
        "let a: Pointer<Int> = unsafe { raw.allocate(1) }\nunsafe { raw.copy(a, a, minus) }",
        "[R0020] Stopped: there cannot be -1 elements",
    ),
    (
        "let a: Pointer<Int> = unsafe { raw.allocate(1) }\nunsafe { raw.fill(a, 3, minus) }",
        "[R0020] Stopped: there cannot be -1 elements",
    ),
    (
        "let a: Pointer<Int> = unsafe { raw.allocate(1) }\nlet b = unsafe { a.read_bytes(minus) }",
        "[R0020] Stopped: there cannot be -1 elements",
    ),
];

/// These are only noticed in the VM. The start is `let a: Pointer<Int> = unsafe { raw.allocate(2) }`.
const IN_THE_VM: &[(&str, &str)] = &[
    (
        "print(unsafe { a.read(0) })",
        "[R0034] Stopped: nobody has written anything here yet",
    ),
    (
        "unsafe { a.write(2, 5) }",
        "[R0033] Stopped: this needs the bytes 16 to 23, but there are only 0 to 15",
    ),
    (
        "unsafe { a.write(-1, 5) }",
        "[R0033] Stopped: this needs the bytes -8 to -1, but there are only 0 to 15",
    ),
    (
        "unsafe { raw.fill(a, 0, 3) }",
        "[R0033] Stopped: this needs the bytes 0 to 23, but there are only 0 to 15",
    ),
    (
        "unsafe { raw.copy(a, a.plus(1), 2) }",
        "[R0033] Stopped: this needs the bytes 8 to 23, but there are only 0 to 15",
    ),
    (
        "unsafe { a.plus(1).write_bytes(\"123456789\".to_bytes()) }",
        "[R0033] Stopped: this needs the bytes 8 to 16, but there are only 0 to 15",
    ),
    (
        "unsafe { raw.free(a.plus(1)) }",
        "[R0035] Stopped: only all that `raw.allocate` gave can be freed, and this is byte 8 of it",
    ),
    (
        "unsafe { raw.free(a) }\nunsafe { raw.free(a) }",
        "[R0033] Stopped: this memory was freed",
    ),
    (
        "unsafe { raw.free(a) }\nunsafe { a.write(1, 1) }",
        "[R0033] Stopped: this memory was freed",
    ),
    (
        "let b: Pointer<Int> = raw.at(a.address() + 4)\nunsafe { b.write(0, 1) }",
        "[R0036] Stopped: a number of 8 bytes starts at a multiple of 8, which 0x10000000004 is not",
    ),
    (
        "let screen: Pointer<UInt16> = raw.at(0xb8000)\nunsafe { screen.write(3, 0x0741) }",
        "[R0033] Stopped: nothing is at the address 0xb8006: in the VM, there is only what `raw.allocate` gave",
    ),
];

#[test]
fn mistakes_stop_the_program() {
    let dir = scratch("mistakes");
    let start = "let minus = -1\nlet none: UInt64 = 0";
    native::in_parallel(EVERYWHERE.len(), |i| {
        let (body, first) = EVERYWHERE[i];
        let dir = dir.join(i.to_string());
        std::fs::create_dir(&dir).unwrap();
        let body = format!("{start}\n{body}");
        let last = body.lines().count() + 2;
        let vm = run(&dir, &body, &[]);
        assert_eq!((vm.0, vm.1.as_str()), (Some(3), ""), "{body}\n{}", vm.2);
        assert_eq!(vm.2.lines().next(), Some(first), "{body}");
        let place = vm.2.lines().nth(1).unwrap();
        assert!(
            place.contains(&format!("main.cns:{last}:")),
            "{body}\n{}",
            vm.2
        );
        assert_eq!(run(&dir, &body, &["--native"]), vm, "{body}");
        Ok(())
    });
    for (body, first) in IN_THE_VM {
        let body = format!("let a: Pointer<Int> = unsafe {{ raw.allocate(2) }}\n{body}");
        let (code, _, err) = run(&dir, &body, &[]);
        assert_eq!(
            (code, err.lines().next()),
            (Some(3), Some(*first)),
            "{body}"
        );
        let place = format!("main.cns:{}:", body.lines().count() + 2);
        assert!(err.contains(&place), "{body}\n{err}");
    }
}

/// What the program allocates counts, as everything else does.
#[test]
fn raw_memory_has_a_limit() {
    let dir = scratch("limit");
    let forgets = "var all = 0
    while true {
        let a: Pointer<Int> = unsafe { raw.allocate(100000) }
        all += 1
        if all > 100000 { break }
    }";
    let frees = "var all = 0
    while all < 100000 {
        let a: Pointer<Int> = unsafe { raw.allocate(100000) }
        unsafe { a.write(99999, all) }
        all += 1
        unsafe { raw.free(a) }
    }
    print(all)";
    for options in [&[][..], &["--native"]] {
        let (code, _, err) = run(&dir, forgets, options);
        assert_eq!(code, Some(3), "{err}");
        assert!(err.starts_with("[R0010]"), "{err}");
    }
    let frees_less = frees.replace("all < 100000", "all < 2000");
    let done = (Some(0), "2000\n".to_string(), String::new());
    assert_eq!(run(&dir, &frees_less, &[]), done);
    let done = (Some(0), "100000\n".to_string(), String::new());
    assert_eq!(run(&dir, frees, &["--native"]), done);
}

/// A place that others change. If the C compiler could leave out reading it, this would never end.
#[cfg(unix)]
#[test]
fn each_read_looks_again() {
    let dir = scratch("flag");
    let c = r#"
#include <pthread.h>
#include <stdint.h>
#include <unistd.h>
static uint32_t flag;
static void *later(void *all) {
    usleep(100000);
    __atomic_store_n(&flag, 7, __ATOMIC_SEQ_CST);
    return 0;
}
uint32_t *start(void) {
    pthread_t thread;
    pthread_create(&thread, 0, later, 0);
    return &flag;
}
"#;
    std::fs::write(dir.join("flag.c"), c).unwrap();
    let main = "extern \"flag.c\" { fn start() -> Pointer<UInt32> }
fn main() {
    let flag = unsafe { start() }
    while unsafe { flag.read(0) } == 0 {}
    print(unsafe { flag.read(0) })
}
";
    std::fs::write(dir.join("main.cns"), main).unwrap();
    let main = dir.join("main.cns");
    let program = dir.join("program");
    let args = [
        "build",
        "--native",
        main.to_str().unwrap(),
        "-o",
        program.to_str().unwrap(),
    ];
    let built = cns(&args);
    assert!(built.status.success(), "{}", text(&built.stderr));
    let mut limited = Command::new("timeout");
    for output in [
        limited.arg("20").arg(&program).output().unwrap(),
        cns(&["run", "--native", main.to_str().unwrap()]),
    ] {
        assert_eq!(text(&output.stdout), "7\n", "{}", text(&output.stderr));
    }
}

/// A device that notes each access: where it was, whether something was written, and how many bytes have changed.
/// Nobody can touch its memory. If somebody does, the system calls `touched`. That lets the next instruction
/// through, and then `done` closes the door again.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const DEVICE: &str = r#"
#define _GNU_SOURCE
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <ucontext.h>
#include <unistd.h>
enum { SIZE = 4096 };
static unsigned char *device, before[SIZE];
static char notes[1 << 16];
static size_t size, place, is_write;

static void touched(int signal, siginfo_t *info, void *context) {
    greg_t *all = ((ucontext_t *)context)->uc_mcontext.gregs;
    place = (unsigned char *)info->si_addr - device;
    if (place >= SIZE) _exit(9);
    is_write = all[REG_ERR] >> 1 & 1;
    mprotect(device, SIZE, PROT_READ | PROT_WRITE);
    memcpy(before, device, SIZE);
    all[REG_EFL] |= 0x100;
}

static void done(int signal, siginfo_t *info, void *context) {
    int changed = 0;
    for (int i = 0; i < SIZE; i++) changed += before[i] != device[i];
    size += snprintf(notes + size, sizeof notes - size, is_write ? "w%zu:%d " : "r%zu ", place, changed);
    mprotect(device, SIZE, PROT_NONE);
    ((ucontext_t *)context)->uc_mcontext.gregs[REG_EFL] &= ~0x100;
}

void *start(void) {
    struct sigaction action = {.sa_sigaction = touched, .sa_flags = SA_SIGINFO | SA_ONSTACK};
    sigaction(SIGSEGV, &action, 0);
    action.sa_sigaction = done;
    sigaction(SIGTRAP, &action, 0);
    device = mmap(0, SIZE, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    return device;
}

const char *noted(void) {
    size = 0;
    return notes;
}
"#;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn each_access_happens_once_and_in_order() {
    let dir = scratch("device");
    std::fs::write(dir.join("device.c"), DEVICE).unwrap();
    let main = r#"
import std/raw

extern "device.c" {
    fn start() -> Pointer<UInt32>
    fn noted() -> String
}

struct Command: Layout { kind: UInt8, flags: UInt8, size: UInt16, place: UInt32, data: Array<UInt16, 4>, all: Float }

fn main() {
    let device = unsafe { start() }
    unsafe {
        // The first one would be of no use in other memory.
        device.write(1, ~0)
        device.write(1, 0)
        device.write(1, ~0)
        device.read(5)
        let same = device.read(5)
        print(device.read(5) == same)
    }
    print(unsafe { noted() })

    let command: Pointer<Command> = raw.at(device.address() + 64)
    let one = Command { kind: 1, flags: 2, size: 0x0303, place: 0x04040404, data: [0x0505, 0x0606, 0x0707, 0x0808], all: -1.1 }
    unsafe { command.write(1, one) }
    print(unsafe { command.read(1) } == one)
    print(unsafe { noted() })

    let small: Pointer<Float32> = raw.at(device.address() + 128)
    let byte: Pointer<Int8> = raw.at(device.address() + 200)
    unsafe {
        small.write(0, 1.1)
        for i in 0..3 { byte.write(2 - i, -1) }
        let _ = small.read(0) + small.read(1)
        let _ = byte.read(1)
    }
    print(unsafe { noted() })
}
"#;
    let path = dir.join("main.cns");
    std::fs::write(&path, main).unwrap();
    let program = dir.join("program");
    let (path, out) = (path.to_str().unwrap(), program.to_str().unwrap());
    let built = cns(&["build", "--native", path, "-o", out]);
    assert!(built.status.success(), "{}", text(&built.stderr));
    let quick = cns(&["run", "--native", path]);
    for output in [Command::new(&program).output().unwrap(), quick] {
        assert_eq!(
            text(&output.stdout),
            "true
w4:4 w4:4 w4:4 r20 r20 r20 
true
w88:1 w89:1 w90:2 w92:4 w96:2 w98:2 w100:2 w102:2 w104:8 r88 r89 r90 r92 r96 r98 r100 r102 r104 
w128:4 w202:1 w201:1 w200:1 r128 r132 r201 
",
            "{}",
            text(&output.stderr)
        );
    }
}
