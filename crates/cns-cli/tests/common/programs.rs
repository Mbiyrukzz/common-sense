//! Random programs with what native programs can do: numbers, Decimals, Strings and their methods,
//! structs, enums, generic types, lists, maps and functions.
//!
//! The rules for moving are only known roughly here, so some of the programs have errors.

use std::collections::HashSet;

use crate::common::Random;

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Int,
    Float,
    Decimal,
    Bool,
    Text,
    /// With this many Floats.
    Vector(usize),
    Struct(usize),
    Enum(usize),
    List(Box<Ty>),
    Option(Box<Ty>),
    /// With the type of the keys: Int, Bool, Text or a struct of these that is `Plain`.
    Map(Box<Ty>, Box<Ty>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Read,
    Mut,
    Take,
}

struct Func {
    params: Vec<(Mode, Ty)>,
    ret: Ty,
}

#[derive(Clone)]
struct Var {
    name: String,
    ty: Ty,
    /// Whether it can be changed.
    is_var: bool,
    /// Whether it belongs to the function, and how many loops it was declared in.
    owned: bool,
    loops: usize,
    /// Whether it was moved to somewhere else.
    gone: bool,
    /// The variable that this is a part of, for a name in a pattern.
    part_of: Option<String>,
}

struct Writer {
    random: Random,
    /// The size of all vectors in this program.
    size: usize,
    structs: Vec<Vec<Ty>>,
    /// For each variant, what is in it.
    enums: Vec<Vec<Vec<Ty>>>,
    /// The structs with an order of their own.
    ordered: Vec<usize>,
    /// The structs that are copied, have `==`, and are keys if everything in them is.
    plain: Vec<usize>,
    funcs: Vec<Func>,
    vars: Vec<Var>,
    loops: usize,
    /// What has to be true for the statement that is being written.
    guards: Vec<String>,
    ret: Ty,
    names: usize,
    out: String,
    indent: usize,
}

pub fn random_program(seed: u64) -> String {
    // Seeds that are close to each other should not give similar programs.
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    for _ in 0..8 {
        random.next();
    }
    let size = 2 + random.below(3);
    let mut writer = Writer {
        random,
        size,
        structs: Vec::new(),
        enums: Vec::new(),
        ordered: Vec::new(),
        plain: Vec::new(),
        funcs: Vec::new(),
        vars: Vec::new(),
        loops: 0,
        guards: Vec::new(),
        ret: Ty::Int,
        names: 0,
        out: String::new(),
        indent: 0,
    };
    writer.program();
    writer.out
}

/// Strings with characters that could mean something elsewhere.
const TEXTS: [&str; 9] = [
    "",
    "a",
    "tea",
    "green tea",
    "größer",
    "%s\\n",
    "日本",
    "??/",
    "\\\"x\\\"",
];

/// What has `<`.
const ORDERED: [Ty; 4] = [Ty::Int, Ty::Float, Ty::Decimal, Ty::Text];

impl Writer {
    fn line(&mut self, text: &str) {
        self.out += &"    ".repeat(self.indent);
        self.out += text;
        self.out.push('\n');
    }

    fn name(&mut self, start: &str) -> String {
        self.names += 1;
        format!("{start}{}", self.names)
    }

    fn program(&mut self) {
        for i in 0..1 + self.random.below(3) {
            let count = 1 + self.random.below(4);
            let is_small = self.random.percent(50);
            let fields: Vec<Ty> = (0..count)
                .map(|_| match is_small {
                    true => self.small_ty(),
                    false => self.ty(2),
                })
                .collect();
            let is_plain = fields.iter().all(|ty| self.is_plain(ty)) && self.random.percent(85);
            // What it is sorted by can be the same for many of them.
            let order = fields.iter().position(|ty| ORDERED.contains(ty));
            let has_order = order.is_some() && self.random.percent(70);
            let traits = match (is_plain, has_order) {
                (true, true) => ": Plain + Sortable",
                (true, false) => ": Plain",
                (false, true) => ": Sortable",
                (false, false) => "",
            };
            self.line(&format!("struct S{i}{traits} {{"));
            for (field, ty) in fields.iter().enumerate() {
                let text = format!("    f{field}: {}", show(ty));
                self.line(&text);
            }
            if let Some(field) = order.filter(|_| has_order) {
                let sign = self.random.pick(&["<", ">", ">="]);
                self.line(&format!(
                    "    fn is_before(self, other: S{i}) -> Bool {{ return self.f{field} {sign} other.f{field} }}"
                ));
                self.ordered.push(i);
            }
            self.line("}");
            self.structs.push(fields);
            if is_plain {
                self.plain.push(i);
            }
        }
        // One that can be nested as deep as it wants.
        let tree = self.structs.len();
        self.line(&format!("struct S{tree} {{ f0: Int, f1: List<S{tree}> }}"));
        let kids = Ty::List(Box::new(Ty::Struct(tree)));
        self.structs.push(vec![Ty::Int, kids]);
        for i in 0..1 + self.random.below(2) {
            let count = 2 + self.random.below(3);
            let mut variants = Vec::new();
            for _ in 0..count {
                let values = self.random.below(3);
                variants.push((0..values).map(|_| self.ty(1)).collect::<Vec<Ty>>());
            }
            self.line(&format!("enum E{i} {{"));
            for (variant, values) in variants.iter().enumerate() {
                let types: Vec<String> = values.iter().map(show).collect();
                let types = match types.is_empty() {
                    true => String::new(),
                    false => format!("({})", types.join(", ")),
                };
                self.line(&format!("    V{variant}{types}"));
            }
            self.line("}");
            self.enums.push(variants);
        }
        self.line("fn same<T>(x: take T) -> T { return x }");
        self.line(
            "fn swap<T>(a: mut T, b: take T) -> T { let old = copy(a)\n a = b\n return old }",
        );
        self.line("fn last<T>(list: take List<T>, other: take T) -> T {");
        self.line("    var mine = list");
        self.line("    return match mine.pop() { Some(x) => x, None => other }\n}");
        self.line("fn down(n: Int) -> Int { if n <= 0 { return 0 }\n return 1 + down(n - 1) }");
        for i in 0..2 + self.random.below(4) {
            self.function(i);
        }
        self.main();
        self.forms();
    }

    fn ty(&mut self, depth: usize) -> Ty {
        let pick = self.random.below(if depth == 0 { 5 } else { 14 });
        match pick {
            1 if self.random.percent(40) => Ty::Decimal,
            0 | 1 => Ty::Int,
            2 if self.random.percent(40) => Ty::Vector(self.size),
            2 => Ty::Float,
            3 => Ty::Bool,
            4 => Ty::Text,
            5 | 6 if !self.structs.is_empty() => Ty::Struct(self.random.below(self.structs.len())),
            7 if !self.enums.is_empty() => Ty::Enum(self.random.below(self.enums.len())),
            8 => Ty::Option(Box::new(self.ty(depth - 1))),
            12 | 13 => self.map(depth - 1),
            _ => Ty::List(Box::new(self.ty(depth - 1))),
        }
    }

    /// What can be in a struct that is `Plain`.
    fn small_ty(&mut self) -> Ty {
        match self.plain.is_empty() || self.random.percent(75) {
            true => self.ty(0),
            false => Ty::Struct(self.random.pick(&self.plain)),
        }
    }

