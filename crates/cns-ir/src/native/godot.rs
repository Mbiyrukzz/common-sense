//! The C for what a program asks Godot for, and for its scripts. `cns_godot.h` in `cns-runtime` has what it uses.
//!
//! Before Godot is called, all that can stop the program is done: it is looked whether each object is still there, and only then
//! do texts get their form for Godot. So nothing of Godot's is left over after an error.

use std::collections::HashSet;
use std::fmt::Write;

use cns_bytecode::{Ty, Whole};
use cns_godot::{Classes, Function, Group, Text};
use cns_sema::hir::{Asked, ClassId, FuncId, InEditor, LocalId};
use cns_syntax::Span;

use super::{All, Emitter, File, NativeLimits, c_int, drop, quoted, share};
use crate::godot::{Called, Form, Given, Script, ToGodot};

/// How many bytes of the stack have to be left for Godot. If it calls other scripts, these look again.
const STACK_FOR_GODOT: usize = 256 << 10;

/// What `cns_godot.h` calls a type of text.
fn text_type(text: Text) -> &'static str {
    match text {
        Text::String => "CNS_STRING",
        Text::Name => "CNS_NAME",
        Text::Path => "CNS_PATH",
    }
}

fn class_name(class: ClassId) -> &'static str {
    Classes::all().get(class).name
}

/// What C calls each number of a group in Godot.
fn number_type(group: &Group) -> &'static str {
    match group.is_whole {
        true => "int32_t",
        false => "float",
    }
}

impl File<'_> {
    /// The C for something that stays the same in each call, such as which function that is. It is there only once.
    fn asked(&mut self, ty: &str, value: &str) -> String {
        let next = self.asked.len();
        let id = *self.asked.entry(value.to_string()).or_insert(next);
        if id == next {
            line!(self.constants, "static {ty} cns_g{id} = {value};");
        }
        format!("&cns_g{id}")
    }

    fn known_text(&mut self, text: &str, form: Text) -> String {
        let (size, form) = (text.len(), text_type(form));
        let value = format!("{{{}, {size}, {form}, false, 0, 0}}", quoted(text));
        self.asked("cns_known", &value)
    }
}

impl Emitter<'_, '_> {
    /// Asks Godot for something.
    pub fn godot(&mut self, asked: &ToGodot, span: Span) {
        self.at(span);
        self.calls = true;
        self.others = self.others.max(STACK_FOR_GODOT);
        line!(self.out, "    {{");
        match asked.asked {
            Asked::Call(class, func) => self.ask(class, func, asked, span),
            Asked::New(class) => {
                let held = self.held_object(class);
                let class = self.file.known_text(class_name(class), Text::Name);
                line!(self.out, "    {held}void *r = cns_make_object({class});");
            }
            Asked::From(class) => self.as_class(class, asked),
        }
        if let Some(form) = asked.gives
            && !matches!(asked.asked, Asked::From(_))
        {
            self.take_back(form, asked.results.start);
        }
        line!(self.out, "    }}");
    }

