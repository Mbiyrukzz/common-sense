//! Changes the program for a browser such that an old one understands it too.
//!
//! The C compiler only uses what the first version of WebAssembly had, and so does our library. But what comes with Rust also
//! has instructions that browsers only know since 2019, and a TV mostly keeps the browser that it was sold with. So this
//! makes others out of them that do the same. If there is anything else that is newer, it says so.
//!
//! The names and numbers here are those of the [specification](https://webassembly.github.io/spec/core/binary/).

use std::collections::BTreeMap;

/// What each file starts with: a name, and the version.
const START: [u8; 8] = *b"\0asm\x01\0\0\0";

/// The kinds of sections.
const CUSTOM: u8 = 0;
const TYPES: u8 = 1;
const IMPORTS: u8 = 2;
const TABLES: u8 = 4;
const MEMORIES: u8 = 5;
const GLOBALS: u8 = 6;
const EXPORTS: u8 = 7;
const ELEMENTS: u8 = 9;
const CODE: u8 = 10;
const DATA: u8 = 11;
/// How many parts the data has. Only newer instructions need that.
const DATA_COUNT: u8 = 12;

/// The kinds of what can be imported and exported.
const FUNCTION: u8 = 0;
const GLOBAL: u8 = 3;

const CALL: u8 = 0x10;

/// The instructions that become calls. Each is `0xfc` with a number. `cns.c` has the functions, and exports them by these names.
const CALLS: [(u32, &str); 10] = [
    (0, "i32.trunc_sat_f32_s"),
    (1, "i32.trunc_sat_f32_u"),
    (2, "i32.trunc_sat_f64_s"),
    (3, "i32.trunc_sat_f64_u"),
    (4, "i64.trunc_sat_f32_s"),
    (5, "i64.trunc_sat_f32_u"),
    (6, "i64.trunc_sat_f64_s"),
    (7, "i64.trunc_sat_f64_u"),
    (10, "memory.copy"),
    (11, "memory.fill"),
];

/// The body of a function that nobody calls: it has no variables, and stops the program.
const NOBODY_CALLS_IT: [u8; 3] = [0, 0x00, 0x0b];

/// What is still to be read.
#[derive(Clone, Copy)]
struct Reader<'a> {
    bytes: &'a [u8],
}

/// A place where the program is not as it should be.
type Wrong = String;

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Wrong> {
        let parts = self.bytes.split_at_checked(count);
        let (taken, rest) = parts.ok_or("it ends too early")?;
        self.bytes = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8, Wrong> {
        Ok(self.take(1)?[0])
    }

    /// A number in as many bytes as it needs, or more. Each of them has 7 bits of it, the lowest ones first.
    fn long(&mut self, is_signed: bool) -> Result<i64, Wrong> {
        let mut number = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            number |= i64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                let is_negative = is_signed && byte & 0x40 != 0 && shift + 7 < 64;
                return Ok(if is_negative {
                    number | -1 << (shift + 7)
                } else {
                    number
                });
            }
        }
        Err("it has a number that is too long".to_string())
    }

    fn number(&mut self) -> Result<u32, Wrong> {
        let number = u32::try_from(self.long(false)?);
        number.map_err(|_| "it has a number that is too large".to_string())
    }

    /// Bytes with their size in front.
    fn sized(&mut self) -> Result<&'a [u8], Wrong> {
        let size = self.number()?;
        self.take(size as usize)
    }

    fn name(&mut self) -> Result<&'a str, Wrong> {
        std::str::from_utf8(self.sized()?).map_err(|_| "it has a name that is no text".to_string())
    }

    /// A value from the start: a number, and that it is the end.
    fn constant(&mut self) -> Result<(), Wrong> {
        match self.byte()? {
            0x41 | 0x42 => drop(self.long(true)?),
            0x43 => drop(self.take(4)?),
            0x44 => drop(self.take(8)?),
            other => return Err(newer(&format!("a value that starts with {other:#04x}"))),
        }
        match self.byte()? {
            0x0b => Ok(()),
            _ => Err(newer("a value that has to be calculated")),
        }
    }
}

fn newer(what: &str) -> Wrong {
    format!("it has {what}, which the first version of WebAssembly does not know")
}

/// Fails if this is no type of a number.
fn check_type(kind: u8) -> Result<(), Wrong> {
    match kind {
        0x7c..=0x7f => Ok(()),
        _ => Err(newer(&format!("the type {kind:#04x}"))),
    }
}

