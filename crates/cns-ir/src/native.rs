//! From MIR to C, for native programs. `cns.h` in `cns-runtime` has what the C here uses.
//!
//! A local becomes a variable of C, so the C compiler finds registers for them. An object is
//! a pointer, and is 0 once it was moved or cleared. Every function has one way out, which
//! frees what it still holds.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;

use cns_bytecode::{CollectionIdx, Effect, Kind as Form, Native, Pos, Ty};
use cns_sema::hir::{BinOp, FuncId, LocalId, UnOp};
use cns_syntax::{Diagnostic, Sources, Span, is_std};

use crate::codegen::{Lines, reachable, redirect, skip_empty};
use crate::layout::{Contents, Kind};
use crate::mir::*;

/// Appends a line. Writing to a String cannot fail.
macro_rules! line {
    ($out:expr, $($text:tt)*) => {{
        let _ = writeln!($out, $($text)*);
    }};
}

/// `memory` is how many bytes the program may use.
pub fn generate(
    bodies: &[Body],
    collections: &[Contents],
    main: FuncId,
    sources: &Sources,
    memory: usize,
) -> Result<String, Vec<Diagnostic>> {
    let used = used(bodies, collections, main, sources)?;
    let mut program = Program {
        bodies,
        collections,
        lines: sources.files().iter().map(Lines::new).collect(),
        sources,
        texts: HashMap::new(),
        constants: String::new(),
        natives: BTreeMap::new(),
    };
    let functions: Vec<String> = used.iter().map(|&func| program.function(func)).collect();

    let mut out = String::from("/* Made by cns. */\n\n");
    line!(out, "#define CNS_MEMORY ((size_t){memory})");
    out += "#include \"cns.h\"\n\n";
    program.lists(&used, &mut out);
    for &func in &used {
        let types = &bodies[func].results;
        if types.len() > 1 {
            line!(out, "typedef struct {{");
            for (i, ty) in types.iter().enumerate() {
                line!(out, "    {}p{i};", program.ty(*ty));
            }
            line!(out, "}} R{func};");
        }
    }
    out.push('\n');
    for declaration in program.natives.values() {
        line!(out, "{declaration}");
    }
    out += &program.constants;
    out.push('\n');
    for &func in &used {
        line!(out, "{};", program.signature(func));
    }
    line!(out, "\nstatic void cns_program(void) {{");
    line!(out, "    {}();", name(bodies, main));
    // Only what the program still holds can be left now, and it holds nothing any more.
    line!(out, "#ifdef CNS_WATCH");
    line!(out, "    if (cns_objects || cns_used) {{");
    line!(
        out,
        "        fprintf(stderr, \"%lld objects and %zu bytes are left\\n\", \
         (long long)cns_objects, cns_used);"
    );
    line!(out, "        exit(99);");
    line!(out, "    }}");
    line!(out, "#endif");
    line!(out, "}}\n");
    line!(out, "int main(void) {{");
    line!(out, "    signal(SIGPIPE, SIG_IGN);");
    line!(out, "    return cns_start(cns_program);");
    line!(out, "}}");
    // Last, as the lines after them would count as those of the source.
    for function in functions {
        out.push('\n');
        out += &function;
    }
    Ok(out)
}

/// The functions that `main` leads to, or errors if one of them needs something that native
/// programs do not have yet.
fn used(
    bodies: &[Body],
    collections: &[Contents],
    main: FuncId,
    sources: &Sources,
) -> Result<Vec<FuncId>, Vec<Diagnostic>> {
    let in_std = |span: Span| is_std(&sources.files()[sources.index(span)].name);
    let mut seen = vec![false; bodies.len()];
    seen[main] = true;
    // Each with the place where the program called the standard library, if it did.
    let mut work = vec![(main, None)];
    let mut order = Vec::new();
    let mut missing: Vec<(&str, Span)> = Vec::new();
    while let Some((func, called)) = work.pop() {
        order.push(func);
        let body = &bodies[func];
        for id in reachable(&body.blocks, &skip_empty(&body.blocks)) {
            for stmt in &body.blocks[id].stmts {
                let at = called.unwrap_or(stmt.span);
                if let Some(what) = not_yet(stmt, body, collections)
                    && !missing.iter().any(|(known, _)| *known == what)
                {
                    missing.push((what, at));
                }
                if let StmtKind::Call { func, .. } | StmtKind::Spawn { func, .. } = stmt.kind
                    && !std::mem::replace(&mut seen[func], true)
                {
                    let is_in_std = in_std(bodies[func].name_span);
                    work.push((func, is_in_std.then_some(at)));
                }
            }
        }
    }
    if missing.is_empty() {
        order.sort_unstable();
        return Ok(order);
    }
    missing.sort_by_key(|(_, span)| span.start);
    let errors = missing.into_iter().map(|(what, span)| {
        let message = format!("native programs cannot use {what} yet");
        Diagnostic::new("E0701", span, message, "needed here").help("`cns run` can")
    });
    Err(errors.collect())
}

