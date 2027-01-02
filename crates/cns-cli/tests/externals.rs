//! Functions in C. Random programs get and give back values of all types that C and cns-lang share, and both
//! sides look at each of them. The rest is about what can go wrong between the two.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;
#[path = "common/random_layouts.rs"]
mod random_layouts;

use std::fmt::Write;
use std::path::Path;
use std::process::{Command, Output};

use common::Random;
use native::{CACHE, build_watched, cns, scratch, text};
use random_layouts::{NUMBERS, Ty, Writer};

/// What a parameter or a result is.
#[derive(Clone, PartialEq)]
enum Kind {
    Nothing,
    Bool,
    Text,
    Bytes,
    /// A number, or the place of a struct or an Array.
    Laid(Ty),
    /// One of two that C has, by the position of their type.
    Pointer(usize),
    /// A function that C calls, by its position.
    Back(usize),
    Option(Box<Kind>),
}

/// A value, as it is written here and there. For a pointer in C, `there` is what it points to.
#[derive(Clone)]
struct Value {
    here: String,
    there: Option<String>,
}

struct Param {
    kind: Kind,
    value: Value,
    /// What it is afterwards.
    change: Option<Value>,
    /// It gets the variable of the one before it, which changes.
    is_same: bool,
}

struct Function {
    name: String,
    params: Vec<Param>,
    result: Kind,
    value: Value,
}

struct Programs {
    types: Writer,
    /// What the pointers in C lead to. `None` is a type that only C knows.
    pointers: Vec<Option<Ty>>,
    /// Each is there twice, with another result.
    backs: Vec<[Function; 2]>,
    /// The sources: a module with half of the functions, the main one, and the C.
    outside: String,
    main: String,
    c: String,
}

impl Programs {
    fn random(&mut self) -> &mut Random {
        &mut self.types.random
    }

    fn number(&mut self) -> Kind {
        Kind::Laid(Ty::Number(self.random().below(NUMBERS.len())))
    }

    /// Something that can come from C as well.
    fn kind(&mut self) -> Kind {
        match self.random().below(100) {
            0..30 => self.number(),
            30..40 => Kind::Bool,
            40..55 => Kind::Text,
            55..85 => Kind::Laid(self.types.ty(0)),
            _ => Kind::Pointer(self.types.random.below(self.pointers.len())),
        }
    }

    fn param(&mut self) -> Kind {
        let kind = match self.random().below(100) {
            0..12 => Kind::Bytes,
            12..30 => Kind::Back(self.types.random.below(self.backs.len())),
            _ => self.kind(),
        };
        let can_miss = !matches!(kind, Kind::Bool | Kind::Laid(Ty::Number(_)));
        match can_miss && self.random().percent(30) {
            true => Kind::Option(Box::new(kind)),
            false => kind,
        }
    }

    fn result(&mut self) -> Kind {
        match self.random().below(100) {
            0..20 => Kind::Nothing,
            20..50 => self.number(),
            50..60 => Kind::Bool,
            percent => {
                let kind = match percent {
                    0..80 => Kind::Text,
                    _ => Kind::Pointer(self.types.random.below(self.pointers.len())),
                };
                match self.random().percent(50) {
                    true => Kind::Option(Box::new(kind)),
                    false => kind,
                }
            }
        }
    }

    fn name(&self, kind: &Kind) -> String {
        match kind {
            Kind::Nothing => String::new(),
            Kind::Bool => "Bool".to_string(),
            Kind::Text => "String".to_string(),
            Kind::Bytes => "Bytes".to_string(),
            Kind::Laid(ty) => self.types.name(ty),
            Kind::Pointer(at) => match &self.pointers[*at] {
                Some(ty) => format!("Pointer<{}>", self.types.name(ty)),
                None => "Pointer<Window>".to_string(),
            },
            Kind::Back(at) => {
                let func = &self.backs[*at][0];
                let params = func.params.iter().map(|param| {
                    let how = if param.change.is_some() { "mut " } else { "" };
                    format!("{how}{}", self.name(&param.kind))
                });
                let params: Vec<String> = params.collect();
                format!("fn({}){}", params.join(", "), self.arrow(&func.result))
            }
            Kind::Option(kind) => format!("Option<{}>", self.name(kind)),
        }
    }

    fn arrow(&self, result: &Kind) -> String {
        match result {
            Kind::Nothing => String::new(),
            _ => format!(" -> {}", self.name(result)),
        }
    }

    /// The type of a parameter or a result in C. A name can follow.
    fn in_c(&self, kind: &Kind) -> String {
        match kind {
            Kind::Nothing => "void ".to_string(),
            Kind::Bool => "bool ".to_string(),
            Kind::Laid(Ty::Number(number)) => format!("{} ", NUMBERS[*number].1),
            Kind::Text => "const char *".to_string(),
            Kind::Back(at) => format!("B{at} "),
            Kind::Option(kind) => self.in_c(kind),
            Kind::Bytes | Kind::Laid(_) | Kind::Pointer(_) => "void *".to_string(),
        }
    }