/// Writes a number in as few bytes as possible. The linker leaves room for larger ones.
fn put(to: &mut Vec<u8>, mut number: u32) {
    while number > 0x7f {
        to.push(number as u8 | 0x80);
        number >>= 7;
    }
    to.push(number as u8);
}

/// The same for one that can be negative.
fn put_signed(to: &mut Vec<u8>, mut number: i64) {
    // The highest bit of the last byte is that of all bits above.
    while !(-64..64).contains(&number) {
        to.push(number as u8 | 0x80);
        number >>= 7;
    }
    to.push(number as u8 & 0x7f);
}

fn put_sized(to: &mut Vec<u8>, bytes: &[u8]) {
    put(to, bytes.len() as u32);
    to.extend(bytes);
}

/// Changes a program that the linker has made. All that it needs has to be from modules with these names.
pub fn for_old_browsers(program: &[u8], modules: &[&str]) -> Result<Vec<u8>, Wrong> {
    let mut rest = Reader { bytes: program };
    if rest.take(START.len())? != START {
        return Err("it is no WebAssembly, or another version of it".to_string());
    }
    let mut sections = Vec::new();
    while !rest.bytes.is_empty() {
        let kind = rest.byte()?;
        let bytes = rest.sized()?;
        sections.push((kind, Reader { bytes }));
    }
    let find = |wanted: u8| {
        let mut sections = sections.iter();
        let found = sections.find(|(kind, _)| *kind == wanted);
        found.map_or(Reader { bytes: &[0] }, |(_, section)| *section)
    };
    let first = check_imports(find(IMPORTS), modules)?;
    let (exports, functions) = without_calls(find(EXPORTS))?;
    let code = Code { first, functions }.change(find(CODE))?;

    let mut changed = START.to_vec();
    for (kind, section) in sections {
        let new = match kind {
            // Names, and which newer instructions there are.
            CUSTOM | DATA_COUNT => continue,
            IMPORTS => section.bytes,
            EXPORTS => &exports,
            CODE => &code,
            _ => {
                check(kind, section)?;
                section.bytes
            }
        };
        changed.push(kind);
        put_sized(&mut changed, new);
    }
    Ok(changed)
}

/// Fails if another section has something newer. They stay as they are.
fn check(kind: u8, mut section: Reader) -> Result<(), Wrong> {
    let count = section.number()?;
    for _ in 0..count {
        match kind {
            TYPES => {
                if section.byte()? != 0x60 {
                    return Err(newer("a type that is no function"));
                }
                section.sized()?.iter().copied().try_for_each(check_type)?;
                let results = section.sized()?;
                results.iter().copied().try_for_each(check_type)?;
                if results.len() > 1 {
                    return Err(newer("a function with several results"));
                }
            }
            TABLES | MEMORIES => {
                if kind == TABLES && section.byte()? != 0x70 {
                    return Err(newer("a table with other things than functions"));
                }
                let limits = section.byte()?;
                section.number()?;
                match limits {
                    0 => {}
                    1 => drop(section.number()?),
                    _ => return Err(newer("a table or memory of another kind")),
                }
            }
            GLOBALS => {
                check_type(section.byte()?)?;
                section.byte()?;
                section.constant()?;
            }
            ELEMENTS | DATA => {
                if section.number()? != 0 {
                    return Err(newer("data that is not there from the start"));
                }
                section.constant()?;
                match kind {
                    DATA => drop(section.sized()?),
                    _ => {
                        for _ in 0..section.number()? {
                            section.number()?;
                        }
                    }
                }
            }
            // The types of all functions, or the one that starts by itself.
            3 | 8 => return Ok(()),
            _ => return Err(newer(&format!("a part of the kind {kind}"))),
        }
    }
    match section.bytes.is_empty() {
        true => Ok(()),
        false => Err(format!("a part of the kind {kind} is longer than it says")),
    }
}

/// Gives how many functions come from outside.
fn check_imports(mut section: Reader, modules: &[&str]) -> Result<u32, Wrong> {
    let count = section.number()?;
    for _ in 0..count {
        let (module, name) = (section.name()?, section.name()?);
        if section.byte()? != FUNCTION {
            return Err(format!(
                "it needs `{name}` from outside, which is no function"
            ));
        }
        section.number()?;
        if !modules.contains(&module) {
            return Err(format!(
                "C in it needs `{name}`, which only a system has; so it cannot use `printf`, files or the clock there"
            ));
        }
    }
    Ok(count)
}