/// What a statement needs that is still missing here.
fn not_yet(stmt: &Stmt, body: &Body, collections: &[Contents]) -> Option<&'static str> {
    let (dst, value) = match &stmt.kind {
        StmtKind::Assign(dst, value) => (*dst, value),
        StmtKind::Native { func, .. } => return library(*func),
        StmtKind::OpenScope { .. }
        | StmtKind::JoinScope
        | StmtKind::CancelScope
        | StmtKind::Spawn { .. }
        | StmtKind::Wait { .. }
        | StmtKind::WaitAtMost { .. }
        | StmtKind::Cancel(_)
        | StmtKind::Sleep(_) => return Some("tasks"),
        StmtKind::Send { .. } | StmtKind::Receive { .. } | StmtKind::Close(_) => {
            return Some("channels");
        }
        // Ints, Floats and Strings are one value, and Decimals are two.
        StmtKind::Sort(list) => {
            let Ty::Collection(idx) = body.locals[*list] else {
                unreachable!("only collections are sorted");
            };
            return (collections[idx.idx()].parts.len() > 1).then_some("decimals");
        }
        _ => return None,
    };
    match value {
        Rvalue::Channel(_) => Some("channels"),
        // Every other collection starts as an empty one somewhere.
        Rvalue::New => {
            let mut seen = BTreeSet::new();
            in_type(body.locals[dst], collections, &mut seen)
        }
        _ => None,
    }
}

/// The same for a type, with all that can be in it.
fn in_type(ty: Ty, collections: &[Contents], seen: &mut BTreeSet<usize>) -> Option<&'static str> {
    let Ty::Collection(idx) = ty else {
        return None;
    };
    if !seen.insert(idx.idx()) {
        return None;
    }
    let contents = &collections[idx.idx()];
    match contents.kind {
        Kind::List | Kind::Map(_) => {
            let mut parts = contents.parts.iter();
            parts.find_map(|&part| in_type(part, collections, seen))
        }
        Kind::Task => Some("tasks"),
        Kind::Channel => Some("channels"),
        Kind::Link => Some("databases"),
    }
}

/// What a function of the VM is for, if there is none for native programs yet.
fn library(func: Native) -> Option<&'static str> {
    match func.effects() {
        [Effect::Files] => return Some("files"),
        [Effect::Network] => return Some("HTTP"),
        [] => {}
        _ => return Some("databases"),
    }
    // They are named after what they work with.
    let name = format!("{func:?}");
    let about = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if about(&["Json", "FloatDigits"]) {
        Some("JSON")
    } else if about(&["Decimal"]) {
        Some("decimals")
    } else if about(&["Date", "Time", "Duration", "Days", "Now"]) {
        Some("dates and times")
    } else if about(&["Url", "Request", "Response"]) {
        Some("HTTP")
    } else if about(&["File"]) {
        Some("files")
    } else {
        None
    }
}

/// The name of a function of the library in C: `cns_to_upper` for `ToUpper`.
fn native_name(func: Native) -> String {
    let mut name = "cns".to_string();
    for c in format!("{func:?}").chars() {
        if c.is_ascii_uppercase() {
            name.push('_');
        }
        name.push(c.to_ascii_lowercase());
    }
    name
}

/// Declares a function of the library. It gets the types of the Lists that it makes, then its
/// arguments, and then where the results go. If there is only one, that is returned.
fn declare(func: Native) -> String {
    let ty = |form: Form| match form {
        Form::Int => "int64_t ",
        Form::Float => "double ",
        Form::Bool => "bool ",
        Form::Str => "cns_text *",
        _ => "void *",
    };
    let results = func.results();
    let made = results.iter().filter(|form| is_collection(**form));
    let mut params: Vec<String> = made.map(|_| "const cns_kind *".to_string()).collect();
    params.extend(func.params().iter().map(|&form| match form.is_object() {
        true => format!("const {}", ty(form)),
        false => ty(form).to_string(),
    }));
    let result = match results {
        [form] => ty(*form),
        _ => {
            params.extend(results.iter().map(|&form| format!("{}*", ty(form))));
            "void "
        }
    };
    if params.is_empty() {
        params.push("void".to_string());
    }
    format!("{result}{}({});", native_name(func), params.join(", "))
}

fn is_collection(form: Form) -> bool {
    form.is_object() && form != Form::Str
}

/// The name of a function in C. The number makes it different from all others.
fn name(bodies: &[Body], func: FuncId) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
    let name: String = bodies[func].name.chars().take(40).map(plain).collect();
    format!("f{func}_{name}")
}

/// A text of C, with the quotes. Everything that could mean something there is written as a
/// number.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for byte in text.bytes() {
        match byte {
            // `??` starts another character in old versions of C.
            b' '..=b'~' if !matches!(byte, b'"' | b'\\' | b'?') => out.push(byte.into()),
            // Always three digits, so that one after it does not count as well.
            _ => {
                let _ = write!(out, "\\{byte:03o}");
            }
        }
    }
    out.push('"');
    out
}