    fn text(&mut self) -> String {
        let length = self.random().pick(&[0, 1, 2, 7, 7, 31, 32, 33, 5000]);
        let all = ["a", "b", " ", "ë", "€", "😀", "\\n", "\\\"", "x", "yz"];
        let mut text = String::new();
        while text.len() < length {
            text += self.random().pick(&all);
        }
        text
    }

    fn value(&mut self, kind: &Kind) -> Value {
        let value = |here: String, there: String| Value {
            here,
            there: Some(there),
        };
        match kind {
            Kind::Nothing => value(String::new(), String::new()),
            Kind::Bool => {
                let is_true = self.random().percent(50);
                value(is_true.to_string(), is_true.to_string())
            }
            Kind::Text | Kind::Bytes => {
                let text = self.text();
                let quoted = format!("\"{text}\"");
                match kind {
                    Kind::Text => value(quoted.clone(), quoted),
                    _ => value(format!("{quoted}.to_bytes()"), quoted),
                }
            }
            Kind::Laid(ty) => {
                let (here, there) = self.types.value(ty);
                value(here, there)
            }
            Kind::Pointer(at) => {
                let which = self.random().below(2);
                let here = format!("unsafe {{ at{at}({which}) }}");
                value(here, format!("&p{at}[{which}]"))
            }
            Kind::Back(at) => {
                let which = self.random().below(2);
                value(self.backs[*at][which].name.clone(), which.to_string())
            }
            Kind::Option(kind) => match self.random().percent(35) {
                true => Value {
                    here: "None".to_string(),
                    there: None,
                },
                false => {
                    let value = self.value(kind);
                    Value {
                        here: format!("Some({})", value.here),
                        ..value
                    }
                }
            },
        }
    }

    /// Another value of the same type.
    fn change(&mut self, kind: &Kind) -> Option<Value> {
        let can_change = match kind {
            Kind::Bool | Kind::Laid(_) | Kind::Pointer(_) => true,
            Kind::Option(kind) => matches!(**kind, Kind::Pointer(_)),
            _ => false,
        };
        (can_change && self.random().percent(35)).then(|| self.value(kind))
    }