    fn ask(&mut self, class: ClassId, func: &Function, asked: &ToGodot, span: Span) {
        let from = Classes::all().function(class, func.name);
        let (from, _) = from.expect("the checker has found it");
        let (from, name) = (quoted(class_name(from)), quoted(func.name));
        let value = format!("{{{from}, {name}, INT64_C({}), 0}}", func.hash);
        let function = self.file.asked("cns_asked", &value);
        line!(self.out, "    const void *f = cns_found({function});");
        let object = match asked.object {
            Some((first, form)) => self.object(first, form),
            None if func.is_static => "0".to_string(),
            None => {
                let value = format!("{{{}, 0}}", quoted(class_name(class)));
                format!(
                    "cns_single_object({})",
                    self.file.asked("cns_single", &value)
                )
            }
        };
        line!(self.out, "    void *o = {object};");
        for (i, arg) in asked.args.iter().enumerate() {
            match *arg {
                Given::Slots(first, form @ (Form::Object(_) | Form::Maybe(..))) => {
                    let object = self.object(first, form);
                    line!(self.out, "    void *x{i} = {object};");
                }
                Given::Slots(first, Form::Group(group)) if group.is_whole => {
                    for slot in first..first + group.count {
                        let wrong = format!("v{slot} != (int32_t)v{slot}");
                        self.stop_if(&wrong, "does_not_fit", Whole::Int32, span);
                    }
                }
                _ => {}
            }
        }
        let mut given = Vec::new();
        let mut texts = Vec::new();
        for (i, arg) in asked.args.iter().enumerate() {
            given.push(format!("&x{i}"));
            match arg {
                Given::Known(text, form) => {
                    let text = self.file.known_text(text, *form);
                    given[i] = format!("cns_known_text({text})");
                }
                Given::Slots(first, form) => match *form {
                    Form::Whole => line!(self.out, "    int64_t x{i} = v{first};"),
                    Form::Float => line!(self.out, "    double x{i} = v{first};"),
                    Form::Bool => line!(self.out, "    uint8_t x{i} = v{first};"),
                    Form::Group(group) => {
                        let (c, count) = (number_type(group), group.count);
                        let mut parts = vec![String::new(); count];
                        for at in 0..count {
                            parts[group.place(at)] = format!("({c})v{}", first + at);
                        }
                        let parts = parts.join(", ");
                        line!(self.out, "    {c} x{i}[{count}] = {{{parts}}};");
                    }
                    Form::Text(text) => {
                        let text = text_type(text);
                        line!(
                            self.out,
                            "    void *x{i} = cns_give_text(v{first}, {text});"
                        );
                        texts.push(format!("    cns_let_go_of(&x{i}, {text});"));
                    }
                    Form::Object(_) | Form::Maybe(..) => {}
                },
            }
        }
        let values = match given.is_empty() {
            true => "0",
            false => {
                let given = given.join(", ");
                line!(self.out, "    const void *const given[] = {{{given}}};");
                "given"
            }
        };
        let result = match asked.gives {
            None => "0",
            Some(form) => {
                let declared = match form {
                    Form::Whole => "int64_t r = 0".to_string(),
                    Form::Float => "double r = 0".to_string(),
                    Form::Bool => "uint8_t r = 0".to_string(),
                    Form::Group(group) => {
                        format!("{} r[{}] = {{0}}", number_type(group), group.count)
                    }
                    Form::Text(_) => "void *r = 0".to_string(),
                    Form::Object(class) | Form::Maybe(class, _) => {
                        format!("{}void *r = 0", self.held_object(class))
                    }
                };
                line!(self.out, "    {declared};");
                "&r"
            }
        };
        line!(self.out, "    cns_call_godot(f, o, {values}, {result});");
        for text in texts {
            line!(self.out, "{text}");
        }
    }

    /// Goes before a variable with an object that the program gets, if Godot counts it.
    fn held_object(&self, class: ClassId) -> &'static str {
        match Classes::all().get(class).is_counted {
            true => "CNS_HELD_OBJECT ",
            false => "",
        }
    }

    /// The C for what Godot knows an object by. Stops the program if that is gone.
    fn object(&self, first: LocalId, form: Form) -> String {
        match form {
            Form::Object(class) => {
                let class = quoted(class_name(class));
                match self.list(first) {
                    Some(_) => format!("cns_counted(&v{first}->link, {class})"),
                    None => format!("cns_object(v{first}, {class})"),
                }
            }
            Form::Maybe(class, at) => {
                let object = self.object(first + at, Form::Object(class));
                format!("v{first} ? 0 : {object}")
            }
            _ => unreachable!("these are no objects"),
        }
    }

    /// Puts what Godot has given into these slots. It is in the variable `r`.
    fn take_back(&mut self, form: Form, to: LocalId) {
        match form {
            Form::Whole | Form::Float => self.set(to, "r"),
            Form::Bool => self.set(to, "r != 0"),
            Form::Group(group) => {
                for at in 0..group.count {
                    self.set(to + at, &format!("r[{}]", group.place(at)));
                }
            }
            Form::Text(text) => {
                self.set(to, &format!("cns_take_text(&r, {})", text_type(text)));
            }
            Form::Object(_) => match self.list(to) {
                Some(idx) => {
                    let id = self.file.number(idx);
                    self.set(to, &format!("cns_keep_object(&cns_kind{id}, &r)"));
                }
                None => self.set(to, "cns_number(r)"),
            },
            Form::Maybe(_, at) => {
                line!(self.out, "    bool is = r != 0;");
                let value = match self.list(to + at) {
                    Some(idx) => {
                        let id = self.file.number(idx);
                        format!("is ? cns_keep_object(&cns_kind{id}, &r) : (void *)&cns_empty{id}")
                    }
                    None => "cns_number(r)".to_string(),
                };
                self.set(to + at, &value);
                self.set(to, "!is");
            }
        }
    }

    /// Gives an object as one of this class, if it is still there and belongs to it.
    fn as_class(&mut self, class: ClassId, asked: &ToGodot) {
        let Some((first, Form::Maybe(_, at))) = asked.object else {
            unreachable!("the checker makes an Option of it");
        };
        let class = self.file.known_text(class_name(class), Text::Name);
        let from = first + at;
        let (object, same) = match self.list(from) {
            Some(idx) => (
                format!("(void *)v{from}->link.id"),
                format!(
                    "is ? cns_share(v{from}) : (void *)&cns_empty{}",
                    self.file.number(idx)
                ),
            ),
            None => (
                format!("cns_object_with((uint64_t)v{from})"),
                format!("is ? v{from} : 0"),
            ),
        };
        line!(self.out, "    void *o = v{first} ? 0 : {object};");
        line!(self.out, "    bool is = o && cns_is_a(o, {class});");
        let to = asked.results.start;
        self.set(to + at, &same);
        self.set(to, "!is");
    }
}