struct Program<'a> {
    bodies: &'a [Body],
    collections: &'a [Contents<'a>],
    lines: Vec<Lines<'a>>,
    sources: &'a Sources,
    /// The number of each String in the source.
    texts: HashMap<String, usize>,
    /// The C for these, and for the places in functions.
    constants: String,
    /// The functions of the library that it calls, with their declarations.
    natives: BTreeMap<String, String>,
}

impl Program<'_> {
    /// The type of a value in C, such that a name can follow.
    fn ty(&self, ty: Ty) -> String {
        match ty {
            Ty::Int => "int64_t ".to_string(),
            Ty::Float => "double ".to_string(),
            Ty::Bool => "bool ".to_string(),
            Ty::Str => "cns_text *".to_string(),
            Ty::Collection(idx) => format!("L{} *", idx.idx()),
        }
    }

    fn result(&self, func: FuncId) -> String {
        match self.bodies[func].results[..] {
            [] => "void ".to_string(),
            [ty] => self.ty(ty),
            _ => format!("R{func} "),
        }
    }

    fn signature(&self, func: FuncId) -> String {
        let body = &self.bodies[func];
        let params = body.locals[..body.params].iter().enumerate();
        let params: Vec<String> = params
            .map(|(i, ty)| format!("{}v{i}", self.ty(*ty)))
            .collect();
        let params = match params.is_empty() {
            true => "void".to_string(),
            false => params.join(", "),
        };
        let name = name(self.bodies, func);
        format!("static {}{name}({params})", self.result(func))
    }

    /// Defines the Lists and Maps that these functions use.
    fn lists(&self, used: &[FuncId], out: &mut String) {
        let mut found = BTreeSet::new();
        let locals = used.iter().flat_map(|&func| &self.bodies[func].locals);
        for &ty in locals {
            let _ = in_type(ty, self.collections, &mut found);
        }
        // They can be in each other.
        for id in &found {
            line!(out, "typedef struct L{id} L{id};");
        }
        for &id in &found {
            let parts = self.collections[id].parts;
            let key = match self.collections[id].kind {
                Kind::Map(key) => Some(key),
                _ => None,
            };
            line!(out, "\ntypedef struct {{");
            if key.is_some() {
                line!(out, "    cns_entry entry;");
            }
            for (i, ty) in parts.iter().enumerate() {
                line!(out, "    {}p{i};", self.ty(*ty));
            }
            line!(out, "}} E{id};");
            line!(out, "struct L{id} {{");
            match key {
                Some(_) => line!(out, "    union {{ cns_list head; cns_map map; }};"),
                None => line!(out, "    cns_list head;"),
            }
            line!(out, "    E{id} items[];");
            line!(out, "}};");
            let objects = parts.iter().enumerate().filter(|(_, ty)| ty.is_object());
            let objects: Vec<(usize, Ty)> = objects.map(|(i, ty)| (i, *ty)).collect();
            let has_objects = !objects.is_empty() || key == Some(Ty::Str);
            for verb in ["share", "drop"] {
                if !has_objects {
                    continue;
                }
                line!(out, "static void {verb}{id}(cns_list *head) {{");
                line!(out, "    L{id} *list = (L{id} *)head;");
                let count = if key.is_some() {
                    "list->map.used"
                } else {
                    "head->size"
                };
                line!(out, "    for (int64_t i = 0; i < {count}; i++) {{");
                if let Some(key) = key {
                    line!(out, "        if (!list->items[i].entry.there) continue;");
                    if key == Ty::Str {
                        line!(
                            out,
                            "        cns_{verb}_text(list->items[i].entry.key.text);"
                        );
                    }
                }
                for &(i, ty) in &objects {
                    let kind = if ty == Ty::Str { "_text" } else { "" };
                    line!(out, "        cns_{verb}{kind}(list->items[i].p{i});");
                }
                line!(out, "    }}");
                line!(out, "}}");
            }
            let functions = match has_objects {
                true => format!("share{id}, drop{id}"),
                false => "0, 0".to_string(),
            };
            let nests = objects.iter().any(|(_, ty)| *ty != Ty::Str);
            let is_map = key.is_some();
            line!(
                out,
                "static const cns_kind kind{id} = {{sizeof(E{id}), {functions}, {nests}, {is_map}}};"
            );
            // All empty ones are this one, until something is added.
            line!(
                out,
                "static L{id} empty{id} = {{.head = {{.refs = 1, .kind = &kind{id}}}}};"
            );
        }
    }

    /// The C for a String that is in the source.
    fn text(&mut self, text: &str) -> String {
        let next = self.texts.len();
        let id = *self.texts.entry(text.to_string()).or_insert(next);
        if id == next {
            // The zero that C adds at the end does not count.
            line!(
                self.constants,
                "static struct {{ int64_t refs, size, length; char bytes[{}]; }} t{id} = \
                 {{1, {}, {}, {}}};",
                text.len() + 1,
                text.len(),
                text.chars().count(),
                quoted(text)
            );
        }
        format!("(cns_text *)&t{id}")
    }

    fn function(&mut self, func: FuncId) -> String {
        let body = &self.bodies[func];
        let next = skip_empty(&body.blocks);
        let order = reachable(&body.blocks, &next);
        let source = self.sources.index(body.name_span);
        let mut emitter = Emitter {
            program: self,
            body,
            source,
            out: String::new(),
            places: Vec::new(),
            known: HashMap::new(),
            line: 0,
            calls: false,
            results: 0,
        };
        for (i, &id) in order.iter().enumerate() {
            let end = redirect(&body.blocks[id].end, &next);
            emitter.block(id, &body.blocks[id], end, order.get(i + 1).copied());
        }
        emitter.finish(func)
    }
}