    /// Looks in C whether `name` is this value.
    fn look(&self, kind: &Kind, name: &str, value: &Value, place: &str) -> String {
        let wrong = format!("wrong(\"{place}\");\n");
        let Some(there) = &value.there else {
            return format!("    if ({name}) {wrong}");
        };
        match kind {
            Kind::Option(kind) => self.look(kind, name, value, place),
            Kind::Nothing => String::new(),
            Kind::Text => format!("    if (!{name} || strcmp({name}, {there})) {wrong}"),
            Kind::Bytes => {
                format!("    if (!{name} || memcmp({name}, {there}, sizeof {there} - 1)) {wrong}")
            }
            Kind::Bool | Kind::Pointer(_) => format!("    if ({name} != {there}) {wrong}"),
            Kind::Laid(Ty::Number(_)) => format!("    if ({name} != {there}) {wrong}"),
            Kind::Laid(ty) => {
                let wanted = self.types.in_c(ty, "wanted");
                format!(
                    "    {{ static const {wanted} = {there};
      const void *at = {name};\n      if (!at || (uintptr_t)at % _Alignof(__typeof__(wanted)) || memcmp(at, &wanted, sizeof wanted)) {wrong}    }}\n"
                )
            }
            Kind::Back(at) => {
                let which: usize = there.parse().unwrap();
                self.call_back(*at, which, name, place)
            }
        }
    }

    /// Declares a variable in C with this value.
    fn variable(&self, kind: &Kind, name: &str, value: &Value) -> String {
        let there = value.there.as_deref().unwrap_or("NULL");
        match kind {
            Kind::Laid(ty) => format!("{} = {there};\n", self.types.in_c(ty, name)),
            _ => format!("{}{name} = {there};\n", self.in_c(kind)),
        }
    }

    /// Calls a function in cns-lang from C, and looks at what it gives.
    fn call_back(&self, at: usize, which: usize, name: &str, place: &str) -> String {
        let func = &self.backs[at][which];
        let mut text = format!("    if (!{name}) {{ wrong(\"{place}\"); }} else {{\n");
        let mut args = Vec::new();
        for (i, param) in func.params.iter().enumerate() {
            let is_flat = matches!(
                param.kind,
                Kind::Laid(Ty::Number(_)) | Kind::Bool | Kind::Text
            ) || matches!(param.kind, Kind::Pointer(_));
            text += &self.variable(&param.kind, &format!("v{i}"), &param.value);
            args.push(match is_flat && param.change.is_none() {
                true => format!("v{i}"),
                false => format!("&v{i}"),
            });
        }
        let call = format!("{name}({})", args.join(", "));
        match func.result {
            Kind::Nothing => text += &format!("    {call};\n"),
            _ => {
                text += &format!("    {}r = {call};\n", self.in_c(&func.result));
                text += &self.look(&func.result, "r", &func.value, &format!("{place} result"));
            }
        }
        for (i, param) in func.params.iter().enumerate() {
            let after = param.change.as_ref().unwrap_or(&param.value);
            let is_large = matches!(&param.kind, Kind::Laid(ty) if !matches!(ty, Ty::Number(_)));
            let name = if is_large {
                format!("(&v{i})")
            } else {
                format!("v{i}")
            };
            text += &self.look(&param.kind, &name, after, &format!("{place} after, {i}"));
        }
        text + "    }\n"
    }

    fn function(&mut self, name: String, params: Vec<Kind>, result: Kind) -> Function {
        let mut all: Vec<Param> = Vec::new();
        for kind in params {
            let value = self.value(&kind);
            let change = self.change(&kind);
            let is_mut = change.is_some();
            all.push(Param {
                kind: kind.clone(),
                value: value.clone(),
                change,
                is_same: false,
            });
            if is_mut && self.random().percent(40) {
                all.push(Param {
                    kind,
                    value,
                    change: None,
                    is_same: true,
                });
            }
        }
        Function {
            name,
            params: all,
            value: self.value(&result),
            result,
        }
    }

    fn head(&self, func: &Function) -> String {
        let params = func.params.iter().enumerate().map(|(i, param)| {
            let how = if param.change.is_some() { "mut " } else { "" };
            format!("a{i}: {how}{}", self.name(&param.kind))
        });
        let params: Vec<String> = params.collect();
        format!(
            "fn {}({}){}",
            func.name,
            params.join(", "),
            self.arrow(&func.result)
        )
    }

    /// The parameters and the result in C.
    fn head_in_c(&self, func: &Function, name: &str) -> String {
        let params = func
            .params
            .iter()
            .enumerate()
            .map(|(i, param)| match param.change {
                Some(_) => format!("void *a{i}"),
                None => format!("{}a{i}", self.in_c(&param.kind)),
            });
        let mut params: Vec<String> = params.collect();
        if params.is_empty() {
            params.push("void".to_string());
        }
        format!("{}{name}({})", self.in_c(&func.result), params.join(", "))
    }

    /// Looks here whether `name` is this value.
    fn look_here(&self, kind: &Kind, name: &str, value: &Value, place: &str) -> String {
        let is_wrong = format!("print(\"wrong {place}\")");
        match kind {
            Kind::Nothing => return String::new(),
            Kind::Option(_) if value.there.is_none() => {
                return format!("    if let Some(_) = {name} {{ {is_wrong} }}\n");
            }
            Kind::Option(kind) => {
                let inside = value.here.strip_prefix("Some(").unwrap();
                let value = Value {
                    here: inside.strip_suffix(')').unwrap().to_string(),
                    ..value.clone()
                };
                let look = self.look_here(kind, "found", &value, place);
                return format!(
                    "    match {name} {{\n    Some(found) => {{\n{look}    }}\n    None => {is_wrong}\n    }}\n"
                );
            }
            _ => {}
        }
        let wanted = place.replace([' ', '.', ','], "_");
        format!(
            "    let w_{wanted}: {} = {}\n    if {name} != w_{wanted} {{ {is_wrong} }}\n",
            self.name(kind),
            value.here
        )
    }

    /// Both versions of a function that C calls.
    fn add_back(&mut self) {
        let at = self.backs.len();
        let params = (0..self.random().below(5)).map(|_| self.kind()).collect();
        let result = match self.random().below(4) {
            0 => Kind::Nothing,
            1 => Kind::Bool,
            2 => Kind::Pointer(self.types.random.below(self.pointers.len())),
            _ => self.number(),
        };
        let one = self.function(format!("back{at}a"), params, result);
        let mut other = Function {
            name: format!("back{at}b"),
            params: Vec::new(),
            result: one.result.clone(),
            value: self.value(&one.result.clone()),
        };
        for param in &one.params {
            let is_mut = param.change.is_some();
            other.params.push(Param {
                kind: param.kind.clone(),
                value: self.value(&param.kind),
                change: is_mut.then(|| self.value(&param.kind)),
                is_same: false,
            });
        }
        let ty = self.head_in_c(&one, &format!("(*B{at})"));
        writeln!(self.c, "typedef {ty};").unwrap();
        for func in [&one, &other] {
            let mut body = String::new();
            for (i, param) in func.params.iter().enumerate() {
                let place = format!("{}.{i}", func.name);
                body += &self.look_here(&param.kind, &format!("a{i}"), &param.value, &place);
            }
            for (i, param) in func.params.iter().enumerate() {
                if let Some(change) = &param.change {
                    body += &format!("    a{i} = {}\n", change.here);
                }
            }
            if func.result != Kind::Nothing {
                body += &format!("    return {}\n", func.value.here);
            }
            let text = format!("{} {{\n{body}}}\n", self.head(func));
            self.main += &text;
        }
        self.backs.push([one, other]);
    }

    fn add(&mut self, i: usize) {
        let params = (0..self.random().below(8)).map(|_| self.param()).collect();
        let result = self.result();
        let func = self.function(format!("c{i}"), params, result);

        // In C.
        let mut looks = String::new();
        for (p, param) in func.params.iter().enumerate() {
            let place = format!("{}.{p}", func.name);
            let is_large = matches!(&param.kind, Kind::Laid(ty) if !matches!(ty, Ty::Number(_)));
            let name = match param.change {
                Some(_) if !is_large => {
                    let ty = self.in_c(&param.kind);
                    format!("(*({ty}*)a{p})")
                }
                _ => format!("a{p}"),
            };
            looks += &self.look(&param.kind, &name, &param.value, &place);
        }
        let mut body = looks.clone();
        for (p, param) in func.params.iter().enumerate() {
            let Some(change) = &param.change else {
                continue;
            };
            let new = self.variable(&param.kind, "new", change);
            body += &format!("    {{ static {new}      memcpy(a{p}, &new, sizeof new); }}\n");
        }
        // Those that do not change are still the same.
        for (p, param) in func.params.iter().enumerate() {
            if param.change.is_none() && !matches!(param.kind, Kind::Back(_)) {
                let place = format!("{}.{p} later", func.name);
                body += &self.look(&param.kind, &format!("a{p}"), &param.value, &place);
            }
        }
        if func.result != Kind::Nothing {
            let there = func.value.there.as_deref().unwrap_or("NULL");
            body += &format!("    return {there};\n");
        }
        let head = self.head_in_c(&func, &func.name);
        writeln!(self.c, "{head} {{\n{body}}}").unwrap();

        // The declaration, in one of the two.
        let head = self.head(&func);
        let is_outside = self.random().percent(50) && !head.contains("fn(");
        let library = self.random().pick(&["part.c", "part.c", "m"]);
        let place = if is_outside {
            &mut self.outside
        } else {
            &mut self.main
        };
        *place += &format!("extern \"{library}\" {{\n    pub {head}\n}}\n");
        let mut name = match is_outside {
            true => format!("outside.{}", func.name),
            false => func.name.clone(),
        };
        // A small function around it, which the compiler copies.
        let has_mut = func.params.iter().any(|param| param.change.is_some());
        let is_around = !has_mut && self.random().percent(40);
        if is_around {
            let args = (0..func.params.len()).map(|p| format!("a{p}"));
            let args = args.collect::<Vec<_>>().join(", ");
            let call = format!("unsafe {{ {}({args}) }}", func.name);
            let head = head.replacen(" c", " around", 1);
            let how = if func.result == Kind::Nothing {
                ""
            } else {
                "return "
            };
            let place = if is_outside {
                &mut self.outside
            } else {
                &mut self.main
            };
            *place += &format!("pub {head} {{ {how}{call} }}\n");
            name = name.replace('c', "around");
        }

        // The test.
        let (mut before, mut after) = (String::new(), String::new());
        let mut args: Vec<String> = Vec::new();
        let mut structs = String::new();
        for (p, param) in func.params.iter().enumerate() {
            let place = format!("{}.{p}", func.name);
            let ty = self.name(&param.kind);
            let here = &param.value.here;
            let Some(change) = &param.change else {
                args.push(match param.is_same {
                    true => args[p - 1].trim_start_matches("mut ").to_string(),
                    false if self.types.random.percent(50) => here.clone(),
                    false => {
                        before += &format!("    let v{p}: {ty} = {here}\n");
                        format!("v{p}")
                    }
                });
                continue;
            };
            let name = match self.types.random.below(3) {
                0 => {
                    before += &format!("    var m{p}: {ty} = {here}\n");
                    format!("m{p}")
                }
                1 => {
                    let of = format!("H{i}_{p}");
                    structs += &format!("struct {of} {{ before: Bool, value: {ty} }}\n");
                    before += &format!("    var m{p} = {of} {{ before: true, value: {here} }}\n");
                    format!("m{p}.value")
                }
                _ => {
                    before += &format!("    var m{p}: List<{ty}> = [{here}, {here}]\n");
                    format!("m{p}[1]")
                }
            };
            before += &format!("    let k{p} = {name}\n");
            after += &self.look_here(&param.kind, &name, change, &format!("{place} after"));
            after += &self.look_here(
                &param.kind,
                &format!("k{p}"),
                &param.value,
                &format!("{place} copy"),
            );
            args.push(format!("mut {name}"));
        }
        let call = format!("{name}({})", args.join(", "));
        let call = match is_around {
            true => call,
            false => format!("unsafe {{ {call} }}"),
        };
        let result = self.look_here(&func.result, "r", &func.value, &func.name);
        let call = match func.result {
            Kind::Nothing => format!("    {call}\n"),
            _ => format!("    let r = {call}\n"),
        };
        self.main += &format!("{structs}fn test{i}() {{\n{before}{call}{result}{after}}}\n");
    }
}