/// The functions that instructions become calls of, by the numbers of these. Each comes with its own number.
type Functions = BTreeMap<u32, u32>;

/// Takes them out of what the page sees.
fn without_calls(mut section: Reader) -> Result<(Vec<u8>, Functions), Wrong> {
    let mut functions = Functions::new();
    let (mut others, mut kept) = (0, Vec::new());
    for _ in 0..section.number()? {
        let name = section.name()?;
        let (kind, index) = (section.byte()?, section.number()?);
        let mut calls = CALLS.iter();
        if let Some((number, _)) = calls.find(|(_, instead)| *instead == name) {
            functions.insert(*number, index);
            continue;
        }
        if kind == GLOBAL {
            return Err(newer(&format!("the variable `{name}` for the page")));
        }
        others += 1;
        put_sized(&mut kept, name.as_bytes());
        kept.push(kind);
        put(&mut kept, index);
    }
    let mut section = Vec::new();
    put(&mut section, others);
    section.extend(kept);
    Ok((section, functions))
}

struct Code {
    /// The number of the first function here. Those from outside come before it.
    first: u32,
    functions: Functions,
}

impl Code {
    fn change(&self, mut section: Reader) -> Result<Vec<u8>, Wrong> {
        let count = section.number()?;
        let mut used = Vec::new();
        let mut bodies = Vec::new();
        for _ in 0..count {
            let body = Reader {
                bytes: section.sized()?,
            };
            bodies.push(self.change_body(body, &mut used)?);
        }
        for function in self.functions.values() {
            let at = function.checked_sub(self.first);
            let body = at.and_then(|at| bodies.get_mut(at as usize));
            let body = body.ok_or("a function that it needs is missing")?;
            if !used.contains(function) {
                *body = NOBODY_CALLS_IT.to_vec();
            }
        }
        let mut changed = Vec::new();
        put(&mut changed, count);
        bodies.iter().for_each(|body| put_sized(&mut changed, body));
        Ok(changed)
    }

    /// Changes one function, and notes which others it calls instead of instructions.
    fn change_body(&self, mut body: Reader, used: &mut Vec<u32>) -> Result<Vec<u8>, Wrong> {
        let mut to = Vec::with_capacity(body.bytes.len());
        // Its variables, as groups with the same type.
        let groups = body.number()?;
        put(&mut to, groups);
        for _ in 0..groups {
            put(&mut to, body.number()?);
            let kind = body.byte()?;
            check_type(kind)?;
            to.push(kind);
        }
        while !body.bytes.is_empty() {
            let instruction = body.byte()?;
            let others: &[u8] = match instruction {
                // `i32.extend8_s` and `i32.extend16_s`: to the left and back, so that the sign is in all bits above.
                0xc0 => &[0x41, 24, 0x74, 0x41, 24, 0x75],
                0xc1 => &[0x41, 16, 0x74, 0x41, 16, 0x75],
                // The same for 64 bits.
                0xc2 => &[0x42, 56, 0x86, 0x42, 56, 0x87],
                0xc3 => &[0x42, 48, 0x86, 0x42, 48, 0x87],
                // `i64.extend32_s`: to 32 bits, and from there.
                0xc4 => &[0xa7, 0xac],
                0xfc => {
                    let number = body.number()?;
                    let function = self.functions.get(&number);
                    let function = *function
                        .ok_or_else(|| newer(&format!("the instruction 0xfc {number}")))?;
                    // `memory.copy` goes from one memory to another, and `memory.fill` has one.
                    let memories = match number {
                        10 => 2,
                        11 => 1,
                        _ => 0,
                    };
                    for _ in 0..memories {
                        only_one_memory(body.number()?)?;
                    }
                    used.push(function);
                    to.push(CALL);
                    put(&mut to, function);
                    continue;
                }
                _ => {
                    to.push(instruction);
                    copy_rest(instruction, &mut body, &mut to)?;
                    continue;
                }
            };
            to.extend(others);
        }
        Ok(to)
    }
}

fn only_one_memory(number: u32) -> Result<(), Wrong> {
    match number {
        0 => Ok(()),
        _ => Err(newer("a second memory")),
    }
}