/// Writes the C for one function.
struct Emitter<'a, 'p> {
    program: &'a mut Program<'p>,
    body: &'a Body,
    /// The file it is in.
    source: usize,
    out: String,
    /// The places in the source where it can stop, or that are shown because of a call.
    places: Vec<Pos>,
    /// The number of each of them.
    known: HashMap<(u32, u32), usize>,
    /// The line in the source of the last statement.
    line: u32,
    /// Whether it calls other functions of the program.
    calls: bool,
    /// How many values it gets back from all these calls.
    results: usize,
}

impl Emitter<'_, '_> {
    /// The number of a place in the source.
    fn place(&mut self, span: Span) -> usize {
        let pos = self.program.lines[self.source].pos(span);
        *self.known.entry((pos.line, pos.col)).or_insert_with(|| {
            self.places.push(pos);
            self.places.len() - 1
        })
    }

    /// Notes where the function is, for something that may stop the program elsewhere.
    fn at(&mut self, span: Span) {
        let place = self.place(span);
        line!(self.out, "    frame.at = {place};");
    }

    /// Whether this is a List, and not a String.
    fn list(&self, local: LocalId) -> Option<CollectionIdx> {
        match self.body.locals[local] {
            Ty::Collection(idx) => Some(idx),
            _ => None,
        }
    }

    /// The number of the type of a List, and the types of the parts of its elements.
    fn parts(&self, list: LocalId) -> (usize, Vec<Ty>) {
        let id = self.list(list).expect("only lists have elements").idx();
        (id, self.program.collections[id].parts.to_vec())
    }

    /// The type of the keys, if this is a Map.
    fn key_type(&self, local: LocalId) -> Option<Ty> {
        match self.program.collections[self.list(local)?.idx()].kind {
            Kind::Map(key) => Some(key),
            _ => None,
        }
    }

    /// The hash of a key, and the position of its entry in a Map, or -1.
    fn search(&self, map: LocalId, key: LocalId) -> (String, String) {
        let form = match self.body.locals[key] {
            Ty::Str => "text",
            _ => "number",
        };
        let hash = format!("cns_hash_{form}(v{key})");
        (hash, format!("cns_find_{form}(&v{map}->map, v{key}, "))
    }

    /// What to store somewhere else. A List is moved there, and a String is shared.
    /// `moved` gets the C that has to come afterwards.
    fn give(&self, local: LocalId, moved: &mut String) -> String {
        match self.body.locals[local] {
            Ty::Str => format!("cns_share_text(v{local})"),
            Ty::Collection(_) => {
                let _ = write!(moved, " v{local} = 0;");
                format!("v{local}")
            }
            _ => format!("v{local}"),
        }
    }

    /// Writes a value to a local, and frees what was there.
    fn set(&mut self, dst: LocalId, value: &str) {
        let ty = self.body.locals[dst];
        match ty.is_object() {
            // The old one is freed last, as the new one may be a part of it.
            true => {
                let drop = drop(ty, "old");
                let ty = self.program.ty(ty);
                line!(
                    self.out,
                    "    {{ {ty}old = v{dst}; v{dst} = {value}; {drop} }}"
                );
            }
            false => line!(self.out, "    v{dst} = {value};"),
        }
    }

    fn block(&mut self, id: BlockId, block: &Block, end: Terminator, next: Option<BlockId>) {
        line!(self.out, "b{id}:;");
        for stmt in &block.stmts {
            self.source_line(stmt.span);
            self.stmt(stmt);
        }
        self.source_line(block.end_span);
        match end {
            Terminator::Goto(to) if next == Some(to) => {}
            Terminator::Goto(to) => line!(self.out, "    goto b{to};"),
            Terminator::Branch { cond, yes, no } => {
                line!(self.out, "    if (v{cond}) goto b{yes};");
                if next != Some(no) {
                    line!(self.out, "    goto b{no};");
                }
            }
            Terminator::Return(values) => self.give_back(&values),
            Terminator::Fail(condition) => {
                let text = self.program.lines[self.source].text(condition);
                let text = self.program.text(&text);
                let place = self.place(block.end_span);
                line!(self.out, "    cns_stop({place}, cns_not_true({text}));");
            }
            Terminator::Open => unreachable!("reachable blocks are finished"),
        }
    }

    /// Says which line of the source comes next.
    fn source_line(&mut self, span: Span) {
        let line = self.program.lines[self.source].pos(span).line;
        if line != self.line {
            self.line = line;
            let file = &self.program.sources.files()[self.source].name;
            line!(self.out, "#line {line} {}", quoted(file));
        }
    }