/// A program where many functions in C get and give back values.
fn random_program(seed: u64, dir: &Path) {
    let mut programs = Programs {
        types: Writer {
            random: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            structs: Vec::new(),
        },
        pointers: vec![None],
        backs: Vec::new(),
        outside: "extern \"part.c\" { pub type Window }\n".to_string(),
        main: "import outside\n".to_string(),
        c: "#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
static void wrong(const char *what) { printf(\"wrong in C: %s\\n\", what); fflush(stdout); }
struct Window { int unused; } p0[2];
void *at0(int8_t which) { return &p0[which]; }
"
        .to_string(),
    };
    programs.main += "extern \"part.c\" { fn at0(which: Int8) -> Pointer<Window> }\n";
    for id in 0..6 {
        programs.types.add();
        let new = &programs.types.structs[id];
        let fields = new.fields.iter();
        let (here, there): (String, String) = fields
            .map(|(name, ty)| {
                let here = format!("    {name}: {}\n", programs.types.name(ty));
                (here, format!("    {};\n", programs.types.in_c(ty, name)))
            })
            .unzip();
        programs.outside += &format!("pub struct S{id}: Layout {{\n{here}}}\n");
        programs.c += &format!("struct S{id} {{\n{there}}};\n");
    }
    for at in 1..6 {
        let ty = programs.types.ty(0);
        let name = programs.types.name(&ty);
        programs.c += &format!(
            "static {};\n",
            programs.types.in_c(&ty, &format!("p{at}[2]"))
        );
        programs.c += &format!("void *at{at}(int8_t which) {{ return &p{at}[which]; }}\n");
        programs.main +=
            &format!("extern \"part.c\" {{ fn at{at}(which: Int8) -> Pointer<{name}> }}\n");
        programs.pointers.push(Some(ty));
    }
    for _ in 0..5 {
        programs.add_back();
    }
    const COUNT: usize = 20;
    for i in 0..COUNT {
        programs.add(i);
    }
    let Programs {
        outside, main, c, ..
    } = programs;
    let mut main = main.replace("<Window>", "<outside.Window>");
    for id in (0..6).rev() {
        for before in ["<", " ", "(", "["] {
            for after in [",", " ", ">", ")", "\n"] {
                main = main.replace(
                    &format!("{before}S{id}{after}"),
                    &format!("{before}outside.S{id}{after}"),
                );
            }
        }
    }
    let tests = (0..COUNT)
        .map(|i| format!("    test{i}()\n    if waits {{ sleep(Duration.milliseconds(1)) }}\n"));
    let tests: String = tests.collect();
    main += &format!(
        "fn tests(waits: Bool) {{\n{tests}    print(\"done\")\n}}
fn main() {{
    tests(false)
    scope {{ for i in 0..3 {{ let _ = spawn tests(true) }} }}
}}\n"
    );
    std::fs::write(dir.join("outside.cns"), outside).unwrap();
    std::fs::write(dir.join("main.cns"), main).unwrap();
    std::fs::write(dir.join("part.c"), c).unwrap();
}

fn is_fine(output: &Output, how: &str) {
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    let found = (output.status.code(), out.as_str(), err.as_str());
    assert_eq!(found, (Some(0), "done\ndone\ndone\ndone\n", ""), "{how}");
}

/// `CNS_FIRST` says which is the first, and `CNS_PROGRAMS` how many.
#[test]
fn values_go_to_c_and_come_back() {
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
        is_fine(&cns(&["run", "--native", main]), main);

        // Slower, and it looks at its own memory.
        let written = cns(&["build", "--c", dir.to_str().unwrap(), main]);
        assert!(written.status.success(), "{}", text(&written.stderr));
        let watched = dir.join("watched");
        build_watched(&dir, &watched)?;
        is_fine(&Command::new(&watched).output().unwrap(), "watched");
        std::fs::remove_dir_all(dir).unwrap();
        Ok(())
    });
}