/// The C that says which scripts there are, and calls them.
pub fn start(all: &All, scripts: &[Script], limits: NativeLimits) -> String {
    let mut file = File::new(all);
    let mut known: Vec<FuncId> = Vec::new();
    for script in scripts {
        let calls = script.calls.iter().map(|called| called.func);
        known.extend(calls.chain([script.new]));
        for &ty in &script.slots {
            file.collect(ty);
        }
    }
    file.collect_from(&known);
    let mut out = file.head(&known);
    line!(out, "\n#include <stddef.h>");
    let memory = limits.memory;
    line!(out, "\nsize_t cns_left = (size_t){memory};");
    line!(out, "const size_t cns_memory = (size_t){memory};");
    for (n, script) in scripts.iter().enumerate() {
        file.script(n, script, &mut out);
    }
    line!(out, "\nconst cns_script_kind cns_scripts[] = {{");
    for (n, script) in scripts.iter().enumerate() {
        let (name, class) = (quoted(&script.name), quoted(script.class));
        let (source, line) = file.place(script.span);
        let table = |name: &str, count: usize| match count {
            0 => "0, 0".to_string(),
            _ => format!("{name}{n}, {count}"),
        };
        let calls = table("cns_calls_of", script.calls.len());
        let fields = table("cns_fields_of", script.fields.len());
        line!(
            out,
            "    {{{name}, {class}, {source}, {line}, sizeof(cns_script{n}), cns_make_script{n}, cns_drop_script{n}, {calls}, {fields}}},"
        );
    }
    // C does not like an empty table.
    line!(out, "    {{0}},");
    line!(out, "}};");
    line!(out, "const size_t cns_script_count = {};", scripts.len());
    out
}

