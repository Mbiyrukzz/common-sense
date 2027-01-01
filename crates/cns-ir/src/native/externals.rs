//! The C that calls functions of other people in C, and that these can call back.
//!
//! Each gets a declaration with a name of its own here, and the one that it has there only as a text. So nothing
//! clashes with the headers of the system, whatever the program declares. All that is a name for the linker here
//! starts with `cns_`, and no function in C can have such a name.
//!
//! In a browser, most of them are in JavaScript, see `is_in_javascript`. Then the linker does not look for them, but the page that
//! starts the program has them.

use std::fmt::Write;

use cns_bytecode::{Number, Ty, Whole};
use cns_sema::hir::{FuncId, LocalId};
use cns_syntax::{Span, is_c_file};

use super::{Emitter, c_type, drop, quoted};
use crate::externals::{CArg, CForm, CFunc, InC, Kept};

/// How much of the stack C can use. The program looks whether it is there before each call.
const STACK_FOR_C: usize = 2 << 20;

/// What is larger than this gets memory of its own for the call.
const LARGE: usize = 4 << 10;

/// Every number in JavaScript is like a Float. So a whole number is only exact up to this one.
const MOST_IN_JAVASCRIPT: i64 = 1 << 53;

/// Whether the functions of this library are in JavaScript if the program is for a browser. That has the C library and C files, and
/// nothing else of a system.
pub fn is_in_javascript(library: &str) -> bool {
    !is_c_file(library) && !["c", "m"].contains(&library)
}

/// The places of the slots of a value in C.
type Slots<'a> = &'a dyn Fn(usize) -> String;

fn number_type(number: Number) -> &'static str {
    match number {
        Number::Whole(of) => c_type(of),
        Number::Float32 => "float",
        Number::Float => "double",
    }
}

/// The type of a value for a function in C. A name can follow.
fn declared(form: &CForm) -> String {
    match form {
        CForm::Whole(of) => format!("{} ", c_type(*of)),
        CForm::Float => "double ".to_string(),
        CForm::Float32 => "float ".to_string(),
        CForm::Bool => "bool ".to_string(),
        _ => "void *".to_string(),
    }
}

/// The type of what comes from C. A Bool can be any number there that is not 0.
fn received(form: &CForm) -> String {
    match form {
        CForm::Bool => "uint8_t ".to_string(),
        _ => declared(form),
    }
}

/// Turns what C would get as an argument into a number for JavaScript. Gives its type and the number. Old browsers cannot pass on 64
/// bits, and of 32 bits, the highest one would be a sign there.
fn for_javascript(arg: &CArg, value: &str) -> (&'static str, String) {
    let address = ("double ", format!("(uintptr_t){value}"));
    if arg.changes {
        return address;
    }
    match &arg.value.form {
        CForm::Float32 => ("float ", value.to_string()),
        CForm::Float | CForm::Whole(Whole::UInt32) => ("double ", value.to_string()),
        CForm::Whole(Whole::Int) => ("double ", format!("cns_int_for_page({value})")),
        CForm::Whole(Whole::UInt64) => ("double ", format!("cns_uint64_for_page({value})")),
        CForm::Whole(_) | CForm::Bool => ("int ", value.to_string()),
        _ => address,
    }
}

/// The other way around: turns the number `given` into what C would have given. Its type comes first.
fn from_javascript(form: &CForm, given: &str) -> (&'static str, String) {
    match form {
        CForm::Float32 => ("float ", given.to_string()),
        CForm::Float => ("double ", given.to_string()),
        CForm::Bool => ("int ", format!("{given} != 0")),
        CForm::Whole(of) => {
            let (least, most) = of.limits();
            let least = least.max(-MOST_IN_JAVASCRIPT);
            let most = most.min(MOST_IN_JAVASCRIPT);
            let (ty, id) = (c_type(*of), *of as u8);
            let checked = format!("cns_from_page({given}, {least}, {most}, {id})");
            ("double ", format!("({ty}){checked}"))
        }
        _ => ("double ", format!("cns_address_from_page({given})")),
    }
}