/// Writes these files into a folder, and runs the first one natively with these arguments.
fn run(dir: &Path, files: &[(&str, &str)], args: &[&str]) -> (Option<i32>, String, String) {
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    run_with(None, dir, files[0].0, args)
}

/// What the program in these files does if this makes it out of C.
fn run_with(
    cc: Option<&str>,
    dir: &Path,
    main: &str,
    args: &[&str],
) -> (Option<i32>, String, String) {
    let main = dir.join(main);
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    command.args(["run", "--native"]).arg(main).args(args);
    command.env("XDG_CACHE_HOME", &*CACHE);
    if let Some(cc) = cc {
        command.env("CC", cc);
    }
    let output = command.output().unwrap();
    // Messages have `/` between folders, also on Windows.
    let dir = format!("{}/", dir.display()).replace('\\', "/");
    let clean = |bytes: &[u8]| text(bytes).replace(&dir, "");
    (
        output.status.code(),
        clean(&output.stdout),
        clean(&output.stderr),
    )
}

const TROUBLE: &str = r#"
extern "trouble.c" {
    type Window
    fn open(yes: Bool) -> Pointer<Window>
    fn give_text(yes: Bool) -> String
    fn change_window(window: mut Pointer<Window>)
    fn length(text: String, other: Option<String>) -> Int
    fn call(f: fn(Int) -> Int, n: Int) -> Int
    fn call_with(f: fn(Pointer<Window>), yes: Bool)
    fn in_thread(f: fn(Int) -> Int, n: Int) -> Int
}

fn waits(n: Int) -> Int {
    sleep(Duration.milliseconds(1))
    return n
}

fn worker() -> Int { return 1 }