    fn is_plain(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Int | Ty::Float | Ty::Decimal | Ty::Bool | Ty::Text | Ty::Vector(_) => true,
            Ty::Struct(id) => self.plain.contains(id),
            _ => false,
        }
    }

    fn is_key(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Int | Ty::Bool | Ty::Text => true,
            Ty::Struct(id) if self.plain.contains(id) => {
                self.structs[*id].iter().all(|ty| self.is_key(ty))
            }
            _ => false,
        }
    }

    fn key_ty(&mut self) -> Ty {
        let structs = self.plain.iter().map(|id| Ty::Struct(*id));
        let structs: Vec<Ty> = structs.filter(|ty| self.is_key(ty)).collect();
        match !structs.is_empty() && self.random.percent(40) {
            true => self.random.pick(&structs),
            false => self.random.pick(&[Ty::Int, Ty::Bool, Ty::Text, Ty::Text]),
        }
    }

    fn map(&mut self, depth: usize) -> Ty {
        let key = self.key_ty();
        Ty::Map(Box::new(key), Box::new(self.ty(depth)))
    }

    /// A key that is often in a map already.
    fn key(&mut self, ty: &Ty) -> String {
        match ty {
            Ty::Int => self.random.below(5).to_string(),
            Ty::Text => format!("\"{}\"", self.random.pick(&TEXTS[..5])),
            Ty::Struct(id) => {
                let fields = self.structs[*id].clone();
                let fields = fields.iter().enumerate();
                let fields: Vec<String> = fields
                    .map(|(i, ty)| format!("f{i}: {}", self.key(ty)))
                    .collect();
                format!("S{id} {{ {} }}", fields.join(", "))
            }
            _ => self.random.pick(&["true", "false"]).to_string(),
        }
    }

    fn moves(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Map(..) => true,
            Ty::Int | Ty::Float | Ty::Decimal | Ty::Bool | Ty::Text | Ty::Vector(_) => false,
            Ty::Struct(id) => !self.plain.contains(id),
            Ty::List(_) => true,
            Ty::Enum(id) => self.enums[*id].iter().flatten().any(|ty| self.moves(ty)),
            Ty::Option(ty) => self.moves(ty),
        }
    }

    fn function(&mut self, id: usize) {
        self.vars.clear();
        let mut params = Vec::new();
        for i in 0..self.random.below(4) {
            let ty = self.ty(2);
            let mode = self
                .random
                .pick(&[Mode::Read, Mode::Read, Mode::Mut, Mode::Take]);
            self.vars.push(Var {
                name: format!("p{i}"),
                ty: ty.clone(),
                is_var: mode == Mode::Mut,
                owned: mode == Mode::Take,
                loops: 0,
                gone: false,
                part_of: None,
            });
            params.push((mode, ty));
        }
        self.ret = self.ty(2);
        let shown = params.iter().enumerate().map(|(i, (mode, ty))| {
            let mode = match mode {
                Mode::Read => "",
                Mode::Mut => "mut ",
                Mode::Take => "take ",
            };
            format!("p{i}: {mode}{}", show(ty))
        });
        let shown: Vec<String> = shown.collect();
        let head = format!("fn g{id}({}) -> {} {{", shown.join(", "), show(&self.ret));
        self.line(&head);
        self.indent += 1;
        let count = 2 + self.random.below(4);
        self.statements(count, 2);
        for var in self.vars.clone().into_iter().filter(|var| !var.gone) {
            if self.random.percent(40) {
                let form = self.form(&var.ty, &var.name);
                self.line(&format!("print({form})"));
            }
        }
        let ret = self.ret.clone();
        self.finish_with(&ret, "return ");
        self.indent -= 1;
        self.line("}");
        let ret = self.ret.clone();
        self.funcs.push(Func { params, ret });
    }

    fn main(&mut self) {
        self.vars.clear();
        self.line("fn main() {");
        self.indent += 1;
        self.ret = Ty::Option(Box::new(Ty::Option(Box::new(Ty::Int))));
        let count = 5 + self.random.below(8);
        for _ in 0..2 {
            self.declare();
        }
        self.statements(count, 2);
        for id in 0..self.funcs.len() {
            let ret = self.funcs[id].ret.clone();
            for _ in 0..1 + self.random.below(2) {
                if let Some(call) = self.call_to(id, 2) {
                    let form = self.form(&ret, &call);
                    self.guarded(&format!("print({form})"));
                }
                self.guards.clear();
            }
        }
        for var in self.vars.clone().into_iter().filter(|var| !var.gone) {
            let form = self.form(&var.ty, &var.name);
            self.line(&format!("print({form})"));
        }
        self.line("print(down(1000))");
        self.indent -= 1;
        self.line("}");
    }

    /// Writes something that needs a value, such as `return`, which nothing can be around.
    fn finish_with(&mut self, ty: &Ty, before: &str) {
        let value = self.value(ty, 2);
        match self.guards.is_empty() {
            true => self.line(&format!("{before}{value}")),
            false => {
                let guards = std::mem::take(&mut self.guards).join(" && ");
                self.line(&format!("if {guards} {{ {before}{value} }}"));
                let simple = self.simple(ty);
                self.line(&format!("{before}{simple}"));
            }
        }
    }

    fn statements(&mut self, count: usize, depth: usize) {
        for _ in 0..count {
            self.statement(depth);
        }
    }

    /// A block with variables of its own.
    fn block(&mut self, vars: Vec<Var>, depth: usize) {
        let before: Vec<bool> = self.vars.iter().map(|var| var.gone).collect();
        self.vars.extend(vars);
        self.indent += 1;
        let count = 1 + self.random.below(3);
        self.statements(count, depth);
        self.indent -= 1;
        self.vars.truncate(before.len());
        // What was filled again is only so if this block runs.
        for (var, before) in self.vars.iter_mut().zip(before) {
            var.gone |= before;
        }
    }

    /// Writes a statement, inside of an `if` for what it needs.
    fn guarded(&mut self, text: &str) {
        let guards = std::mem::take(&mut self.guards);
        match guards.is_empty() {
            true => self.line(text),
            false => self.line(&format!("if {} {{ {text} }}", guards.join(" && "))),
        }
    }

    fn declare(&mut self) {
        let ty = self.ty(2);
        let name = self.name("v");
        let is_var = !self.random.percent(25);
        let value = self.value(&ty, 3);
        if self.guards.is_empty() {
            let word = if is_var { "var" } else { "let" };
            self.line(&format!("{word} {name}: {} = {value}", show(&ty)));
        } else {
            let simple = self.simple(&ty);
            self.line(&format!("var {name}: {} = {simple}", show(&ty)));
            self.guarded(&format!("{name} = {value}"));
        }
        self.vars.push(Var {
            name,
            ty,
            is_var,
            owned: true,
            loops: self.loops,
            gone: false,
            part_of: None,
        });
    }

    fn statement(&mut self, depth: usize) {
        match self.random.below(if depth == 0 { 60 } else { 100 }) {
            0..16 => self.declare(),
            16..18 => {
                // Something that was moved can be used again after this.
                let gone = |var: &Var| var.gone && var.is_var;
                if let Some(at) = self.vars.iter().rposition(gone) {
                    let Var { name, ty, .. } = self.vars[at].clone();
                    let value = self.value(&ty, 2);
                    self.vars[at].gone = !self.guards.is_empty();
                    self.guarded(&format!("{name} = {value}"));
                }
            }
            18..30 => {
                let ty = self.ty(2);
                if let Some(place) = self.place(&ty, true) {
                    let sign = match ty {
                        Ty::Int | Ty::Float if self.random.percent(40) => "+=",
                        Ty::Vector(_) if self.random.percent(60) => {
                            self.random.pick(&["+=", "-=", "*="])
                        }
                        Ty::Text if self.random.percent(40) => "+=",
                        _ => "=",
                    };
                    let value = self.value(&ty, 2);
                    self.guarded(&format!("{place} {sign} {value}"));
                }
            }
            30..41 => self.change_list(),
            41..46 => self.change_map(),
            46..50 => {
                let ty = self.ty(2);
                let value = self.value(&ty, 2);
                let form = self.form(&ty, &value);
                self.guarded(&format!("print({form})"));
            }
            50..54 => {
                let vars = self.vars.iter().filter(|var| !var.gone);
                let vars: Vec<Var> = vars.cloned().collect();
                if !vars.is_empty() {
                    let var = self.random.pick(&vars);
                    let form = self.form(&var.ty, &var.name);
                    self.line(&format!("print({form})"));
                }
            }
            54..58 => {
                let a = self.value(&Ty::Int, 1);
                self.guarded(&format!("assert({a} % 50 != 49)"));
            }
            58..60 => {
                if self.loops > 0 {
                    let word = self.random.pick(&["break", "continue"]);
                    let cond = self.value(&Ty::Bool, 1);
                    self.guards.push(format!("({cond})"));
                    self.guarded(word);
                }
            }
            60..63 => self.match_on_values(depth),
            63..70 => {
                let cond = self.value(&Ty::Bool, 2);
                self.guards.push(format!("({cond})"));
                let cond = std::mem::take(&mut self.guards).join(" && ");
                self.line(&format!("if {cond} {{"));
                self.block(Vec::new(), depth - 1);
                if self.random.percent(50) {
                    self.line("} else {");
                    self.block(Vec::new(), depth - 1);
                }
                self.line("}");
            }
            70..78 => {
                let counter = self.name("i");
                let end = 1 + self.random.below(5);
                let while_loop = self.random.percent(30);
                if while_loop {
                    self.line(&format!("var {counter} = 0"));
                    self.line(&format!("while {counter} < {end} {{"));
                    self.line(&format!("    {counter} += 1"));
                } else {
                    self.line(&format!("for {counter} in 0..{end} {{"));
                }
                self.loops += 1;
                self.block(vec![looked_at(counter, Ty::Int)], depth - 1);
                self.loops -= 1;
                self.line("}");
            }
            78..86 => {
                let item = self.ty(1);
                let (list, key) = match self.random.percent(35) {
                    true => {
                        let key = self.key_ty();
                        let map = Ty::Map(Box::new(key.clone()), Box::new(item.clone()));
                        (map, key)
                    }
                    false => (Ty::List(Box::new(item.clone())), Ty::Int),
                };
                let place = match self.random.percent(25) {
                    true => {
                        let value = self.value(&list, 1);
                        Some(typed(&list, &value))
                    }
                    false => self.place(&list, false),
                };
                let Some(place) = place else {
                    return;
                };
                let (at, name) = (self.name("i"), self.name("x"));
                let guards = std::mem::take(&mut self.guards);
                let start = match guards.is_empty() {
                    true => String::new(),
                    false => format!("if {} {{ ", guards.join(" && ")),
                };
                self.line(&format!("{start}for {at}, {name} in {place} {{"));
                self.loops += 1;
                let vars = vec![looked_at(at, key), looked_at(name, item)];
                self.block(vars, depth - 1);
                self.loops -= 1;
                self.line(if guards.is_empty() { "}" } else { "} }" });
            }
            86..95 => self.match_statement(depth),
            _ => {
                let ret = self.ret.clone();
                if self.in_main() {
                    return;
                }
                let cond = self.value(&Ty::Bool, 1);
                self.guards.push(format!("({cond})"));
                let value = self.value(&ret, 1);
                self.guarded(&format!("return {value}"));
            }
        }
    }

    fn change_list(&mut self) {
        let item = self.ty(1);
        let list = Ty::List(Box::new(item.clone()));
        let Some(place) = self.place(&list, true) else {
            return;
        };
        let unsafely = self.random.percent(3);
        match self.random.below(13) {
            0..5 => {
                let value = self.value(&item, 2);
                self.guarded(&format!("{place}.push({value})"));
            }
            10 | 11 => {
                let more = self.value(&list, 2);
                self.guarded(&format!("{place}.add({more})"));
            }
            5 | 6 => {
                let value = self.value(&item, 1);
                let at = self.random.below(3);
                if !unsafely {
                    self.guards.push(format!("{place}.len() >= {at}"));
                }
                self.guarded(&format!("{place}.insert({at}, {value})"));
            }
            7 => {
                let form = self.form(&Ty::Option(Box::new(item)), &format!("{place}.pop()"));
                self.guarded(&format!("print({form})"));
            }
            8 => {
                let at = self.random.below(3);
                if !unsafely {
                    self.guards.push(format!("{place}.len() > {at}"));
                }
                let form = self.form(&item, &format!("{place}.remove({at})"));
                self.guarded(&format!("print({form})"));
            }
            _ if ORDERED.contains(&item) => self.guarded(&format!("{place}.sort()")),
            _ => match item {
                Ty::Struct(id) if self.ordered.contains(&id) => {
                    self.guarded(&format!("{place}.sort()"));
                }
                _ => self.guards.clear(),
            },
        }
    }

    fn change_map(&mut self) {
        let map = self.map(1);
        let Some(place) = self.place(&map, true) else {
            return;
        };
        let Ty::Map(key, item) = map else {
            unreachable!("made above");
        };
        let key = self.key(&key);
        match self.random.below(3) {
            0 => {
                let form = self.form(&Ty::Option(item), &format!("{place}.remove({key})"));
                self.guarded(&format!("print({form})"));
            }
            _ => {
                let value = self.value(&item, 2);
                self.guarded(&format!("{place}[{key}] = {value}"));
            }
        }
    }

    fn match_statement(&mut self, depth: usize) {
        let id = self.random.below(self.enums.len());
        let ty = Ty::Enum(id);
        let (loops, moves) = (self.loops, self.moves(&ty));
        let whole = |var: &&Var| var.owned && !var.gone && var.loops == loops && var.ty == ty;
        let whole = self
            .vars
            .iter()
            .rev()
            .find(whole)
            .map(|var| var.name.clone());
        // Whether the names in the patterns can be moved, and what they are taken out of.
        let mut owned = moves;
        let mut part_of = None;
        let place = match self.random.below(4) {
            0 => self.fresh(&ty),
            1 | 2 if whole.is_some() => {
                part_of = whole.clone();
                whole
            }
            _ => {
                owned = false;
                self.place(&ty, false)
            }
        };
        let Some(place) = place else {
            return;
        };
        let guards = std::mem::take(&mut self.guards);
        let start = match guards.is_empty() {
            true => String::new(),
            false => format!("if {} {{ ", guards.join(" && ")),
        };
        let variants = self.enums[id].clone();
        let names = |writer: &mut Self, variant: usize| {
            let (pattern, mut vars) = writer.pattern(&format!("V{variant}"), &variants[variant]);
            for var in &mut vars {
                var.owned = owned;
                var.loops = loops;
                var.part_of = part_of.clone();
            }
            (pattern, vars)
        };
        if self.random.percent(35) {
            let variant = self.random.below(variants.len());
            let (pattern, vars) = names(self, variant);
            self.line(&format!("{start}if let {pattern} = {place} {{"));
            self.block(vars, depth - 1);
            if self.random.percent(60) {
                self.line("} else {");
                self.block(Vec::new(), depth - 1);
            }
            self.line(if guards.is_empty() { "}" } else { "} }" });
            return;
        }
        self.line(&format!("{start}match {place} {{"));
        self.indent += 1;
        for variant in 0..variants.len() {
            let (pattern, vars) = names(self, variant);
            self.line(&format!("{pattern} => {{"));
            self.block(vars, depth - 1);
            self.line("}");
        }
        self.indent -= 1;
        self.line(if guards.is_empty() { "}" } else { "} }" });
    }

    /// A value that is no enum, and patterns for some that it can have.
    fn matched(&mut self, depth: usize) -> (String, Vec<&'static str>) {
        let (ty, all) = match self.random.below(5) {
            0 | 1 => (Ty::Int, &["0", "1", "-1", "3"][..]),
            2 | 3 => (Ty::Text, &["\"\"", "\"a\"", "\"tea\"", "\"日\""][..]),
            _ => (Ty::Bool, &["true", "false"][..]),
        };
        let start = self.random.below(all.len());
        let value = self.value(&ty, depth);
        (format!("({value})"), all[start..].to_vec())
    }

    fn match_on_values(&mut self, depth: usize) {
        let (value, patterns) = self.matched(1);
        let guards = std::mem::take(&mut self.guards);
        let start = match guards.is_empty() {
            true => String::new(),
            false => format!("if {} {{ ", guards.join(" && ")),
        };
        self.line(&format!("{start}match {value} {{"));
        self.indent += 1;
        // Nothing is left for `_` after these.
        let is_all = patterns == ["true", "false"];
        let rest = (!is_all).then_some("_");
        for pattern in patterns.into_iter().chain(rest) {
            self.line(&format!("{pattern} => {{"));
            self.block(Vec::new(), depth - 1);
            self.line("}");
        }
        self.indent -= 1;
        self.line(if guards.is_empty() { "}" } else { "} }" });
    }

    /// `if a { b } else { c }`, and what is like it.
    fn choice(&mut self, ty: &Ty, depth: usize) -> String {
        let kind = self.random.below(5);
        let option = Ty::Option(Box::new(ty.clone()));
        let (head, patterns) = match kind {
            0..2 => (self.value(&Ty::Bool, depth), Vec::new()),
            2 => (typed(&option, &self.value(&option, depth)), Vec::new()),
            _ => self.matched(depth),
        };
        let before = std::mem::take(&mut self.guards);
        let side = |writer: &mut Self| {
            let value = writer.value(ty, depth);
            // What a guard asks for could have changed until this is needed.
            match writer.guards.is_empty() {
                true => value,
                false => {
                    writer.guards.clear();
                    writer.simple(ty)
                }
            }
        };
        let (first, second) = (side(self), side(self));
        let text = match kind {
            0 => format!("if {head} {{ {first} }} else {{ {second} }}"),
            1 => {
                let (other, third) = (self.simple(&Ty::Bool), side(self));
                format!("if {head} {{ {first} }} else if {other} {{ {second} }} else {{ {third} }}")
            }
            2 => format!("if let Some(z) = {head} {{ z }} else {{ {first} }}"),
            _ if patterns == ["true", "false"] => {
                format!("match {head} {{ true => {first}, false => {second} }}")
            }
            _ => format!(
                "match {head} {{ {} => {first}, _ => {second} }}",
                patterns[0]
            ),
        };
        self.guards = before;
        text
    }

    fn pattern(&mut self, variant: &str, values: &[Ty]) -> (String, Vec<Var>) {
        if values.is_empty() {
            return (variant.to_string(), Vec::new());
        }
        let mut names = Vec::new();
        let mut vars = Vec::new();
        for ty in values {
            let name = self.name("m");
            names.push(name.clone());
            vars.push(looked_at(name, ty.clone()));
        }
        (format!("{variant}({})", names.join(", ")), vars)
    }

    /// A variable of this type, or a part of one. `guards` gets what it needs.
    fn place(&mut self, ty: &Ty, change: bool) -> Option<String> {
        let mut found: Vec<(String, Vec<String>)> = Vec::new();
        for var in self.vars.clone() {
            if !var.gone && (var.is_var || !change) {
                self.places(&var.name, &var.ty, ty, Vec::new(), 3, &mut found);
            }
        }
        if found.is_empty() {
            return None;
        }
        let (place, guards) = self.random.pick(&found);
        // Now and then it is not there.
        if !self.random.percent(3) {
            self.guards.extend(guards);
        }
        Some(place)
    }

    fn places(
        &mut self,
        path: &str,
        ty: &Ty,
        wanted: &Ty,
        guards: Vec<String>,
        depth: usize,
        found: &mut Vec<(String, Vec<String>)>,
    ) {
        if ty == wanted {
            found.push((path.to_string(), guards.clone()));
        }
        if depth == 0 {
            return;
        }
        match ty {
            Ty::Struct(id) => {
                for (i, field) in self.structs[*id].clone().iter().enumerate() {
                    let path = format!("{path}.f{i}");
                    self.places(&path, field, wanted, guards.clone(), depth - 1, found);
                }
            }
            Ty::List(item) => {
                let at = self.random.below(3);
                let mut guards = guards;
                guards.push(format!("{path}.len() > {at}"));
                let path = format!("{path}[{at}]");
                self.places(&path, item, wanted, guards, depth - 1, found);
            }
            Ty::Map(key, item) => {
                let key = self.key(key);
                let mut guards = guards;
                guards.push(format!("{path}.has({key})"));
                let path = format!("{path}[{key}]");
                self.places(&path, item, wanted, guards, depth - 1, found);
            }
            _ => {}
        }
    }

    /// Entries for a map, with a different key each.
    fn entries(
        &mut self,
        key: &Ty,
        count: usize,
        mut value: impl FnMut(&mut Self) -> String,
    ) -> String {
        let mut keys: Vec<String> = Vec::new();
        for _ in 0..count {
            let key = self.key(key);
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let entries = keys
            .into_iter()
            .map(|key| format!("{key}: {}", value(self)));
        let entries: Vec<String> = entries.collect();
        match entries.is_empty() {
            true => "[:]".to_string(),
            false => format!("[{}]", entries.join(", ")),
        }
    }

    /// An expression for a value that belongs to nobody else.
    fn value(&mut self, ty: &Ty, depth: usize) -> String {
        if self.random.percent(45)
            && let Some(value) = self.existing(ty)
        {
            return value;
        }
        if depth == 0 {
            return self.simple(ty);
        }
        if self.random.percent(12)
            && let Some(call) = self.call(ty, depth - 1)
        {
            return call;
        }
        if self.random.percent(6)
            && let Some(value) = self.match_value(ty, depth - 1)
        {
            return value;
        }
        let less = depth - 1;
        if self.random.percent(8) {
            return self.taken(ty, less);
        }
        if self.random.percent(6) {
            return self.choice(ty, less);
        }
        match ty {
            Ty::Int => self.int(less),
            Ty::Float => self.float(less),
            Ty::Decimal => self.decimal(less),
            Ty::Bool => self.bool(less),
            Ty::Text => self.text(less),
            Ty::Vector(_) => self.vector(less),
            Ty::Struct(id) => {
                let fields = self.structs[*id].clone();
                let fields: Vec<String> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, ty)| format!("f{i}: {}", self.value(ty, less)))
                    .collect();
                format!("S{id} {{ {} }}", fields.join(", "))
            }
            Ty::Enum(id) => {
                let variant = self.random.below(self.enums[*id].len());
                let values = self.enums[*id][variant].clone();
                let values: Vec<String> = values.iter().map(|ty| self.value(ty, less)).collect();
                match values.is_empty() {
                    true => format!("E{id}.V{variant}"),
                    false => format!("E{id}.V{variant}({})", values.join(", ")),
                }
            }
            Ty::List(item) if **item == Ty::Text && self.random.percent(40) => {
                let text = self.operand(&Ty::Text, less);
                match self.random.percent(30) {
                    true => format!("{text}.chars()"),
                    false => format!("{text}.split({})", self.pattern_text()),
                }
            }
            Ty::Map(key, item) => {
                let count = self.random.below(4);
                self.entries(key, count, |writer| writer.value(item, less))
            }
            Ty::List(item) if self.random.percent(20) => {
                let other = self.ty(0);
                let key = self.key_ty();
                let (map, method) = match self.random.percent(50) && **item == key {
                    true => (Ty::Map(item.clone(), Box::new(other)), "keys"),
                    false => (Ty::Map(Box::new(key), item.clone()), "values"),
                };
                match self.place(&map, false) {
                    Some(place) => format!("{place}.{method}()"),
                    None => typed(&map, &self.value(&map, less)) + "." + method + "()",
                }
            }
            Ty::List(_) if self.random.percent(20) => {
                let end = self.random.below(4);
                let start = self.random.below(end + 1);
                match self.place(ty, false) {
                    // Without this, too many programs would stop here.
                    Some(place) if !self.random.percent(5) => {
                        let some = format!("{place}.slice({start}, {end})");
                        let rest = format!("{place}.slice({place}.len(), {place}.len())");
                        format!("if {place}.len() >= {end} {{ {some} }} else {{ {rest} }}")
                    }
                    Some(place) => format!("{place}.slice({start}, {end})"),
                    None => {
                        let all = typed(ty, &self.value(ty, less));
                        format!("{all}.slice(0, 0)")
                    }
                }
            }
            Ty::List(item) => {
                let count = self.random.below(4);
                let items: Vec<String> = (0..count).map(|_| self.value(item, less)).collect();
                format!("[{}]", items.join(", "))
            }
            Ty::Option(item) => {
                let key = self.key_ty();
                let map = Ty::Map(Box::new(key.clone()), item.clone());
                let changes = self.random.percent(50);
                if self.random.percent(30)
                    && let Some(place) = self.place(&map, changes)
                {
                    let found = format!("{place}.get({})", self.key(&key));
                    return match self.moves(item) {
                        true => format!("copy({found})"),
                        false => found,
                    };
                }
                let list = Ty::List(item.clone());
                if self.random.percent(40)
                    && let Some(place) = self.place(&list, false)
                {
                    let at = self.random.below(4);
                    let found = format!("{place}.get({at})");
                    return match self.moves(item) {
                        true => format!("copy({found})"),
                        false => found,
                    };
                }
                if self.random.percent(40) && matches!(**item, Ty::Int | Ty::Float | Ty::Decimal) {
                    let text = self.operand(&Ty::Text, less);
                    let find = self.random.percent(50);
                    return match **item {
                        Ty::Float => format!("{text}.parse_float()"),
                        Ty::Decimal => format!("{text}.parse_decimal()"),
                        _ if find => format!("{text}.find({})", self.value(&Ty::Text, 0)),
                        _ => format!("{text}.parse_int()"),
                    };
                }
                match self.random.percent(30) {
                    true => "None".to_string(),
                    false => format!("Some({})", self.value(item, less)),
                }
            }
        }
    }

    /// A value that nothing else holds, not even a variable.
    fn fresh(&mut self, ty: &Ty) -> Option<String> {
        let place = self.place(ty, false);
        match place {
            Some(place) if self.moves(ty) && self.random.percent(50) => {
                Some(format!("copy({place})"))
            }
            _ => {
                self.guards.clear();
                let value = self.simple(ty);
                Some(typed(ty, &value))
            }
        }
    }

    /// A value out of something larger, which is then left or freed.
    fn taken(&mut self, ty: &Ty, depth: usize) -> String {
        let list = Ty::List(Box::new(ty.clone()));
        let option = Ty::Option(Box::new(ty.clone()));
        match self.random.below(4) {
            0 => {
                if let Some(place) = self.place(&list, true) {
                    self.guards.push(format!("{place}.len() > 0"));
                    return format!("{place}.remove(0)");
                }
            }
            1 if matches!(self.ret, Ty::Option(_)) && !self.in_main() => {
                let value = self.value(&option, depth);
                return format!("{}?", typed(&option, &value));
            }
            2 => {
                let value = self.value(&option, depth);
                let other = self.simple(ty);
                let value = typed(&option, &value);
                return format!("match {value} {{ Some(y) => y, None => {other} }}");
            }
            _ => {
                let item = self.value(ty, depth);
                let other = self.simple(ty);
                return format!("last([{other}, {item}], {other})");
            }
        }
        self.simple(ty)
    }

    /// `main` gives nothing back, which is a type here that nothing else has.
    fn in_main(&self) -> bool {
        matches!(&self.ret, Ty::Option(inner) if matches!(**inner, Ty::Option(_)))
    }

    /// Something that is already there, copied or moved.
    fn existing(&mut self, ty: &Ty) -> Option<String> {
        if self.moves(ty) && self.random.percent(35) {
            let loops = self.loops;
            let can_move = |var: &Var| var.owned && !var.gone && var.loops == loops;
            let whole = |var: &Var| can_move(var) && var.ty == *ty;
            if let Some(at) = self.vars.iter().rposition(whole) {
                self.vars[at].gone = true;
                if let Some(whole) = self.vars[at].part_of.clone() {
                    let whole = self.vars.iter_mut().rfind(|var| var.name == whole);
                    whole.unwrap().gone = true;
                }
                return Some(self.vars[at].name.clone());
            }
            // Or a field, and then the others can still be used.
            for at in (0..self.vars.len()).rev() {
                let var = self.vars[at].clone();
                let Ty::Struct(id) = var.ty else {
                    continue;
                };
                let fields = self.structs[id].clone();
                let field = fields.iter().position(|field| field == ty);
                if let Some(field) = field.filter(|_| can_move(&var) && var.part_of.is_none()) {
                    self.vars[at].gone = true;
                    for (i, ty) in fields.into_iter().enumerate().filter(|(i, _)| *i != field) {
                        self.vars.push(Var {
                            name: format!("{}.f{i}", var.name),
                            ty,
                            ..var.clone()
                        });
                    }
                    return Some(format!("{}.f{field}", var.name));
                }
            }
        }
        let place = self.place(ty, false)?;
        Some(match self.moves(ty) {
            true => format!("copy({place})"),
            false => place,
        })
    }

    fn call(&mut self, ty: &Ty, depth: usize) -> Option<String> {
        if self.random.percent(15) {
            let value = self.value(ty, depth);
            return Some(format!("same({value})"));
        }
        if self.random.percent(15) {
            let place = self.place(ty, true)?;
            let value = self.value(ty, depth);
            return Some(format!("swap(mut {place}, {value})"));
        }
        let fits = self.funcs.iter().enumerate().filter(|(_, f)| f.ret == *ty);
        let fits: Vec<usize> = fits.map(|(id, _)| id).collect();
        if fits.is_empty() {
            return None;
        }
        let id = self.random.pick(&fits);
        self.call_to(id, depth)
    }

    fn call_to(&mut self, id: usize, depth: usize) -> Option<String> {
        let mut args = Vec::new();
        for i in 0..self.funcs[id].params.len() {
            let (mode, ty) = self.funcs[id].params[i].clone();
            args.push(match mode {
                Mode::Mut => format!("mut {}", self.place(&ty, true)?),
                _ => self.value(&ty, depth),
            });
        }
        Some(format!("g{id}({})", args.join(", ")))
    }

    fn match_value(&mut self, ty: &Ty, depth: usize) -> Option<String> {
        let id = self.random.below(self.enums.len());
        let place = self.place(&Ty::Enum(id), false)?;
        let before = std::mem::take(&mut self.guards);
        let mut arms = Vec::new();
        for (variant, values) in self.enums[id].clone().iter().enumerate() {
            let (pattern, vars) = self.pattern(&format!("V{variant}"), values);
            let outer = self.vars.len();
            self.vars.extend(vars);
            let mut value = self.value(ty, depth);
            // A guard cannot be here, as it would be about names in the pattern.
            if !self.guards.is_empty() {
                self.guards.clear();
                value = self.simple(ty);
            }
            self.vars.truncate(outer);
            arms.push(format!("{pattern} => {value}"));
        }
        self.guards = before;
        Some(format!("match {place} {{ {} }}", arms.join(", ")))
    }

    /// A String to look for, which must not be empty. Now and then it is.
    fn pattern_text(&mut self) -> String {
        let all = ["a", "e", "tea", "日", "ß", ", ", "1", " ", "e t"];
        match self.random.percent(2) {
            true => "\"\"".to_string(),
            false => format!("\"{}\"", self.random.pick(&all)),
        }
    }

    fn int(&mut self, depth: usize) -> String {
        match self.random.below(13) {
            0 | 1 => self.simple(&Ty::Int),
            12 => format!("{}.len()", self.operand(&Ty::Text, depth)),
            2 => {
                let item = self.ty(1);
                let list = match self.random.percent(40) {
                    true => self.map(1),
                    false => Ty::List(Box::new(item)),
                };
                match self.place(&list, false) {
                    Some(place) => format!("{place}.len()"),
                    None => "0".to_string(),
                }
            }
            3 => {
                // Some do not fit, but most do.
                let value = self.value(&Ty::Float, depth);
                format!("to_int({value} * 0.001)")
            }
            4 => format!("-{}", self.operand(&Ty::Int, depth)),
            5 | 6 => {
                let (a, b) = self.pair(&Ty::Int, depth);
                let sign = self.random.pick(&["/", "%"]);
                match self.random.percent(4) {
                    true => format!("({a} {sign} {b})"),
                    false => format!("({a} {sign} ({b} % 7 + 10))"),
                }
            }
            _ => {
                let (a, b) = self.pair(&Ty::Int, depth);
                let sign = self.random.pick(&["+", "-", "*"]);
                format!("({a} % 1000 {sign} {b} % 1000)")
            }
        }
    }

    /// A value in parentheses if it is not a simple one.
    fn operand(&mut self, ty: &Ty, depth: usize) -> String {
        format!("({})", self.value(ty, depth))
    }

    fn pair(&mut self, ty: &Ty, depth: usize) -> (String, String) {
        (self.operand(ty, depth), self.operand(ty, depth))
    }

    fn float(&mut self, depth: usize) -> String {
        match self.random.below(13) {
            0 => self.simple(&Ty::Float),
            1 => format!("to_float({})", self.value(&Ty::Int, depth)),
            2 => format!("-{}", self.operand(&Ty::Float, depth)),
            3 | 4 => {
                let all = [
                    "abs", "floor", "ceil", "round", "sqrt", "exp", "ln", "sin", "cos", "tan",
                    "asin", "acos", "atan",
                ];
                let method = self.random.pick(&all);
                format!("{}.{method}()", self.operand(&Ty::Float, depth))
            }
            5 => {
                let (a, b) = self.pair(&Ty::Float, depth);
                let method = self.random.pick(&["min", "max", "pow", "atan2"]);
                format!("{a}.{method}{b}")
            }
            6 | 7 => {
                let (a, b) = self.pair(&Ty::Vector(self.size), depth);
                match self.random.below(6) {
                    0 => format!("{a}.length()"),
                    1 => format!("{a}.distance_to{b}"),
                    2 => format!("{a}.dot{b}"),
                    3 if self.size == 2 => format!("{a}.angle()"),
                    3 | 4 if self.size < 4 => format!("{a}.angle_to{b}"),
                    3 | 4 => format!("{a}.w"),
                    _ => format!("{a}.x"),
                }
            }
            _ => {
                let (a, b) = self.pair(&Ty::Float, depth);
                let sign = self.random.pick(&["+", "-", "*", "/", "%"]);
                format!("({a} {sign} {b})")
            }
        }
    }

    fn vector(&mut self, depth: usize) -> String {
        let ty = Ty::Vector(self.size);
        match self.random.below(12) {
            0 => self.simple(&ty),
            1 => {
                let values: Vec<String> = (0..self.size)
                    .map(|_| self.value(&Ty::Float, depth))
                    .collect();
                format!("Vector{}.new({})", self.size, values.join(", "))
            }
            2 => format!("-{}", self.operand(&ty, depth)),
            3..6 => {
                let (vector, by) = (self.operand(&ty, depth), self.operand(&Ty::Float, depth));
                match self.random.below(3) {
                    0 => format!("({by} * {vector})"),
                    1 => format!("({vector} / {by})"),
                    _ => format!("({vector} * {by})"),
                }
            }
            6 => format!("{}.normalized()", self.operand(&ty, depth)),
            7 => {
                let (a, b) = self.pair(&ty, depth);
                let by = self.operand(&Ty::Float, depth);
                match self.size {
                    2 => format!("{a}.rotated{by}"),
                    3 if self.random.percent(50) => format!("{a}.cross{b}"),
                    3 => format!("{a}.rotated({b}, {by})"),
                    _ => format!("{a}.lerp({b}, {by})"),
                }
            }
            _ => {
                let (a, b) = self.pair(&ty, depth);
                let sign = self.random.pick(&["+", "-", "*", "/"]);
                format!("({a} {sign} {b})")
            }
        }
    }

    fn decimal(&mut self, depth: usize) -> String {
        match self.random.below(8) {
            0 => self.simple(&Ty::Decimal),
            1 => format!("to_decimal({})", self.value(&Ty::Int, depth)),
            2 => format!("-{}", self.operand(&Ty::Decimal, depth)),
            3 => {
                let value = self.operand(&Ty::Decimal, depth);
                let method = self.random.pick(&["round", "round_even", "round_down"]);
                // A few have too many digits for that.
                format!("({value} % 1000d).{method}({})", self.random.below(32))
            }
            4 => {
                let (a, b) = self.pair(&Ty::Decimal, depth);
                let sign = self.random.pick(&["/", "%"]);
                match self.random.percent(4) {
                    true => format!("({a} {sign} {b})"),
                    false => format!("({a} {sign} ({b} % 7d + 10d))"),
                }
            }
            _ => {
                let (a, b) = self.pair(&Ty::Decimal, depth);
                let sign = self.random.pick(&["+", "-", "*"]);
                format!("({a} % 1000d {sign} {b} % 1000d)")
            }
        }
    }

    fn bool(&mut self, depth: usize) -> String {
        match self.random.below(11) {
            0 => self.simple(&Ty::Bool),
            10 => {
                let item = match self.random.percent(30) {
                    true => self.small_ty(),
                    false => self
                        .random
                        .pick(&[Ty::Int, Ty::Text, Ty::Bool, Ty::Decimal]),
                };
                let (list, value) = (Ty::List(Box::new(item.clone())), self.value(&item, 0));
                match self.place(&list, false) {
                    Some(place) => format!("{place}.contains({value})"),
                    None => format!("{}.contains({value})", typed(&list, &self.value(&list, 0))),
                }
            }
            9 => {
                let map = self.map(1);
                let Ty::Map(key, _) = &map else {
                    unreachable!("made above");
                };
                let key = self.key(key);
                match self.place(&map, false) {
                    Some(place) => format!("{place}.has({key})"),
                    None => format!("{}.has({key})", typed(&map, &self.simple(&map))),
                }
            }
            8 => {
                let (text, part) = (self.operand(&Ty::Text, depth), self.value(&Ty::Text, 0));
                let method = self.random.pick(&["contains", "starts_with", "ends_with"]);
                format!("{text}.{method}({part})")
            }
            1 => format!("!{}", self.operand(&Ty::Bool, depth)),
            2 | 3 => {
                let (a, b) = self.pair(&Ty::Bool, depth);
                let sign = self.random.pick(&["&&", "||", "==", "!="]);
                format!("({a} {sign} {b})")
            }
            _ if !self.plain.is_empty() && self.random.percent(25) => {
                let ty = Ty::Struct(self.random.pick(&self.plain));
                let (a, b) = self.pair(&ty, depth);
                let sign = self.random.pick(&["==", "!="]);
                format!("({a} {sign} {b})")
            }
            _ => {
                let ty = self
                    .random
                    .pick(&[Ty::Int, Ty::Int, Ty::Float, Ty::Decimal, Ty::Text]);
                let (a, b) = self.pair(&ty, depth);
                let sign = self.random.pick(&["<", "<=", ">", ">=", "==", "!="]);
                format!("({a} {sign} {b})")
            }
        }
    }

    fn text(&mut self, depth: usize) -> String {
        match self.random.below(8) {
            0 => self.simple(&Ty::Text),
            4 => {
                let text = self.operand(&Ty::Text, depth);
                let method = self.random.pick(&["trim", "to_upper", "to_lower"]);
                format!("{text}.{method}()")
            }
            5 => {
                let text = self.operand(&Ty::Text, depth);
                let (from, to) = (self.pattern_text(), self.value(&Ty::Text, 0));
                format!("{text}.replace({from}, {to})")
            }
            6 => {
                let texts = self.operand(&Ty::List(Box::new(Ty::Text)), depth);
                let texts = typed(&Ty::List(Box::new(Ty::Text)), &texts);
                format!("{texts}.join({})", self.value(&Ty::Text, 0))
            }
            7 => {
                let Some(place) = self.place(&Ty::Text, false) else {
                    return self.simple(&Ty::Text);
                };
                let (from, to) = (self.random.below(3), 2 + self.random.below(4));
                if !self.random.percent(3) {
                    self.guards.push(format!("{place}.len() >= {to}"));
                }
                format!("{place}.slice({from}, {to})")
            }
            1 => {
                let (a, b) = self.pair(&Ty::Text, depth);
                format!("({a} + {b})")
            }
            _ => {
                // A String inside of one could need quotes, so it is only of the others.
                let ty = self.random.pick(&[
                    Ty::Int,
                    Ty::Float,
                    Ty::Decimal,
                    Ty::Bool,
                    Ty::Vector(self.size),
                ]);
                let value = self.simple(&ty);
                match self.place(&Ty::Text, false) {
                    Some(place) => format!("\"${{{place}}}-${{{value}}}\""),
                    None => format!("\"<${{{value}}}>\""),
                }
            }
        }
    }

    fn simple(&mut self, ty: &Ty) -> String {
        match ty {
            Ty::Int if self.random.percent(2) => "9223372036854775807".to_string(),
            Ty::Int if self.random.percent(2) => "(-9223372036854775807 - 1)".to_string(),
            Ty::Int => self.random.below(12).to_string(),
            Ty::Float => {
                let all = ["0.0", "1.0", "0.1", "2.5", "1000000.0", "3.0e-7", "1.0e300"];
                self.random.pick(&all).to_string()
            }
            Ty::Decimal => {
                let all = ["0d", "1d", "1.0d", "1.00d", "0.1d", "19.99d", "(-2.5d)"];
                match self.random.percent(4) {
                    true => "9_999_999_999_999_999_999_999_999_999_999_999d".to_string(),
                    false => self.random.pick(&all).to_string(),
                }
            }
            Ty::Bool => self.random.pick(&["true", "false"]).to_string(),
            Ty::Vector(size) => {
                let values: Vec<String> = (0..*size).map(|_| self.simple(&Ty::Float)).collect();
                format!("Vector{size}.new({})", values.join(", "))
            }
            // Many are made while the program runs, as those in the source are never freed.
            Ty::Text => {
                let made = ["", "${1 + 1}", " and ${0.5}"][self.random.below(3)];
                format!("\"{}{made}\"", self.random.pick(&TEXTS))
            }
            Ty::Struct(id) => {
                let fields = self.structs[*id].clone();
                let fields: Vec<String> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, ty)| format!("f{i}: {}", self.simple(ty)))
                    .collect();
                format!("S{id} {{ {} }}", fields.join(", "))
            }
            Ty::Enum(id) => {
                let values = self.enums[*id][0].clone();
                let values: Vec<String> = values.iter().map(|ty| self.simple(ty)).collect();
                match values.is_empty() {
                    true => format!("E{id}.V0"),
                    false => format!("E{id}.V0({})", values.join(", ")),
                }
            }
            Ty::Map(key, item) => {
                let count = self.random.below(3);
                self.entries(key, count, |writer| writer.simple(item))
            }
            Ty::List(item) => {
                let count = [0, 0, 1, 2][self.random.below(4)];
                let items: Vec<String> = (0..count).map(|_| self.simple(item)).collect();
                format!("[{}]", items.join(", "))
            }
            Ty::Option(_) if self.random.percent(40) => "None".to_string(),
            Ty::Option(item) => format!("Some({})", self.simple(item)),
        }
    }

    /// The text form of a value.
    fn form(&self, ty: &Ty, value: &str) -> String {
        match ty {
            Ty::Int | Ty::Float | Ty::Decimal | Ty::Bool | Ty::Text => value.to_string(),
            Ty::Vector(_) => format!("to_string({value})"),
            _ => format!("show_{}({value})", ident(ty)),
        }
    }

    /// Functions for the text forms of all types.
    fn forms(&mut self) {
        let mut wanted: Vec<Ty> = Vec::new();
        for (id, _) in self.structs.iter().enumerate() {
            wanted.push(Ty::Struct(id));
        }
        for (id, _) in self.enums.iter().enumerate() {
            wanted.push(Ty::Enum(id));
        }
        let structs = wanted.iter().filter(|ty| self.is_key(ty)).cloned();
        let keys: Vec<Ty> = [Ty::Int, Ty::Bool, Ty::Text]
            .into_iter()
            .chain(structs)
            .collect();
        let mut all = all_types(&wanted, &keys, 3);
        let words = self.out.split(|c: char| !c.is_alphanumeric() && c != '_');
        let called: HashSet<String> = words.map(str::to_string).collect();
        for ty in &all {
            let (name, ty) = (ident(ty), show(ty));
            if called.contains(&format!("typed_{name}")) {
                self.line(&format!(
                    "fn typed_{name}(x: take {ty}) -> {ty} {{ return x }}"
                ));
            }
        }
        // Whatever was called, and what that leads to.
        all.retain(|ty| called.contains(&format!("show_{}", ident(ty))));
        let mut done: Vec<Ty> = Vec::new();
        while let Some(ty) = all.pop() {
            if done.contains(&ty) {
                continue;
            }
            done.push(ty.clone());
            let head = format!("fn show_{}(x: {}) -> String {{", ident(&ty), show(&ty));
            self.line(&head);
            match &ty {
                Ty::Struct(id) => {
                    let mut text = "    return \"{".to_string();
                    for (i, field) in self.structs[*id].clone().iter().enumerate() {
                        text += &format!(" ${{{}}}", self.form(field, &format!("x.f{i}")));
                        all.push(field.clone());
                    }
                    self.line(&(text + " }\""));
                }
                Ty::Enum(id) => {
                    self.line("    return match x {");
                    for (variant, values) in self.enums[*id].clone().iter().enumerate() {
                        let mut names = Vec::new();
                        let mut text = format!("V{variant}");
                        for (i, value) in values.iter().enumerate() {
                            names.push(format!("a{i}"));
                            text += &format!(" ${{{}}}", self.form(value, &format!("a{i}")));
                            all.push(value.clone());
                        }
                        let names = match names.is_empty() {
                            true => String::new(),
                            false => format!("({})", names.join(", ")),
                        };
                        self.line(&format!("        V{variant}{names} => \"{text}\""));
                    }
                    self.line("    }");
                }
                Ty::List(item) => {
                    let form = self.form(item, "y");
                    self.line("    var text = \"[\"");
                    self.line(&format!(
                        "    for y in x {{ text = \"${{text}}${{{form}}},\" }}"
                    ));
                    self.line("    return text + \"]\"");
                    all.push((**item).clone());
                }
                Ty::Map(key, item) => {
                    let (key_form, form) = (self.form(key, "k"), self.form(item, "y"));
                    self.line("    var text = \"[\"");
                    self.line(&format!(
                        "    for k, y in x {{ text = \"${{text}}${{{key_form}}}: ${{{form}}},\" }}"
                    ));
                    all.push((**key).clone());
                    self.line("    return text + \"]\"");
                    all.push((**item).clone());
                }
                Ty::Option(item) => {
                    let form = self.form(item, "y");
                    let arms = format!("Some(y) => \"some ${{{form}}}\", None => \"none\"");
                    self.line(&format!("    return match x {{ {arms} }}"));
                    all.push((**item).clone());
                }
                _ => {}
            }
            if matches!(
                ty,
                Ty::Int | Ty::Float | Ty::Decimal | Ty::Bool | Ty::Text | Ty::Vector(_)
            ) {
                self.line("    return \"\"");
            }
            self.line("}");
        }
    }
}