    fn give_back(&mut self, values: &[LocalId]) {
        for (i, &value) in values.iter().enumerate() {
            let to = match values.len() {
                1 => "result".to_string(),
                _ => format!("result.p{i}"),
            };
            // What is given back twice has to be counted twice.
            let again = values[i + 1..].contains(&value);
            let ty = self.body.locals[value];
            match (ty, again) {
                (Ty::Str, true) => line!(self.out, "    {to} = cns_share_text(v{value});"),
                (Ty::Collection(_), true) => line!(self.out, "    {to} = cns_share(v{value});"),
                _ => line!(self.out, "    {to} = v{value};"),
            }
            if ty.is_object() && !again {
                line!(self.out, "    v{value} = 0;");
            }
        }
        line!(self.out, "    goto leave;");
    }

    /// Fails unless there is an element at this position. In a Map, that was looked up before.
    fn check(&mut self, list: LocalId, at: LocalId, span: Span) {
        if self.key_type(list).is_some() {
            return;
        }
        let place = self.place(span);
        line!(
            self.out,
            "    if (cns_rare((uint64_t)v{at} >= (uint64_t)v{list}->head.size)) \
             cns_stop({place}, cns_no_position(v{at}, v{list}->head.size));"
        );
    }

    /// Makes sure that a change of this List or Map does not show elsewhere.
    fn own(&mut self, list: LocalId, span: Span) {
        let place = self.place(span);
        let form = if self.key_type(list).is_some() {
            "_map"
        } else {
            ""
        };
        line!(self.out, "    cns_own{form}(v{list}, {place});");
    }

    /// The same, before an element is added.
    fn make_room(&mut self, list: LocalId, span: Span) {
        let place = self.place(span);
        line!(self.out, "    cns_make_room(v{list}, {place});");
    }

    fn stmt(&mut self, stmt: &Stmt) {
        let span = stmt.span;
        match &stmt.kind {
            StmtKind::Assign(dst, value) => self.assign(*dst, value, span),
            StmtKind::Clear(local) => {
                let drop = drop(self.body.locals[*local], &format!("v{local}"));
                line!(self.out, "    {drop} v{local} = 0;");
            }
            StmtKind::Print(src) => {
                self.at(span);
                let form = match self.body.locals[*src] {
                    Ty::Int => "int",
                    Ty::Float => "float",
                    Ty::Bool => "bool",
                    Ty::Str => "text",
                    Ty::Collection(_) => unreachable!("collections have no text form"),
                };
                line!(self.out, "    cns_print_{form}(v{src});");
            }
            StmtKind::Call {
                func,
                args,
                results,
            } => self.call(*func, args, results, span),
            StmtKind::SetPart { to, at, part, src } => {
                self.check(*to, *at, span);
                self.own(*to, span);
                self.replace(&format!("v{to}->items[v{at}].p{part}"), *src);
            }
            StmtKind::Put { map, key, values } => {
                self.at(span);
                let (hash, search) = self.search(*map, *key);
                line!(self.out, "    {{ uint32_t hash = {hash};");
                line!(self.out, "    int64_t at = {search}hash);");
                line!(self.out, "    if (at < 0) {{");
                let key = match self.body.locals[*key] {
                    Ty::Str => format!(".text = cns_share_text(v{key})"),
                    _ => format!(".number = v{key}"),
                };
                line!(
                    self.out,
                    "    v{map} = (void *)cns_add_entry(&v{map}->map, (cns_key){{{key}}}, hash);"
                );
                line!(self.out, "    at = v{map}->map.used - 1;");
                // Nothing is there yet that would have to be freed.
                for (i, &value) in values.iter().enumerate() {
                    if self.body.locals[value].is_object() {
                        line!(self.out, "    v{map}->items[at].p{i} = 0;");
                    }
                }
                line!(self.out, "    }}");
                self.own(*map, span);
                for (i, &value) in values.iter().enumerate() {
                    self.replace(&format!("v{map}->items[at].p{i}"), value);
                }
                line!(self.out, "    }}");
            }
            StmtKind::Push { list, values } => {
                self.make_room(*list, span);
                let to = format!("v{list}->items[v{list}->head.size]");
                self.fill(&to, values);
                line!(self.out, "    v{list}->head.size++;");
            }
            StmtKind::Insert { list, at, values } => {
                // One past the last element is fine here: that adds it at the end.
                let place = self.place(span);
                line!(
                    self.out,
                    "    if (cns_rare((uint64_t)v{at} > (uint64_t)v{list}->head.size)) \
                     cns_stop({place}, cns_no_position(v{at}, v{list}->head.size));"
                );
                self.make_room(*list, span);
                line!(self.out, "    cns_shift(v{list}, v{at}, 1);");
                self.fill(&format!("v{list}->items[v{at}]"), values);
            }
            StmtKind::Remove { from, at } => {
                self.check(*from, *at, span);
                self.own(*from, span);
                let (_, parts) = self.parts(*from);
                for (i, ty) in parts.into_iter().enumerate() {
                    if ty.is_object() {
                        let drop = drop(ty, &format!("v{from}->items[v{at}].p{i}"));
                        line!(self.out, "    {drop}");
                    }
                }
                let Some(key) = self.key_type(*from) else {
                    line!(self.out, "    cns_shift(v{from}, v{at} + 1, -1);");
                    return;
                };
                if key == Ty::Str {
                    let key = format!("v{from}->items[v{at}].entry.key.text");
                    line!(self.out, "    {}", drop(Ty::Str, &key));
                }
                self.at(span);
                line!(
                    self.out,
                    "    v{from} = (void *)cns_remove_entry(&v{from}->map, v{at});"
                );
            }
            StmtKind::Sort(list) => {
                let (_, parts) = self.parts(*list);
                let form = match parts[..] {
                    [Ty::Int] => "ints",
                    [Ty::Float] => "floats",
                    [Ty::Str] => "texts",
                    _ => unreachable!("nothing else can be sorted yet"),
                };
                self.own(*list, span);
                line!(
                    self.out,
                    "    cns_sort_{form}(&v{list}->items->p0, v{list}->head.size);"
                );
            }
            StmtKind::Native {
                func,
                args,
                results,
            } => self.native(*func, args, results, span),
            StmtKind::OpenScope { .. }
            | StmtKind::JoinScope
            | StmtKind::CancelScope
            | StmtKind::Spawn { .. }
            | StmtKind::Wait { .. }
            | StmtKind::WaitAtMost { .. }
            | StmtKind::Cancel(_)
            | StmtKind::Sleep(_)
            | StmtKind::Send { .. }
            | StmtKind::Receive { .. }
            | StmtKind::Close(_) => unreachable!("`used` looked for these"),
        }
    }