fn wants_a_task(n: Int) -> Int {
    var all = 0
    scope { all = (spawn worker()).wait() }
    return all
}

fn fails(n: Int) -> Int {
    let all = [1]
    return all[n]
}

fn double(n: Int) -> Int { return n * 2 }

/// Goes through C each time.
fn deep(n: Int) -> Int {
    if n == 0 { return 0 }
    return 1 + unsafe { call(deep, n - 1) }
}

/// Goes through C only at the end.
fn deep_first(n: Int) -> Int {
    if n == 0 { return unsafe { call(double, 1) } }
    return 1 + deep_first(n - 1)
}

fn has(window: Pointer<Window>) { print("a window") }

fn work(what: String) {
    unsafe {
        match what {
            "window" => print(open(true) == open(false))
            "text" => print(give_text(false))
            "change" => {
                var window = open(true)
                change_window(mut window)
            }
            "zero" => print(length("ab", Some("a\0b")))
            "waits" => print(call(waits, 5))
            "task" => print(call(wants_a_task, 5))
            "fails" => print(call(fails, 5))
            "thread" => {
                print(call(double, 5))
                print(in_thread(double, 5))
            }
            "given" => {
                call_with(has, true)
                call_with(has, false)
            }
            "deep" => print(deep(100))
            "too deep" => print(deep(1000000))
            "deep first" => print(deep_first(100))
            "too deep first" => print(deep_first(100000000))
            _ => print("?")
        }
    }
}

fn main() {
    let args = Env.args()
    if args.len() == 1 { work(args[0]) }
    scope { let _ = spawn work(args[0]) }
}
"#;

const TROUBLE_IN_C: &str = r#"
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <string.h>
struct Window { int a; } window;
void *open(bool yes) { return yes ? &window : 0; }
const char *give_text(bool yes) { return yes ? "a" : 0; }
void change_window(struct Window **at) { *at = 0; }
int64_t length(const char *text, const char *other) { return strlen(text) + (other ? strlen(other) : 0); }
int64_t call(int64_t (*f)(int64_t), int64_t n) {
    volatile char much[1000];
    much[n % 1000] = 1;
    return f(n) + much[n % 1000] - 1;
}
void call_with(void (*f)(void *), bool yes) { f(yes ? &window : 0); }
struct job { int64_t (*f)(int64_t); int64_t n; };
static void *start(void *at) { struct job *job = at; job->n = job->f(job->n); return 0; }
int64_t in_thread(int64_t (*f)(int64_t), int64_t n) {
    struct job job = { f, n };
    pthread_t thread;
    pthread_create(&thread, 0, start, &job);
    pthread_join(thread, 0);
    return job.n;
}
"#;

#[test]
fn trouble_between_the_two_stops_the_program() {
    let dir = scratch("trouble");
    let files = [("main.cns", TROUBLE), ("trouble.c", TROUBLE_IN_C)];
    // What it prints, the first line of the report, and a function that is in the trace.
    let all = [
        ("window", "", "R0028", "open"),
        ("text", "", "R0028", "give_text"),
        ("change", "", "R0028", "change_window"),
        ("zero", "", "R0029", "length"),
        ("waits", "", "R0030", "waits"),
        ("task", "", "R0030", "wants_a_task"),
        ("fails", "", "R0008", "fails"),
        ("thread", "10\n", "R0031", "in_thread"),
        ("given", "a window\n", "R0028", "call_with"),
        ("too deep", "", "R0003", "deep"),
        ("too deep first", "", "R0003", "deep_first"),
        ("deep", "100\n", "", ""),
        ("deep first", "102\n", "", ""),
    ];
    // Once, so that the others find it.
    assert_eq!(
        run(&dir, &files, &["--", "", ""]),
        (Some(0), "?\n".to_string(), String::new())
    );
    for (what, shown, code, inside) in all {
        for args in [&["--", what][..], &["--", what, "in a task"]] {
            let (exit, out, err) = run(&dir, &files, args);
            if code.is_empty() {
                let shown = if args.len() == 2 {
                    shown.repeat(2)
                } else {
                    shown.to_string()
                };
                assert_eq!(
                    (exit, out, err),
                    (Some(0), shown, String::new()),
                    "{args:?}"
                );
                continue;
            }
            assert_eq!((exit, out.as_str()), (Some(3), shown), "{args:?}: {err}");
            assert!(err.starts_with(&format!("[{code}]")), "{args:?}: {err}");
            // Another thread knows nothing about functions.
            let has_trace = err.contains(&format!("in {inside} (main.cns:"));
            assert!(has_trace || what == "thread", "{args:?}: {err}");
        }
    }
}

/// The compiler for programs that call C as on Android, where C may call Java.
#[cfg(unix)]
fn for_java() -> String {
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
    format!("{cc} -DCNS_JAVA")
}