/// The parameters of a function, with names that start with this if there are any.
fn param_list(params: &[CArg], ty: fn(&CForm) -> String, name: &str) -> String {
    let params = params.iter().enumerate().map(|(i, arg)| {
        let ty = match arg.changes {
            true => "void *".to_string(),
            false => ty(&arg.value.form),
        };
        match name {
            "" => ty,
            _ => format!("{ty}{name}{i}"),
        }
    });
    let params: Vec<String> = params.collect();
    match params.is_empty() {
        true => "void".to_string(),
        false => params.join(", "),
    }
}

/// A number, a Bool or a pointer as C gets it, with its first slot at `first`.
fn given_back(form: &CForm, slots: Slots, first: usize) -> String {
    match form {
        CForm::Pointer => format!("(void *){}", slots(first)),
        CForm::Maybe(_, start) => {
            let (tag, value) = (slots(first), slots(first + start));
            format!("({tag} ? 0 : (void *){value})")
        }
        _ => slots(first),
    }
}

/// Writes what goes through a value with a `Layout`.
struct Walk<'o> {
    out: &'o mut String,
    /// How many loops are around it.
    depth: usize,
}

impl Walk<'_> {
    /// Does something for each element of an Array. `list` is where it is.
    fn each(&mut self, count: usize, list: &str, mut body: impl FnMut(&mut Self, &str, Slots)) {
        let at = format!("i{}", self.depth);
        line!(
            self.out,
            "    for (int64_t {at} = 0; {at} < {count}; {at}++) {{"
        );
        self.depth += 1;
        let part = |slot: usize| format!("{list}->items[{at}].p{slot}");
        body(self, &at, &part);
        self.depth -= 1;
        line!(self.out, "    }}");
    }

    /// Copies a value into the memory at `to`.
    fn store(&mut self, kept: &Kept, slots: Slots, first: usize, to: &str) {
        match kept {
            Kept::Number(number) => {
                let (ty, value) = (number_type(*number), slots(first));
                line!(self.out, "    CNS_STORE({ty}, {to}, {value});");
            }
            Kept::Struct(fields) => {
                let mut offset = 0;
                for (slot, kept) in fields {
                    self.store(kept, slots, first + slot, &format!("{to} + {offset}"));
                    offset += kept.size();
                }
            }
            Kept::Array(..) if kept.is_elements() => {
                let (size, list) = (kept.size(), slots(first));
                line!(self.out, "    memcpy({to}, {list}->items, {size});");
            }
            Kept::Array(count, item) => {
                let size = item.size();
                self.each(*count, &slots(first), |walk, at, part| {
                    walk.store(item, part, 0, &format!("{to} + {at} * {size}"));
                });
            }
        }
    }

    /// Copies a value from the memory at `from`. Its arrays are there, and nobody else has them.
    fn load(&mut self, kept: &Kept, slots: Slots, first: usize, from: &str) {
        match kept {
            Kept::Number(number) => {
                let (ty, value) = (number_type(*number), slots(first));
                line!(self.out, "    {value} = CNS_LOAD({ty}, {from});");
            }
            Kept::Struct(fields) => {
                let mut offset = 0;
                for (slot, kept) in fields {
                    self.load(kept, slots, first + slot, &format!("{from} + {offset}"));
                    offset += kept.size();
                }
            }
            Kept::Array(..) if kept.is_elements() => {
                let (size, list) = (kept.size(), slots(first));
                line!(self.out, "    memcpy({list}->items, {from}, {size});");
            }
            Kept::Array(count, item) => {
                let size = item.size();
                self.each(*count, &slots(first), |walk, at, part| {
                    walk.load(item, part, 0, &format!("{from} + {at} * {size}"));
                });
            }
        }
    }

    /// Makes sure that nobody else has the arrays in a value.
    fn own(&mut self, kept: &Kept, slots: Slots, first: usize, place: usize) {
        match kept {
            Kept::Number(_) => {}
            Kept::Struct(fields) => {
                for (slot, kept) in fields {
                    self.own(kept, slots, first + slot, place);
                }
            }
            Kept::Array(count, item) => {
                let list = slots(first);
                line!(self.out, "    cns_own({list}, {place});");
                if !kept.is_elements() {
                    self.each(*count, &list, |walk, _, part| {
                        walk.own(item, part, 0, place);
                    });
                }
            }
        }
    }
}