    /// Puts a value in the place of another one, and frees that.
    fn replace(&mut self, place: &str, src: LocalId) {
        let mut moved = String::new();
        let value = self.give(src, &mut moved);
        let ty = self.body.locals[src];
        match ty.is_object() {
            true => {
                let drop = drop(ty, "old");
                let ty = self.program.ty(ty);
                line!(
                    self.out,
                    "    {{ {ty}old = {place}; {place} = {value};{moved} {drop} }}"
                );
            }
            false => line!(self.out, "    {place} = {value};"),
        }
    }

    /// Makes a List of the keys of a Map, or of its values.
    fn entries(&mut self, dst: LocalId, map: LocalId, are_keys: bool, span: Span) {
        self.at(span);
        let (id, parts) = self.parts(dst);
        line!(
            self.out,
            "    {{ L{id} *list = (void *)cns_list_for(&kind{id}, v{map}->head.size);"
        );
        line!(
            self.out,
            "    for (int64_t from = 0, to = 0; from < v{map}->map.used; from++) {{"
        );
        line!(
            self.out,
            "    if (!v{map}->items[from].entry.there) continue;"
        );
        for (i, ty) in parts.into_iter().enumerate() {
            let place = match (are_keys, ty) {
                (true, Ty::Str) => "entry.key.text".to_string(),
                (true, _) => "entry.key.number".to_string(),
                (false, _) => format!("p{i}"),
            };
            let value = format!("v{map}->items[from].{place}");
            let value = match ty {
                Ty::Str => format!("cns_share_text({value})"),
                Ty::Collection(_) => format!("cns_share({value})"),
                _ => value,
            };
            line!(self.out, "    list->items[to].p{i} = {value};");
        }
        line!(self.out, "    to++; }}");
        self.set(dst, "list");
        line!(self.out, "    }}");
    }

    /// Writes all parts of a new element.
    fn fill(&mut self, to: &str, values: &[LocalId]) {
        for (i, &value) in values.iter().enumerate() {
            let mut moved = String::new();
            let value = self.give(value, &mut moved);
            line!(self.out, "    {to}.p{i} = {value};{moved}");
        }
    }

    fn call(&mut self, func: FuncId, args: &[LocalId], results: &[LocalId], span: Span) {
        self.at(span);
        self.calls = true;
        self.results += results.len();
        let mut moved = String::new();
        let args = args.iter().map(|&arg| self.give(arg, &mut moved));
        let args: Vec<String> = args.collect();
        let call = format!("{}({})", name(self.program.bodies, func), args.join(", "));
        if results.is_empty() {
            line!(self.out, "    {call};{moved}");
            return;
        }
        let ty = self.program.result(func);
        line!(self.out, "    {{ {ty}r = {call};{moved}");
        for (i, &to) in results.iter().enumerate() {
            // If one is named twice, the last value stays.
            match results.len() {
                1 => self.set(to, "r"),
                _ => self.set(to, &format!("r.p{i}")),
            }
        }
        line!(self.out, "    }}");
    }