/// These types, and lists and options of them, nested this deep.
fn all_types(wanted: &[Ty], keys: &[Ty], depth: usize) -> Vec<Ty> {
    let mut all = vec![Ty::Int, Ty::Float, Ty::Decimal, Ty::Bool, Ty::Text];
    all.extend((2..=4).map(Ty::Vector));
    all.extend(wanted.iter().cloned());
    let mut last = all.clone();
    for _ in 0..depth {
        let lists = last.iter().map(|ty| Ty::List(Box::new(ty.clone())));
        let options = last.iter().map(|ty| Ty::Option(Box::new(ty.clone())));
        let maps = last.iter().flat_map(|ty| {
            keys.iter()
                .map(|key| Ty::Map(Box::new(key.clone()), Box::new(ty.clone())))
        });
        let next: Vec<Ty> = lists.chain(options).chain(maps).collect();
        all.extend(next.iter().cloned());
        last = next;
    }
    all
}

/// A variable that only names something elsewhere.
fn looked_at(name: String, ty: Ty) -> Var {
    Var {
        name,
        ty,
        is_var: false,
        owned: false,
        loops: 0,
        gone: false,
        part_of: None,
    }
}

fn show(ty: &Ty) -> String {
    match ty {
        Ty::Int => "Int".to_string(),
        Ty::Float => "Float".to_string(),
        Ty::Decimal => "Decimal".to_string(),
        Ty::Bool => "Bool".to_string(),
        Ty::Text => "String".to_string(),
        Ty::Vector(size) => format!("Vector{size}"),
        Ty::Struct(id) => format!("S{id}"),
        Ty::Enum(id) => format!("E{id}"),
        Ty::List(item) => format!("List<{}>", show(item)),
        Ty::Option(item) => format!("Option<{}>", show(item)),
        Ty::Map(key, item) => format!("Map<{}, {}>", show(key), show(item)),
    }
}

/// The same value, where its type cannot be seen otherwise, as in `for x in []`.
fn typed(ty: &Ty, value: &str) -> String {
    format!("typed_{}({value})", ident(ty))
}

/// The same as a part of a name.
fn ident(ty: &Ty) -> String {
    match ty {
        Ty::List(item) => format!("list_{}", ident(item)),
        Ty::Option(item) => format!("option_{}", ident(item)),
        Ty::Map(key, item) => format!("map_{}_{}", ident(key), ident(item)),
        _ => show(ty).to_lowercase(),
    }
}