impl Emitter<'_, '_> {
    /// Calls a function in C with the parameters of this one.
    pub fn call_c(&mut self, call: &InC, span: Span) {
        let place = self.place(span);
        self.at(span);
        self.calls = true;
        self.values += STACK_FOR_C / 8;
        let name = self.name.clone();

        let args: Vec<String> = call
            .args
            .iter()
            .enumerate()
            .map(|(i, arg)| {
                let value = self.c_arg(i, arg, place);
                let ty = match arg.changes {
                    true => "void *".to_string(),
                    false => declared(&arg.value.form),
                };
                // Making it can stop the program, or only a request, as long as C has not been called.
                line!(self.out, "    {ty}x{i} = {value};");
                format!("x{i}")
            })
            .collect();
        let result = call.result.as_ref();
        if !self.file.all.has_stacks && is_in_javascript(&call.place.library) {
            self.call_javascript(call);
        } else {
            let ty = result.map_or("void ".to_string(), |result| received(&result.form));
            let params = param_list(&call.args, declared, "");
            line!(
                self.file.constants,
                "extern {ty}c_{name}({params}) __asm__(CNS_IN_C({}));",
                quoted(call.place.name.as_str())
            );
            let args = args.join(", ");
            if self.file.all.marks() {
                line!(
                    self.out,
                    "    if (cns_rare(cns_me->leaves_some)) cns_call_for_others(cns_me);"
                );
            }
            line!(self.out, "    cns_me->in_c++;");
            let given = result.map(|_| format!("{ty}r = "));
            let given = given.unwrap_or_default();
            // Without tasks of its own, a program never needs this.
            if self.file.all.has_tasks && self.file.all.has_stacks {
                self.call_for_java(call, &ty, &args);
                line!(self.out, "#else");
                line!(self.out, "    {given}c_{name}({args});");
                line!(self.out, "#endif");
            } else {
                line!(self.out, "    {given}c_{name}({args});");
            }
            line!(self.out, "    cns_me->in_c--;");
        }
        for (i, arg) in call.args.iter().enumerate().filter(|(_, arg)| arg.changes) {
            self.c_changed(i, arg);
        }
        if let Some(result) = result {
            self.receive_c(&result.form, "r", result.first);
        }
    }

    /// The same on another stack, see `cns_call_for_java` in `cns.h`. So the arguments and the result, which has the type `ty`, are in a
    /// struct.
    fn call_for_java(&mut self, call: &InC, ty: &str, args: &str) {
        let name = &self.name;
        let constants = &mut self.file.constants;
        line!(constants, "#ifdef CNS_JAVA");
        line!(constants, "typedef struct {{");
        for (i, arg) in call.args.iter().enumerate() {
            let ty = match arg.changes {
                true => "void *".to_string(),
                false => declared(&arg.value.form),
            };
            line!(constants, "    {ty}x{i};");
        }
        if call.result.is_some() {
            line!(constants, "    {ty}r;");
        }
        line!(constants, "}} cns_v_{name};");
        line!(constants, "static void cns_j_{name}(void *at) {{");
        line!(constants, "    cns_v_{name} *values = at;");
        let given: Vec<String> = (0..call.args.len())
            .map(|i| format!("values->x{i}"))
            .collect();
        let to = if call.result.is_some() {
            "values->r = "
        } else {
            ""
        };
        line!(constants, "    {to}c_{name}({});", given.join(", "));
        line!(constants, "}}");
        line!(constants, "#endif");
        line!(self.out, "#ifdef CNS_JAVA");
        line!(self.out, "    cns_v_{name} values = {{{args}}};");
        line!(
            self.out,
            "    cns_call_for_java(cns_me, cns_j_{name}, &values);"
        );
        if call.result.is_some() {
            line!(self.out, "    {ty}r = values.r;");
        }
    }