    /// Calls a function of the library, which leaves its arguments as they are.
    fn native(&mut self, func: Native, args: &[LocalId], results: &[LocalId], span: Span) {
        self.at(span);
        // The table has all numbers before all objects.
        let in_order = |locals: &[LocalId]| {
            let mut locals = locals.to_vec();
            locals.sort_by_key(|&local| self.body.locals[local].is_object());
            locals
        };
        let (args, results) = (in_order(args), in_order(results));
        let name = native_name(func);
        let known = self.program.natives.entry(name.clone());
        known.or_insert_with(|| declare(func));
        let made = results.iter().filter_map(|&to| self.list(to));
        let mut given: Vec<String> = made.map(|idx| format!("&kind{}", idx.idx())).collect();
        given.extend(args.iter().map(|arg| format!("v{arg}")));
        if let [to] = results[..] {
            self.set(to, &format!("{name}({})", given.join(", ")));
            return;
        }
        line!(self.out, "    {{");
        for (i, &to) in results.iter().enumerate() {
            let ty = self.program.ty(self.body.locals[to]);
            line!(self.out, "    {ty}r{i} = 0;");
            given.push(format!("&r{i}"));
        }
        line!(self.out, "    {name}({});", given.join(", "));
        for (i, &to) in results.iter().enumerate() {
            self.set(to, &format!("r{i}"));
        }
        line!(self.out, "    }}");
    }

    /// Int arithmetic that stops the program if the result does not fit.
    fn checked(&mut self, dst: LocalId, op: &str, a: &str, b: LocalId, span: Span) {
        let place = self.place(span);
        line!(
            self.out,
            "    if (cns_rare(__builtin_{op}_overflow({a}, v{b}, &v{dst}))) \
             cns_stop({place}, cns_overflow());"
        );
    }

    fn not_zero(&mut self, value: LocalId, span: Span) {
        let place = self.place(span);
        line!(
            self.out,
            "    if (cns_rare(v{value} == 0)) cns_stop({place}, cns_divided_by_zero());"
        );
    }

    fn assign(&mut self, dst: LocalId, value: &Rvalue, span: Span) {
        let value = match value {
            Rvalue::Int(i64::MIN) => "INT64_MIN".to_string(),
            Rvalue::Int(n) => format!("INT64_C({n})"),
            Rvalue::Float(f) if f.is_finite() => format!("{f:?}"),
            Rvalue::Float(_) => unreachable!("the lexer makes sure that literals fit"),
            Rvalue::Bool(value) => value.to_string(),
            Rvalue::Str(text) => {
                let text = self.program.text(text);
                format!("cns_share_text({text})")
            }
            Rvalue::Copy(src) => match self.body.locals[*src] {
                Ty::Str => format!("cns_share_text(v{src})"),
                Ty::Collection(_) => format!("cns_share(v{src})"),
                _ => format!("v{src}"),
            },
            Rvalue::Move(src) => {
                self.set(dst, &format!("v{src}"));
                if self.body.locals[*src].is_object() {
                    line!(self.out, "    v{src} = 0;");
                }
                return;
            }
            Rvalue::New => {
                let id = self.list(dst).expect("checked to be a list").idx();
                format!("cns_share(&empty{id})")
            }
            Rvalue::Len(src) => format!("v{src}->head.size"),
            Rvalue::Find(from, key) if self.key_type(*from).is_some() => {
                let (hash, search) = self.search(*from, *key);
                format!("{search}{hash})")
            }
            // The key of a List is the position itself.
            Rvalue::Find(from, key) => {
                format!("(uint64_t)v{key} < (uint64_t)v{from}->head.size ? v{key} : -1")
            }
            Rvalue::Locate(map, key) => {
                let place = self.place(span);
                let (hash, search) = self.search(*map, *key);
                line!(self.out, "    v{dst} = {search}{hash});");
                line!(
                    self.out,
                    "    if (cns_rare(v{dst} < 0)) cns_stop({place}, cns_no_key());"
                );
                return;
            }
            Rvalue::Keys(map) => return self.entries(dst, *map, true, span),
            Rvalue::Values(map) => return self.entries(dst, *map, false, span),
            Rvalue::Part {
                from,
                at,
                part,
                take,
            } => {
                self.check(*from, *at, span);
                let place = format!("v{from}->items[v{at}].p{part}");
                match (self.body.locals[dst], take) {
                    (Ty::Str, _) => format!("cns_share_text({place})"),
                    (Ty::Collection(_), false) => format!("cns_share({place})"),
                    (Ty::Collection(idx), true) => {
                        self.own(*from, span);
                        self.set(dst, &place);
                        let empty = format!("cns_share(&empty{})", idx.idx());
                        line!(self.out, "    {place} = {empty};");
                        return;
                    }
                    _ => place,
                }
            }
            Rvalue::Unary(UnOp::Not, src) => format!("!v{src}"),
            Rvalue::Unary(UnOp::Neg, src) => match self.body.locals[*src] {
                Ty::Float => format!("-v{src}"),
                _ => return self.checked(dst, "sub", "INT64_C(0)", *src, span),
            },
            Rvalue::Binary(op, a, b) => match self.binary(dst, *op, *a, *b, span) {
                Some(value) => value,
                None => return,
            },
            Rvalue::IntToFloat(src) => format!("(double)v{src}"),
            Rvalue::FloatToInt(src) => {
                let place = self.place(span);
                line!(
                    self.out,
                    "    {{ bool fits; v{dst} = cns_float_to_int(v{src}, &fits); \
                     if (cns_rare(!fits)) cns_stop({place}, cns_not_an_int()); }}"
                );
                return;
            }
            Rvalue::Format(parts) => {
                self.at(span);
                let parts: Vec<String> = parts.iter().map(|&part| self.part(part)).collect();
                let count = parts.len();
                assert!(count > 0, "a String of nothing is a constant");
                format!(
                    "cns_format((const cns_part[]){{{}}}, {count})",
                    parts.join(", ")
                )
            }
            Rvalue::Channel(_) => unreachable!("`used` looked for these"),
        };
        self.set(dst, &value);
    }