impl File<'_> {
    /// The C for the name of a file, and the line in it.
    fn place(&self, span: Span) -> (String, u32) {
        let source = self.all.sources.index(span);
        let line = self.all.lines[source].pos(span).line;
        (quoted(&self.all.sources.files()[source].name), line)
    }

    /// The C for a script, which has this number.
    fn script(&self, n: usize, script: &Script, out: &mut String) {
        line!(out, "\n/* {} */", script.name);
        line!(out, "\ntypedef struct {{");
        line!(out, "    cns_script head;");
        for (i, &ty) in script.slots.iter().enumerate() {
            line!(out, "    {}f{i};", self.ty(ty));
        }
        line!(out, "}} cns_script{n};");

        line!(
            out,
            "\nstatic void cns_make_script{n}(cns_script *script) {{"
        );
        line!(out, "    cns_script{n} *me = (cns_script{n} *)script;");
        let given = self.call_script(script.new, "script->node", out);
        for i in 0..script.slots.len() {
            line!(out, "    me->f{i} = {};", given(i));
        }
        line!(out, "    script->has_fields = true;");
        line!(out, "}}");

        line!(
            out,
            "\nstatic void cns_drop_script{n}(cns_script *script) {{"
        );
        line!(out, "    cns_script{n} *me = (cns_script{n} *)script;");
        line!(out, "    script->has_fields = false;");
        for (i, &ty) in script.slots.iter().enumerate() {
            if ty.is_object() {
                line!(out, "    {}", drop(ty, &format!("me->f{i}")));
            }
        }
        line!(out, "}}");

        for (k, called) in script.calls.iter().enumerate() {
            self.called(&format!("{n}_{k}"), n, script, called, out);
        }
        if !script.calls.is_empty() {
            line!(out, "\nstatic const cns_called cns_calls_of{n}[] = {{");
            for (k, called) in script.calls.iter().enumerate() {
                let body = &self.all.bodies[called.func];
                let (source, line) = self.place(body.name_span);
                let (name, function) = (quoted(called.name), quoted(&body.name));
                let gives = called.gives.is_some();
                let has_args = !called.params.is_empty();
                let args = match has_args {
                    true => format!(
                        "sizeof(cns_args{n}_{k}), cns_take_args{n}_{k}, cns_drop_args{n}_{k}"
                    ),
                    false => "0, 0, 0".to_string(),
                };
                line!(
                    out,
                    "    {{{name}, {function}, {source}, {line}, {gives}, {args}, cns_run{n}_{k}}},"
                );
            }
            line!(out, "}};");
        }
        if !script.fields.is_empty() {
            line!(out, "\nstatic const cns_in_editor cns_fields_of{n}[] = {{");
            for field in &script.fields {
                let (form, low, high, names) = in_editor(&field.form);
                let group = match field.form {
                    InEditor::Group(group) => {
                        let (number, count) = (group.number, group.count);
                        format!(
                            "{{{number}, {count}, {}, {}}}",
                            group.is_whole, group.is_turned
                        )
                    }
                    _ => "{0}".to_string(),
                };
                let (name, names) = (quoted(&field.name), quoted(&names));
                let at = field.first;
                line!(
                    out,
                    "    {{{name}, CNS_FIELD_{form}, offsetof(cns_script{n}, f{at}), {}, {}, {names}, {group}}},",
                    c_int(low),
                    c_int(high)
                );
            }
            line!(out, "}};");
        }
    }

    /// Calls a function of a script, and gives the C for each of its results.
    fn call_script(
        &self,
        func: FuncId,
        args: &str,
        out: &mut String,
    ) -> impl Fn(usize) -> String + use<> {
        let count = self.all.bodies[func].results.len();
        let call = self.all.call(func, args);
        match count {
            0 => line!(out, "    {call};"),
            _ => line!(out, "    {}r = {call};", self.result(func)),
        }
        move |i| match count {
            1 => "r".to_string(),
            _ => format!("r.p{i}"),
        }
    }

    /// What there is for a function that Godot calls. `id` is for names, and the script has the number `n`.
    fn called(&self, id: &str, n: usize, script: &Script, called: &Called, out: &mut String) {
        let body = &self.all.bodies[called.func];
        let own = script.slots.len();
        let params = || body.locals[..body.params].iter().enumerate().skip(own);
        if !called.params.is_empty() {
            line!(out, "\ntypedef struct {{");
            for (i, &ty) in params() {
                line!(out, "    {}v{i};", self.ty(ty));
            }
            line!(out, "}} cns_args{id};");
            line!(
                out,
                "\nstatic void cns_take_args{id}(void *args, const void *const *given) {{"
            );
            line!(out, "    cns_args{id} *all = args;");
            for (at, &(first, form)) in called.params.iter().enumerate() {
                self.take(&format!("given[{at}]"), first, form, &body.locals, out);
            }
            line!(out, "}}");
            line!(out, "\nstatic void cns_drop_args{id}(void *args) {{");
            line!(out, "    cns_args{id} *all = args;");
            for (i, &ty) in params().filter(|(_, ty)| ty.is_object()) {
                line!(out, "    {}", drop(ty, &format!("all->v{i}")));
            }
            line!(out, "}}");
        }

        line!(
            out,
            "\nstatic void cns_run{id}(cns_script *script, void *args, void *result) {{"
        );
        line!(out, "    cns_script{n} *me = (cns_script{n} *)script;");
        if !called.params.is_empty() {
            line!(out, "    cns_args{id} *all = args;");
        }
        // The function gets all of these, and frees them also after an error.
        for (i, &ty) in params().filter(|(_, ty)| ty.is_object()) {
            line!(out, "    {}v{i} = all->v{i};", self.ty(ty));
            line!(out, "    all->v{i} = 0;");
        }
        if called.changes {
            line!(out, "    script->has_fields = false;");
        }
        let fields = script.slots.iter().enumerate();
        let fields = fields.map(|(i, &ty)| match called.changes {
            true => format!("me->f{i}"),
            false => share(ty, &format!("me->f{i}")),
        });
        let others = params().map(|(i, ty)| match ty.is_object() {
            true => format!("v{i}"),
            false => format!("all->v{i}"),
        });
        let args: Vec<String> = fields.chain(others).collect();
        let given = self.call_script(called.func, &args.join(", "), out);
        let mut first = 0;
        if called.changes {
            for i in 0..own {
                line!(out, "    me->f{i} = {};", given(i));
            }
            line!(out, "    script->has_fields = true;");
            first = own;
        }
        if let Some(form) = called.gives {
            self.give(form, &|i| given(first + i), out);
        }
        line!(out, "}}");
    }

    /// Takes an argument that Godot gives to a script, and puts it where the function has it.
    fn take(&self, given: &str, first: LocalId, form: Form, locals: &[Ty], out: &mut String) {
        let to = format!("all->v{first}");
        let object = format!("*(void *const *){given}");
        let counted = |slot: LocalId| match locals[slot] {
            Ty::Collection(idx) => Some(self.number(idx)),
            _ => None,
        };
        match form {
            Form::Whole => line!(out, "    {to} = *(const int64_t *){given};"),
            Form::Float => line!(out, "    {to} = *(const double *){given};"),
            Form::Bool => line!(out, "    {to} = *(const uint8_t *){given} != 0;"),
            Form::Group(group) => {
                let c = number_type(group);
                for at in 0..group.count {
                    let (to, from) = (first + at, group.place(at));
                    line!(out, "    all->v{to} = ((const {c} *){given})[{from}];");
                }
            }
            Form::Text(text) => {
                let text = text_type(text);
                line!(out, "    {to} = cns_copy_text({given}, {text});");
            }
            Form::Object(_) => match counted(first) {
                Some(id) => line!(out, "    {to} = cns_share_object(&cns_kind{id}, {object});"),
                None => line!(out, "    {to} = cns_number({object});"),
            },
            Form::Maybe(_, at) => {
                let inner = first + at;
                let value = match counted(inner) {
                    Some(id) => format!("cns_share_object(&cns_kind{id}, {object})"),
                    None => format!("cns_number({object})"),
                };
                line!(out, "    all->v{inner} = {value};");
                line!(out, "    {to} = !{object};");
            }
        }
    }

    /// Gives Godot what a function of a script has given. `from` is the C for each of its slots.
    fn give(&self, form: Form, from: &dyn Fn(usize) -> String, out: &mut String) {
        let first = from(0);
        let is_counted = |class: ClassId| Classes::all().get(class).is_counted;
        match form {
            Form::Whole => line!(out, "    *(int64_t *)result = {first};"),
            Form::Float => line!(out, "    *(double *)result = {first};"),
            Form::Bool => line!(out, "    *(uint8_t *)result = {first};"),
            // No function of a node gives whole ones, so nobody has to look whether they fit.
            Form::Group(group) => {
                let c = number_type(group);
                for at in 0..group.count {
                    let to = group.place(at);
                    line!(out, "    (({c} *)result)[{to}] = ({c}){};", from(at));
                }
            }
            Form::Text(text) => {
                let text = text_type(text);
                line!(out, "    cns_let_go_of(result, {text});");
                line!(
                    out,
                    "    *(void **)result = cns_give_text({first}, {text});"
                );
                line!(out, "    cns_drop_text({first});");
            }
            Form::Object(class) if is_counted(class) => {
                line!(out, "    cns_give_object(result, &{first}->link);");
                line!(out, "    cns_drop({first});");
            }
            Form::Object(_) => {
                line!(
                    out,
                    "    *(void **)result = cns_object_with((uint64_t){first});"
                );
            }
            // An empty one is the same as no object.
            Form::Maybe(class, at) => self.give(Form::Object(class), &|i| from(at + i), out),
        }
    }
}