    /// Calls a function in JavaScript. What C would get is there already, as `x0` and so on. Its result has to be `r`.
    fn call_javascript(&mut self, call: &InC) {
        let mut types = Vec::new();
        let mut args = Vec::new();
        for (i, arg) in call.args.iter().enumerate() {
            let (ty, value) = for_javascript(arg, &format!("x{i}"));
            // This can stop the program as well.
            line!(self.out, "    {ty}n{i} = {value};");
            types.push(ty.trim_end());
            args.push(format!("n{i}"));
        }
        let types = match types.is_empty() {
            true => "void".to_string(),
            false => types.join(", "),
        };
        let (name, args) = (&self.name, args.join(", "));
        let mut there = "void ";
        match &call.result {
            Some(result) => {
                let (ty, value) = from_javascript(&result.form, "given");
                line!(self.out, "    {ty}given = c_{name}({args});");
                line!(self.out, "    {}r = {value};", received(&result.form));
                there = ty;
            }
            None => line!(self.out, "    c_{name}({args});"),
        }
        let module = quoted(&format!("{}.js", call.place.library));
        let function = quoted(&call.place.name);
        line!(
            self.file.constants,
            "extern {there}c_{name}({types}) __attribute__((import_module({module}), import_name({function})));"
        );
    }

    /// Prepares an argument, and gives what C gets.
    fn c_arg(&mut self, i: usize, arg: &CArg, place: usize) -> String {
        let first = arg.value.first;
        if !arg.changes {
            return self.c_value(i, &arg.value.form, first);
        }
        match &arg.value.form {
            CForm::Kept(kept) => {
                let slots = |slot: usize| format!("v{slot}");
                let depth = 0;
                let mut walk = Walk {
                    out: &mut self.out,
                    depth,
                };
                walk.own(kept, &slots, first, place);
                self.c_value(i, &arg.value.form, first)
            }
            form => {
                let value = given_back(form, &|slot| format!("v{slot}"), first);
                line!(self.out, "    {}m{i} = {value};", received(form));
                format!("&m{i}")
            }
        }
    }

    fn c_value(&mut self, i: usize, form: &CForm, first: LocalId) -> String {
        match form {
            CForm::Whole(_) | CForm::Float | CForm::Float32 | CForm::Bool => format!("v{first}"),
            CForm::Pointer => format!("(void *)v{first}"),
            CForm::Bytes => format!("v{first}->bytes"),
            CForm::Text => {
                line!(
                    self.out,
                    "    CNS_HELD_FOR_C cns_for_c m{i}; m{i}.text = 0;"
                );
                format!("(void *)cns_text_for_c(&m{i}, v{first})")
            }
            // The elements are as C has them.
            CForm::Kept(kept) if kept.is_elements() => format!("v{first}->items"),
            CForm::Kept(kept) => {
                self.c_memory(i, kept);
                let slots = |slot: usize| format!("v{slot}");
                let mut walk = Walk {
                    out: &mut self.out,
                    depth: 0,
                };
                walk.store(kept, &slots, first, &format!("m{i}"));
                format!("m{i}")
            }
            CForm::Func(func) => {
                let table = self.callbacks(i, func);
                format!("(void *){table}[v{first}]")
            }
            CForm::Maybe(inner, start) => {
                let (first, tag) = (first + start, first);
                match &**inner {
                    // Without a value, there is nothing to copy.
                    CForm::Text => {
                        line!(
                            self.out,
                            "    CNS_HELD_FOR_C cns_for_c m{i}; m{i}.text = 0;"
                        );
                        format!("(v{tag} ? 0 : (void *)cns_text_for_c(&m{i}, v{first}))")
                    }
                    CForm::Kept(kept) if !kept.is_elements() => {
                        self.c_memory(i, kept);
                        line!(self.out, "    if (!v{tag}) {{");
                        let slots = |slot: usize| format!("v{slot}");
                        let mut walk = Walk {
                            out: &mut self.out,
                            depth: 0,
                        };
                        walk.store(kept, &slots, first, &format!("m{i}"));
                        line!(self.out, "    }}");
                        format!("(v{tag} ? 0 : m{i})")
                    }
                    inner => {
                        let value = self.c_value(i, inner, first);
                        format!("(v{tag} ? 0 : (void *){value})")
                    }
                }
            }
        }
    }