/// Java refuses a call from a place that is not in the stack of the thread, as its system knows it.
#[cfg(unix)]
#[test]
fn c_can_be_on_the_stack_of_the_thread() {
    let dir = scratch("java");
    let main = r#"
extern "stack.c" {
    fn look()
    fn count() -> Int
    fn through(first: Int32, f: fn(Int) -> Int, n: Int, text: String, half: Float) -> Float
}

/// Goes through C each time, and C is there again.
fn again(n: Int) -> Int {
    if n == 0 { return 0 }
    return 1 + to_int(unsafe { through(to_int32(7), again, n - 1, "text", 0.5) })
}

fn work(n: Int) -> Int {
    var all = 0
    for i in 0..20 {
        unsafe { look() }
        all += again(n)
        sleep(Duration.milliseconds(1))
    }
    return all
}

fn main() {
    print(work(3))
    var all = 0
    scope {
        let first = spawn work(1)
        let second = spawn work(2)
        let third = spawn work(30)
        all = first.wait() + second.wait() + third.wait()
    }
    print(all)
    print(unsafe { count() })
}
"#;
    let c = r#"
#define _GNU_SOURCE
#include <pthread.h>
#include <stdint.h>
#include <string.h>
static int64_t outside;
void look(void) {
    pthread_attr_t about;
    void *start;
    size_t size;
    char here;
    pthread_getattr_np(pthread_self(), &about);
    pthread_attr_getstack(&about, &start, &size);
    pthread_attr_destroy(&about);
    if (&here < (char *)start || &here >= (char *)start + size) outside++;
}
int64_t count(void) { return outside; }
double through(int32_t first, int64_t (*f)(int64_t), int64_t n, const char *text, double half) {
    look();
    double got = (double)f(n);
    look();
    return got + (double)first + half * 2 - (double)strlen(text) * 2;
}
"#;
    for (name, text) in [("main.cns", main), ("stack.c", c)] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let found = run_with(Some(&for_java()), &dir, "main.cns", &[]);
    assert_eq!(found, (Some(0), "60\n660\n0\n".to_string(), String::new()));
    // Everywhere else, C has the stack of the task.
    let (code, out, err) = run_with(None, &dir, "main.cns", &[]);
    assert_eq!((code, err.as_str()), (Some(0), ""));
    assert!(
        out.starts_with("60\n660\n") && !out.ends_with("\n0\n"),
        "{out}"
    );
}

#[cfg(unix)]
#[test]
fn trouble_is_the_same_on_the_stack_of_the_thread() {
    let dir = scratch("trouble-java");
    for (name, text) in [("main.cns", TROUBLE), ("trouble.c", TROUBLE_IN_C)] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    for what in [
        "given",
        "waits",
        "task",
        "fails",
        "thread",
        "deep",
        "too deep",
        "deep first",
        "too deep first",
    ] {
        let args = ["--", what, "in a task"];
        let (code, out, err) = run_with(None, &dir, "main.cns", &args);
        let found = run_with(Some(&for_java()), &dir, "main.cns", &args);
        // How many calls fit is not the same.
        let first = |err: &str| err.lines().next().unwrap_or("").to_string();
        assert_eq!((found.0, &found.1), (code, &out), "{what}: {}", found.2);
        assert_eq!(first(&found.2), first(&err), "{what}");
    }
}

/// In a server, a mistake in one request does not end the others. But C may be in the middle of something.
#[test]
fn nothing_goes_on_after_a_mistake_inside_c() {
    let dir = scratch("server");
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let main = r#"
import std/http

extern "trouble.c" {
    fn call(f: fn(Int) -> Int, n: Int) -> Int
    fn length(text: String, other: Option<String>) -> Int
}

struct Site: http.Service {
    name: String
    fn answer(self, request: http.Request) -> http.Response {
        let all = [1]
        if request.is("GET", "/here") { print(all[5]) }
        // C has not been called when the zero is found.
        if request.is("GET", "/zero") { print(unsafe { length("a", Some("b\0")) }) }
        if request.is("GET", "/there") { print(unsafe { call(fails, 5) }) }
        return http.text(200, self.name)
    }
}

fn fails(n: Int) -> Int {
    let all = [1]
    return all[n]
}

fn get(path: String) {
    match http.get("http://127.0.0.1:PORT${path}") {
        Ok(response) => print("${path}: ${response.status}")
        Err(error) => print("${path}: no answer")
    }
}

fn serve() { let _ = http.serve(PORT, Site { name: "fine" }) }

fn main() {
    scope {
        let _ = spawn serve()
        sleep(Duration.milliseconds(300))
        get("/")
        get("/here")
        get("/")
        get("/zero")
        get("/")
        get("/there")
        get("/")
    }
}
"#;
    let main = main.replace("PORT", &port.to_string());
    let files = [("main.cns", main.as_str()), ("trouble.c", TROUBLE_IN_C)];
    let (code, out, err) = run(&dir, &files, &[]);
    assert_eq!(
        (code, out.as_str()),
        (Some(3), "/: 200\n/here: 500\n/: 200\n/zero: 500\n/: 200\n"),
        "{err}"
    );
    assert_eq!(err.matches("[R0008]").count(), 2, "{err}");
    assert_eq!(err.matches("[R0029]").count(), 1, "{err}");
    assert_eq!(err.matches("The server goes on").count(), 2, "{err}");
    assert!(err.contains("in call (main.cns:5:"), "{err}");
}