    /// A value to put into a String.
    fn part(&self, local: LocalId) -> String {
        let (kind, field) = match self.body.locals[local] {
            Ty::Int => ("INT", 'i'),
            Ty::Float => ("FLOAT", 'f'),
            Ty::Bool => ("BOOL", 'b'),
            Ty::Str => ("TEXT", 't'),
            Ty::Collection(_) => unreachable!("collections have no text form"),
        };
        format!("{{CNS_{kind}, .{field} = v{local}}}")
    }

    /// The result, unless this has already written it.
    fn binary(
        &mut self,
        dst: LocalId,
        op: BinOp,
        a: LocalId,
        b: LocalId,
        span: Span,
    ) -> Option<String> {
        let sign = match op {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            _ => unreachable!("lowering does not produce {op:?}"),
        };
        let value = match (self.body.locals[a], op) {
            (Ty::Int, BinOp::Add | BinOp::Sub | BinOp::Mul) => {
                let op = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    _ => "mul",
                };
                self.checked(dst, op, &format!("v{a}"), b, span);
                return None;
            }
            (Ty::Int, BinOp::Div) => {
                self.not_zero(b, span);
                let place = self.place(span);
                line!(
                    self.out,
                    "    if (cns_rare(v{b} == -1 && v{a} == INT64_MIN)) \
                     cns_stop({place}, cns_overflow());"
                );
                format!("v{a} / v{b}")
            }
            (Ty::Int, BinOp::Rem) => {
                self.not_zero(b, span);
                // C leaves open what the lowest Int % -1 is.
                format!("v{b} == -1 ? 0 : v{a} % v{b}")
            }
            (Ty::Float, BinOp::Rem) => format!("fmod(v{a}, v{b})"),
            (Ty::Str, BinOp::Eq) => format!("cns_same_text(v{a}, v{b})"),
            (Ty::Str, _) => format!("cns_compare_texts(v{a}, v{b}) {sign} 0"),
            _ => format!("v{a} {sign} v{b}"),
        };
        Some(value)
    }

    /// Puts the function together.
    fn finish(self, func: FuncId) -> String {
        let (program, body) = (self.program, self.body);
        let has_frame = !self.places.is_empty();
        if has_frame {
            let places = self.places.iter();
            let places: Vec<String> = places
                .map(|pos| format!("{{{}, {}}}", pos.line, pos.col))
                .collect();
            line!(
                program.constants,
                "static const cns_place places{func}[] = {{{}}};",
                places.join(", ")
            );
            let file = &program.sources.files()[self.source].name;
            let file = match is_std(file) {
                true => "0".to_string(),
                false => quoted(file),
            };
            line!(
                program.constants,
                "static const cns_function function{func} = {{{}, {file}, places{func}}};",
                quoted(&body.name)
            );
        }
        let mut out = String::new();
        line!(out, "{} {{", program.signature(func));
        for (i, &ty) in body.locals.iter().enumerate().skip(body.params) {
            let start = if ty.is_object() { " = 0" } else { "" };
            line!(out, "    {}v{i}{start};", program.ty(ty));
        }
        if !body.results.is_empty() {
            line!(out, "    {}result;", program.result(func));
        }
        if self.calls {
            // The limit leaves enough for functions of a normal size.
            let size = 8 * (body.locals.len() + self.results);
            line!(out, "    cns_needs_stack({size});");
        }
        if has_frame {
            line!(
                out,
                "    cns_frame frame = {{cns_top, &function{func}, 0}};"
            );
            line!(out, "    cns_top = &frame;");
        }
        out += &self.out;
        line!(out, "leave:;");
        for (i, &ty) in body.locals.iter().enumerate() {
            if ty.is_object() {
                line!(out, "    {}", drop(ty, &format!("v{i}")));
            }
        }
        if has_frame {
            line!(out, "    cns_top = frame.up;");
        }
        if !body.results.is_empty() {
            line!(out, "    return result;");
        }
        line!(out, "}}");
        out
    }
}

/// The C that frees the object in a place.
fn drop(ty: Ty, place: &str) -> String {
    match ty {
        Ty::Str => format!("cns_drop_text({place});"),
        _ => format!("cns_drop({place});"),
    }
}