    /// Room for a value while C has it.
    fn c_memory(&mut self, i: usize, kept: &Kept) {
        let size = kept.size();
        match size <= LARGE {
            true => line!(self.out, "    _Alignas(16) char m{i}[{size}];"),
            false => line!(
                self.out,
                "    CNS_HELD_MEMORY char *m{i} = cns_memory_for_c({size});"
            ),
        }
    }

    /// Takes over what C has made of an argument.
    fn c_changed(&mut self, i: usize, arg: &CArg) {
        let first = arg.value.first;
        match &arg.value.form {
            // C had the elements themselves.
            CForm::Kept(kept) if kept.is_elements() => {}
            CForm::Kept(kept) => {
                let slots = |slot: usize| format!("v{slot}");
                let mut walk = Walk {
                    out: &mut self.out,
                    depth: 0,
                };
                walk.load(kept, &slots, first, &format!("m{i}"));
            }
            form => self.receive_c(form, &format!("m{i}"), first),
        }
    }

    /// Writes what came from C to a variable.
    fn receive_c(&mut self, form: &CForm, from: &str, first: LocalId) {
        match form {
            CForm::Whole(_) | CForm::Float | CForm::Float32 => self.set(first, from),
            CForm::Bool => self.set(first, &format!("{from} != 0")),
            CForm::Pointer => {
                line!(self.out, "    if (cns_rare(!{from})) cns_nothing_from_c();");
                self.set(first, &format!("(int64_t){from}"));
            }
            CForm::Text => {
                line!(self.out, "    if (cns_rare(!{from})) cns_nothing_from_c();");
                self.set(first, &format!("cns_text_from_c({from})"));
            }
            CForm::Maybe(inner, start) => {
                line!(self.out, "    if ({from}) {{");
                self.receive_c(inner, from, first + start);
                line!(self.out, "    }}");
                // `Some` comes first.
                self.set(first, &format!("!{from}"));
            }
            CForm::Bytes | CForm::Kept(_) | CForm::Func(_) => unreachable!("C gives none of these"),
        }
    }

    /// The functions that C gets for a parameter, as a table in the order of their numbers.
    fn callbacks(&mut self, i: usize, func: &CFunc) -> String {
        let name = format!("cns_k_{}_{i}", self.name);
        let mut names = Vec::new();
        let mut code = String::new();
        for (n, &to) in func.named.iter().enumerate() {
            let name = format!("{name}_{n}");
            code += &self.callback(&name, func, to);
            names.push(name);
        }
        if names.is_empty() {
            // The program never makes such a value.
            names.push("0".to_string());
        }
        line!(
            code,
            "static void *const {name}[] = {{{}}};",
            names.join(", ")
        );
        self.file.starts.insert(name.clone(), code);
        name
    }