/// Copies what belongs to an instruction.
fn copy_rest(instruction: u8, body: &mut Reader, to: &mut Vec<u8>) -> Result<(), Wrong> {
    match instruction {
        0x00 | 0x01 | 0x05 | 0x0b | 0x0f | 0x1a | 0x1b | 0x45..=0xbf => {}
        // `block`, `loop` and `if` say which type of result they have.
        0x02..=0x04 => {
            let kind = body.byte()?;
            // None.
            if kind != 0x40 {
                check_type(kind)?;
            }
            to.push(kind);
        }
        // `br`, `br_if`, `call`, and those for variables.
        0x0c | 0x0d | CALL | 0x20..=0x24 => put(to, body.number()?),
        // `br_table`: the places to go to, and the one for all other numbers.
        0x0e => {
            let count = body.number()?;
            put(to, count);
            for _ in 0..=count {
                put(to, body.number()?);
            }
        }
        // `call_indirect`: a type, and in newer versions the number of a table.
        0x11 => {
            put(to, body.number()?);
            if body.number()? != 0 {
                return Err(newer("a second table"));
            }
            to.push(0);
        }
        // Reading and writing memory: how the address is aligned, and what to add to it.
        0x28..=0x3e => {
            let align = body.number()?;
            if align > 3 {
                return Err(newer("a second memory"));
            }
            put(to, align);
            put(to, body.number()?);
        }
        // `memory.size` and `memory.grow`.
        0x3f | 0x40 => {
            only_one_memory(body.number()?)?;
            to.push(0);
        }
        // Numbers.
        0x41 | 0x42 => put_signed(to, body.long(true)?),
        0x43 => to.extend(body.take(4)?),
        0x44 => to.extend(body.take(8)?),
        _ => return Err(newer(&format!("the instruction {instruction:#04x}"))),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use wasmparser::{Validator, WasmFeatures};

    use super::*;

    const I32: u8 = 0x7f;
    const F64: u8 = 0x7c;
    /// The types of all functions.
    const FUNCTIONS: u8 = 3;

    fn section(kind: u8, all: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        put(&mut bytes, all.len() as u32);
        all.iter().for_each(|one| bytes.extend(*one));
        let mut section = vec![kind];
        put_sized(&mut section, &bytes);
        section
    }

    fn export(name: &str, kind: u8, index: u8) -> Vec<u8> {
        let mut bytes = Vec::new();
        put_sized(&mut bytes, name.as_bytes());
        bytes.extend([kind, index]);
        bytes
    }

    fn body(code: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        put_sized(&mut bytes, &[&[0], code, &[0x0b]].concat());
        bytes
    }

    /// The parts of a program with this code in the function `run`.
    fn parts(code: &[u8]) -> Vec<Vec<u8>> {
        let types: [&[u8]; 3] = [
            &[0x60, 0, 0],
            &[0x60, 1, F64, 1, I32],
            &[0x60, 3, I32, I32, I32, 0],
        ];
        vec![
            section(TYPES, &types),
            section(IMPORTS, &[b"\x03cns\x03end\0\0"]),
            section(FUNCTIONS, &[&[0], &[1], &[2]]),
            section(TABLES, &[&[0x70, 1, 1, 1]]),
            section(MEMORIES, &[&[0, 1]]),
            section(GLOBALS, &[&[I32, 1, 0x41, 9, 0x0b]]),
            section(EXPORTS, &[&export("memory", 2, 0), &export("run", 0, 1)]),
            section(ELEMENTS, &[&[0, 0x41, 0, 0x0b, 1, 1]]),
            section(CODE, &[&body(code), &body(&[0x41, 5]), &body(&[])]),
            section(DATA, &[&[0, 0x41, 8, 0x0b, 2, b'h', b'i']]),
        ]
    }

    fn whole(parts: &[Vec<u8>]) -> Vec<u8> {
        [&START[..], &parts.concat()].concat()
    }

    /// As it comes from the linker, with names and with functions that can take the place of instructions.
    fn linked(code: &[u8]) -> Vec<u8> {
        let mut parts = parts(code);
        let all = [
            export("i32.trunc_sat_f64_s", 0, 2),
            export("memory", 2, 0),
            export("memory.copy", 0, 3),
            export("run", 0, 1),
        ];
        parts[6] = section(EXPORTS, &all.each_ref().map(Vec::as_slice));
        parts.insert(8, vec![DATA_COUNT, 1, 1]);
        parts.push([&[CUSTOM, 9][..], b"\x04name\0\x02hi"].concat());
        whole(&parts)
    }

    fn change(program: &[u8]) -> Result<Vec<u8>, Wrong> {
        let changed = for_old_browsers(program, &["cns"])?;
        let old = Validator::new_with_features(WasmFeatures::MVP).validate_all(&changed);
        old.unwrap_or_else(|error| panic!("{error}"));
        Ok(changed)
    }

    /// `run` with this code should become one with the other code.
    fn becomes(code: &[u8], other: &[u8], used: [bool; 2]) {
        let mut wanted = parts(other);
        let bodies = [&body(&[0x41, 5]), &body(&[])];
        let stops = [&[3][..], &NOBODY_CALLS_IT].concat();
        let bodies = [0, 1].map(|at| {
            if used[at] {
                bodies[at].as_slice()
            } else {
                &stops
            }
        });
        wanted[8] = section(CODE, &[&body(other), bodies[0], bodies[1]]);
        assert_eq!(change(&linked(code)), Ok(whole(&wanted)), "{code:x?}");
    }

    #[test]
    fn newer_instructions_become_older_ones() {
        let (drop, both) = (0x1a, [false, false]);
        // The sign of 8 and 16 bits.
        becomes(
            &[0x41, 1, 0xc0, drop],
            &[0x41, 1, 0x41, 24, 0x74, 0x41, 24, 0x75, drop],
            both,
        );
        becomes(
            &[0x41, 1, 0xc1, drop],
            &[0x41, 1, 0x41, 16, 0x74, 0x41, 16, 0x75, drop],
            both,
        );
        becomes(
            &[0x42, 1, 0xc2, drop],
            &[0x42, 1, 0x42, 56, 0x86, 0x42, 56, 0x87, drop],
            both,
        );
        becomes(
            &[0x42, 1, 0xc3, drop],
            &[0x42, 1, 0x42, 48, 0x86, 0x42, 48, 0x87, drop],
            both,
        );
        becomes(&[0x42, 1, 0xc4, drop], &[0x42, 1, 0xa7, 0xac, drop], both);
        // Calls. A function that nobody needs gets shorter.
        let number = [&[0x44][..], &1.5f64.to_le_bytes()].concat();
        let (from, to) = ([0xfc, 2, drop], [CALL, 2, drop]);
        becomes(
            &[&number[..], &from].concat(),
            &[&number[..], &to].concat(),
            [true, false],
        );
        let three = [0x41, 1, 0x41, 2, 0x41, 3];
        let (from, to) = ([0xfc, 10, 0, 0], [CALL, 3]);
        becomes(
            &[&three[..], &from].concat(),
            &[&three[..], &to].concat(),
            [false, true],
        );
    }

    #[test]
    fn numbers_take_up_as_little_as_possible() {
        let both = [false, false];
        // The linker writes them like this, as it does not know them from the start.
        becomes(&[CALL, 0x80, 0x80, 0x80, 0x80, 0], &[CALL, 0], both);
        for (long, short) in [
            (&[0x41, 0xff, 0xff, 0xff, 0xff, 0x7f][..], &[0x41, 0x7f][..]),
            (&[0x41, 0xc0, 0x80, 0x80, 0x80, 0], &[0x41, 0xc0, 0]),
            (&[0x41, 0xbf, 0xff, 0xff, 0xff, 0x7f], &[0x41, 0xbf, 0x7f]),
            (&[0x42, 0x80, 0x80, 0], &[0x42, 0]),
        ] {
            becomes(&[long, &[0x1a]].concat(), &[short, &[0x1a]].concat(), both);
        }
        for number in [i64::MIN, i64::MAX, -1, 63, 64, -64, -65, 1 << 40] {
            let mut code = vec![0x42];
            put_signed(&mut code, number);
            let read = Reader { bytes: &code[1..] }.long(true);
            assert_eq!(read, Ok(number));
            code.push(0x1a);
            becomes(&code, &code, both);
        }
    }

    #[test]
    fn all_other_instructions_stay() {
        let code: &[u8] = &[
            // `block`, `loop`, `if` with a result, `else`, `br_table`
            0x02, 0x40, 0x03, 0x40, 0x41, 1, 0x04, I32, 0x41, 2, 0x05, 0x41, 3, 0x0b, 0x0e, 1, 0, 1,
            0x0b, 0x0b, // `br_if`, and reading and writing the memory
            0x02, 0x40, 0x41, 8, 0x2d, 0, 200, 1, 0x0d, 0, 0x0c, 0, 0x0b, 0x41, 0, 0x42, 5, 0x37,
            3, 16, // `call_indirect`, `global.get`, `memory.grow`, `memory.size`
            0x23, 0, 0x11, 0, 0, 0x23, 0, 0x40, 0, 0x1a, 0x3f, 0, 0x1a,
            // `f32.const`, `return`
            0x43, 0, 0, 0x80, 0x3f, 0x1a, 0x0f,
        ];
        becomes(code, code, [false, false]);
    }

    /// Whoever builds a program should hear it, and not whoever has an old TV.
    #[test]
    fn anything_else_that_is_newer_is_an_error() {
        let knows = |what: &str| {
            format!("it has {what}, which the first version of WebAssembly does not know")
        };
        let codes: [(&[u8], &str); 9] = [
            (&[0xfc, 0], "the instruction 0xfc 0"),
            (&[0xfc, 8, 0, 0], "the instruction 0xfc 8"),
            (&[0xfd, 12], "the instruction 0xfd"),
            (&[0xfe, 0], "the instruction 0xfe"),
            (&[0x12, 0], "the instruction 0x12"),
            (&[0xd0, 0x70], "the instruction 0xd0"),
            (&[0x11, 0, 1], "a second table"),
            (&[0x02, 0], "the type 0x00"),
            (&[0x3f, 1], "a second memory"),
        ];
        for (code, what) in codes {
            assert_eq!(change(&linked(code)), Err(knows(what)), "{code:x?}");
        }
        let sections: [(usize, u8, &[u8], &str); 11] = [
            (
                0,
                TYPES,
                &[0x60, 0, 2, I32, I32],
                "a function with several results",
            ),
            (0, TYPES, &[0x60, 1, 0x7b, 0], "the type 0x7b"),
            (0, TYPES, &[0x5f, 0], "a type that is no function"),
            (
                3,
                TABLES,
                &[0x6f, 0, 1],
                "a table with other things than functions",
            ),
            (4, MEMORIES, &[3, 1, 1], "a table or memory of another kind"),
            (
                5,
                GLOBALS,
                &[I32, 0, 0x23, 0, 0x0b],
                "a value that starts with 0x23",
            ),
            (
                5,
                GLOBALS,
                &[I32, 0, 0x41, 0, 0x41, 1, 0x6a, 0x0b],
                "a value that has to be calculated",
            ),
            (
                6,
                EXPORTS,
                &[1, b'x', GLOBAL, 0],
                "the variable `x` for the page",
            ),
            (
                7,
                ELEMENTS,
                &[1, 0, 1, 1],
                "data that is not there from the start",
            ),
            (
                9,
                DATA,
                &[1, 1, b'x'],
                "data that is not there from the start",
            ),
            (9, 13, &[0, 0], "a part of the kind 13"),
        ];
        for (at, kind, bytes, what) in sections {
            let mut parts = parts(&[]);
            parts[at] = section(kind, &[bytes]);
            assert_eq!(change(&whole(&parts)), Err(knows(what)), "{bytes:x?}");
        }
        for (import, why) in [
            (
                &b"\x16wasi_snapshot_preview1\x08fd_write\0\0"[..],
                "C in it needs `fd_write`, which only a system has; so it cannot use `printf`, files or the clock there",
            ),
            (
                b"\x03cns\x03all\x02\0\x01",
                "it needs `all` from outside, which is no function",
            ),
        ] {
            let mut parts = parts(&[]);
            parts[1] = section(IMPORTS, &[import]);
            assert_eq!(change(&whole(&parts)), Err(why.to_string()));
        }
    }

    /// It only comes from the linker. But nothing here should trust that.
    #[test]
    fn a_damaged_program_is_an_error() {
        let program = linked(&[0x41, 1, 0xc0, 0x1a, 0x42, 0x80, 0x80, 0, 0x1a]);
        assert!(change(&program).is_ok());
        for end in 0..program.len() {
            // Without the last part, which has only names, it is still a whole one. So it is after each other part, too.
            let _ = for_old_browsers(&program[..end], &["cns"]);
            for byte in [0, 1, 0x7f, 0x80, 0xff] {
                let mut changed = program.clone();
                changed[end] = byte;
                let _ = for_old_browsers(&changed, &["cns"]);
            }
        }
        for bytes in [&b""[..], b"\0asm", b"\0asm\x02\0\0\0", b"#!/bin/sh"] {
            assert!(for_old_browsers(bytes, &["cns"]).is_err());
        }
    }
}