/// What C calls the form of a field, with the lowest and the highest number and the names that it can have.
fn in_editor(form: &InEditor) -> (String, i64, i64, String) {
    let plain = |name: &str| (name.to_string(), 0, 0, String::new());
    match form {
        InEditor::Whole(of) => {
            let (low, high) = of.limits();
            ("WHOLE".to_string(), low, high, String::new())
        }
        InEditor::Float => plain("FLOAT"),
        InEditor::Float32 => plain("FLOAT32"),
        InEditor::Bool => plain("BOOL"),
        InEditor::Text => plain("TEXT"),
        InEditor::Group(_) => plain("GROUP"),
        InEditor::Choice(names) => {
            let last = names.len() as i64 - 1;
            ("CHOICE".to_string(), 0, last, names.join(","))
        }
        InEditor::Named(kind) => {
            let kind = Classes::all().kind(*kind);
            let mut known = HashSet::new();
            // The editor shows a box for each that can be there, and none for nothing. If two names have the same number, one is enough.
            let names = kind
                .names
                .iter()
                .filter(|(_, number)| (*number != 0 || !kind.is_set) && known.insert(*number));
            let names: Vec<String> = names
                .map(|(name, number)| format!("{name}:{number}"))
                .collect();
            let form = if kind.is_set { "SET" } else { "CHOICE" };
            (form.to_string(), i64::MIN, i64::MAX, names.join(","))
        }
    }
}