    /// A function for C that calls one of the program.
    fn callback(&self, name: &str, func: &CFunc, to: FuncId) -> String {
        let all = self.file.all;
        let body = &all.bodies[to];
        let mut out = String::new();
        let ty = func.result.as_ref();
        let ty = ty.map_or("void ".to_string(), |result| declared(result));
        let params = param_list(&func.params, received, "c");
        line!(out, "static {ty}{name}({params}) {{");
        if all.has_tasks {
            line!(out, "    cns_here *cns_me = cns_mine();");
        }
        // If it is another thread, it finds none.
        let me = if all.has_tasks {
            "cns_me"
        } else {
            "cns_mine()"
        };
        line!(out, "    cns_called_back({me}, {});", quoted(&body.name));
        let slots = |slot: usize| format!("s{slot}");
        for (slot, &ty) in body.locals[..body.params].iter().enumerate() {
            line!(out, "    {}s{slot};", self.file.ty(ty));
        }
        for (i, arg) in func.params.iter().enumerate() {
            let first = arg.value.first;
            let from = match (&arg.value.form, arg.changes) {
                (CForm::Kept(_), _) | (_, false) => format!("c{i}"),
                (form, true) => {
                    line!(out, "    if (!c{i}) cns_nothing_from_c();");
                    format!("(*({}*)c{i})", received(form))
                }
            };
            self.receive_back(&arg.value.form, &from, &body.locals, first, &mut out);
        }
        let args: Vec<String> = (0..body.params).map(slots).collect();
        let call = all.call(to, &args.join(", "));
        match body.results.len() {
            0 => line!(out, "    {call};"),
            _ => line!(out, "    {}r = {call};", self.file.result(to)),
        }
        let part = |slot: usize| match body.results.len() {
            1 => "r".to_string(),
            _ => format!("r.p{slot}"),
        };
        // First come the arguments that it may have changed.
        let mut next = 0;
        for (i, arg) in func
            .params
            .iter()
            .enumerate()
            .filter(|(_, arg)| arg.changes)
        {
            match &arg.value.form {
                CForm::Kept(kept) => {
                    let mut walk = Walk {
                        out: &mut out,
                        depth: 0,
                    };
                    walk.store(kept, &part, next, &format!("(char *)c{i}"));
                }
                form => {
                    let value = given_back(form, &part, next);
                    line!(out, "    *({}*)c{i} = {value};", received(form));
                }
            }
            let slots = next..next + arg.value.count;
            for (slot, &ty) in slots.clone().zip(&body.results[slots]) {
                if ty.is_object() {
                    line!(out, "    {}", drop(ty, &part(slot)));
                }
            }
            next += arg.value.count;
        }
        line!(out, "    cns_me->in_c--;");
        if let Some(form) = &func.result {
            line!(out, "    return {};", given_back(form, &part, next));
        }
        line!(out, "}}");
        out
    }

    /// Makes an argument for a function of the program out of what C gives it.
    fn receive_back(&self, form: &CForm, from: &str, types: &[Ty], first: usize, out: &mut String) {
        let needs = |out: &mut String| line!(out, "    if (!{from}) cns_nothing_from_c();");
        match form {
            CForm::Whole(_) | CForm::Float | CForm::Float32 => line!(out, "    s{first} = {from};"),
            CForm::Bool => line!(out, "    s{first} = {from} != 0;"),
            CForm::Pointer => {
                needs(out);
                line!(out, "    s{first} = (int64_t){from};");
            }
            CForm::Text => {
                needs(out);
                line!(out, "    s{first} = cns_text_from_c({from});");
            }
            CForm::Maybe(inner, start) => {
                line!(out, "    s{first} = !{from};");
                match **inner {
                    CForm::Text => line!(
                        out,
                        "    s{} = cns_text_from_c({from} ? {from} : \"\");",
                        first + start
                    ),
                    _ => line!(out, "    s{} = (int64_t){from};", first + start),
                }
            }
            CForm::Kept(kept) => {
                needs(out);
                let slots = |slot: usize| format!("s{slot}");
                let mut walk = Walk { out, depth: 0 };
                self.make_arrays(kept, &slots, types, first, &mut walk);
                walk.load(kept, &slots, first, &format!("(const char *){from}"));
            }
            CForm::Bytes | CForm::Func(_) => unreachable!("C gives none of these"),
        }
    }

    /// Makes the arrays in a value, without anything in them. `types` are those of all slots.
    fn make_arrays(&self, kept: &Kept, slots: Slots, types: &[Ty], first: usize, walk: &mut Walk) {
        match kept {
            Kept::Number(_) => {}
            Kept::Struct(fields) => {
                for (slot, kept) in fields {
                    self.make_arrays(kept, slots, types, first + slot, walk);
                }
            }
            Kept::Array(count, item) => {
                let Ty::Collection(idx) = types[first] else {
                    unreachable!("an Array is one");
                };
                let (id, list) = (self.file.number(idx), slots(first));
                line!(
                    walk.out,
                    "    {list} = (void *)cns_list_for(&cns_kind{id}, {count});"
                );
                if !kept.is_elements() {
                    let parts = self.file.all.collections[idx.idx()].parts;
                    walk.each(*count, &list, |walk, _, part| {
                        self.make_arrays(item, part, parts, 0, walk);
                    });
                }
            }
        }
    }
}