#[test]
fn texts_from_c_are_copies() {
    let dir = scratch("texts");
    let main = r#"
extern "texts.c" {
    fn next() -> String
    fn wrong() -> Option<String>
    fn write_to(text: mut Array<UInt8, 8>)
    fn first(all: Bytes) -> Int
    fn is_null(all: Option<Bytes>) -> Bool
}

fn main() {
    unsafe {
        let one = next()
        let other = next()
        print("${one} ${other}")
        match wrong() {
            Some(text) => print("${text} ${text.len()}")
            None => print("none")
        }
        var text: Array<UInt8, 8> = Array.filled(0)
        let before = text
        write_to(mut text)
        print("${text[0]} ${text[1]} ${text[2]} ${before[0]}")
        print(first("abc".to_bytes()))
        print(is_null(None))
        print(is_null(Some("".to_bytes())))
    }
}
"#;
    let c = r#"
#include <stdint.h>
#include <string.h>
static char text[8] = "a";
const char *next(void) { text[0]++; return text; }
const char *wrong(void) { return "a\xff\xc3"; }
void write_to(uint8_t *at) { strcpy((char *)at, "hi"); }
int64_t first(const uint8_t *at) { return at[0]; }
int is_null(const void *at) { return at ? 0 : 256; }
"#;
    // C gives any number that is not 0 for `true`, but in a `bool` there is only its lowest byte.
    let c = c.replace("256", "2");
    let found = run(&dir, &[("main.cns", main), ("texts.c", &c)], &[]);
    let shown = "b c\na\u{fffd}\u{fffd} 3\n104 105 0 0\n97\ntrue\nfalse\n";
    assert_eq!(found, (Some(0), shown.to_string(), String::new()));
}

#[cfg(unix)]
#[test]
fn a_run_starts_at_once_if_nothing_has_changed() {
    if std::env::var_os("CC").is_some() {
        // This puts another one in the place of `cc`.
        return;
    }
    let dir = scratch("again");
    let main = r#"
import other/sums

extern "sum.c" { fn sum(a: Int, b: Int) -> Int }
// The same one, as another type.
extern "c" { fn abs(a: Int32) -> Int32 }

fn main() {
    print(unsafe { sum(2, 3) + to_int(abs(-1)) } + sums.of(1))
    for arg in Env.args() { print("<${arg}>") }
}
"#;
    let sums = r#"
extern "deep/sum.c" { fn sum_of_two(a: Int32, b: Int32) -> Int32 }
extern "c" { fn abs(a: UInt32) -> UInt32 }

pub fn of(a: Int32) -> Int { return to_int(unsafe { sum_of_two(a, to_int32(abs(1000))) }) }
"#;
    let sum = "#include \"sum.h\"\n#include <stdint.h>\nint64_t sum(int64_t a, int64_t b) { return (a + b) * TIMES; }\n";
    let deep = "int sum_of_two(int a, int b) { return a + b; }\n";
    std::fs::create_dir_all(dir.join("other/deep")).unwrap();
    std::fs::write(dir.join("sum.h"), "#define TIMES 1\n").unwrap();
    std::fs::write(dir.join("other/sums.cns"), sums).unwrap();
    std::fs::write(dir.join("other/deep/sum.c"), deep).unwrap();
    let files = [("main.cns", main), ("sum.c", sum)];
    let shows = |shown: &str| (Some(0), shown.to_string(), String::new());
    assert_eq!(
        run(&dir, &files, &["--", "a b", "--memory"]),
        shows("1007\n<a b>\n<--memory>\n")
    );

    // Finding a library asks the compiler, but this one cannot compile anything any more.
    let broken = scratch("broken");
    let cc = broken.join("cc");
    let real =
        "#!/bin/sh\nfor arg; do case $arg in -c|-o) exit 1;; esac; done\nexec /usr/bin/cc \"$@\"\n";
    std::fs::write(&cc, real).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", broken.display(), std::env::var("PATH").unwrap());
    let with_broken = || {
        let output = Command::new(env!("CARGO_BIN_EXE_cns"))
            .args(["run", "--native"])
            .arg(dir.join("main.cns"))
            .env("XDG_CACHE_HOME", &*native::CACHE)
            .env("PATH", &path)
            .output()
            .unwrap();
        (
            output.status.code(),
            text(&output.stdout),
            text(&output.stderr),
        )
    };
    assert_eq!(with_broken(), shows("1007\n"));

    // A header is a part of the C too.
    std::fs::write(dir.join("sum.h"), "#define TIMES 2\n").unwrap();
    assert_eq!(with_broken().0, Some(2));
    assert_eq!(run(&dir, &files, &[]), shows("1012\n"));
    let changed = sum.replace("a + b", "a - b");
    assert_eq!(
        run(&dir, &[files[0], ("sum.c", &changed)], &[]),
        shows("1000\n")
    );
    // And back again.
    std::fs::write(dir.join("sum.h"), "#define TIMES 1\n").unwrap();
    assert_eq!(run(&dir, &files, &[]), shows("1007\n"));
}
