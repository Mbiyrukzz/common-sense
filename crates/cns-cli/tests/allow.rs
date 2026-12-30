//! Checks that packages have only the effects that `common.toml` allows them.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cns_bytecode::Effect;
use cns_sema::allow::{Allowed, Line};
use cns_syntax::{Package, STD};

use common::{Compiled, JOBS, REPORT, Random, SHOP, cns, compile, finished, folder, follow, needs};

/// A type in the code of a package.
#[derive(Clone, Debug)]
enum Ty {
    /// A type parameter, by its position. In the trait it is the type itself.
    Param(usize),
    /// A struct, and what it holds if it has a type parameter.
    Struct(usize, Option<Box<Ty>>),
}

/// The methods of the trait `Job`. The second one has a body in the trait, which
/// types can replace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Method {
    Run,
    Again,
}

/// A line in the body of a function.
#[derive(Clone, Debug)]
enum Op {
    /// Uses files, the network or a database.
    Use(Effect),
    /// Calls a function with values of these types.
    Call(usize, Vec<Ty>),
    /// Hands the function to one of the last package, which calls it with these values. That package needs nothing
    /// for this.
    Hand(usize, Vec<Ty>),
    Method(Ty, Method),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// `again` in the trait.
    Trait,
    Struct(usize, Method),
    Func(usize),
}

struct Body {
    package: usize,
    place: Place,
    ops: Vec<Op>,
}

/// Packages that use files and the network here and there. The first one is the project, and the
/// last one has the trait that all of them use.
struct Packages {
    /// For each package, the ones that it lists, and what it allows them.
    lines: Vec<BTreeMap<usize, Vec<Effect>>>,
    /// The package of each struct, and whether it has a type parameter.
    structs: Vec<(usize, bool)>,
    /// The package of each function, and how many type parameters it has.
    funcs: Vec<(usize, usize)>,
    /// In the order in which they are in the source.
    bodies: Vec<Body>,
}

impl Packages {
    fn random(random: &mut Random) -> Packages {
        let count = 2 + random.below(6);
        let mut lines = vec![BTreeMap::new(); count];
        for (package, lines) in lines.iter_mut().enumerate() {
            for other in package + 1..count {
                if other + 1 == count || random.percent(40) {
                    let mut allow = Effect::ALL.to_vec();
                    allow.retain(|_| random.percent(60));
                    lines.insert(other, allow);
                }
            }
        }
        let structs = (0..2 + random.below(5)).map(|_| (random.below(count), random.percent(35)));
        let structs = structs.collect();
        let funcs = (0..3 + random.below(7)).map(|_| (random.below(count), random.below(3)));
        let mut funcs: Vec<(usize, usize)> = funcs.collect();
        funcs[0] = (0, 0);
        let mut packages = Packages {
            lines,
            structs,
            funcs,
            bodies: Vec::new(),
        };
        packages.write_bodies(random);
        packages
    }

    fn write_bodies(&mut self, random: &mut Random) {
        let mut ops = Vec::new();
        if random.percent(15) {
            ops.push(Op::Use(random.pick(&Effect::ALL)));
        }
        if random.percent(70) {
            ops.push(Op::Method(Ty::Param(0), Method::Run));
        }
        let mut add = |package, place, ops| {
            self.bodies.push(Body {
                package,
                place,
                ops,
            });
        };
        add(self.lines.len() - 1, Place::Trait, ops);
        let this = &*self;
        let mut all = Vec::new();
        for (i, &(package, is_generic)) in this.structs.iter().enumerate() {
            for method in [Method::Run, Method::Again] {
                if method == Method::Again && random.percent(70) {
                    continue;
                }
                let ops = this.struct_ops(package, is_generic, random);
                all.push((package, Place::Struct(i, method), ops));
            }
        }
        for (i, &(package, params)) in this.funcs.iter().enumerate() {
            let ops = this.func_ops(i, package, params, random);
            all.push((package, Place::Func(i), ops));
        }
        for (package, place, ops) in all {
            self.bodies.push(Body {
                package,
                place,
                ops,
            });
        }
    }

    /// Structs call functions only with types that are complete. Otherwise some
    /// programs would need endlessly many types.
    fn struct_ops(&self, package: usize, is_generic: bool, random: &mut Random) -> Vec<Op> {
        let mut ops = Vec::new();
        if random.percent(35) {
            ops.push(Op::Use(random.pick(&Effect::ALL)));
        }
        let plain = |random: &mut Random| {
            let known = 0..self.structs.len();
            let known = known.filter(|&s| !self.structs[s].1 && self.can_make(package, s));
            let known: Vec<usize> = known.collect();
            (!known.is_empty()).then(|| Ty::Struct(random.pick(&known), None))
        };
        if is_generic && random.percent(80) {
            ops.push(Op::Method(Ty::Param(0), random.pick(&METHODS)));
        }
        if random.percent(20)
            && let Some(ty) = plain(random)
        {
            ops.push(Op::Method(ty, random.pick(&METHODS)));
        }
        if random.percent(20) {
            let func = random.below(self.funcs.len());
            let types: Option<Vec<Ty>> = (0..self.funcs[func].1).map(|_| plain(random)).collect();
            if func > 0
                && self.can_use(package, self.funcs[func].0)
                && let Some(types) = types
            {
                ops.push(Op::Call(func, types));
            }
        }
        ops
    }

    fn func_ops(&self, func: usize, package: usize, params: usize, random: &mut Random) -> Vec<Op> {
        let mut ops = Vec::new();
        if random.percent(25) {
            ops.push(Op::Use(random.pick(&Effect::ALL)));
        }
        let more = if func == 0 { 2 } else { 0 };
        for _ in 0..more + random.below(4) {
            let next = func + 1 + random.below(self.funcs.len());
            if random.percent(60) && next < self.funcs.len() {
                if self.can_use(package, self.funcs[next].0) {
                    let count = self.funcs[next].1;
                    let types = (0..count).map(|_| self.ty(package, params, 0, random));
                    if let Some(types) = types.collect() {
                        ops.push(match random.percent(30) {
                            true => Op::Hand(next, types),
                            false => Op::Call(next, types),
                        });
                    }
                }
            } else if let Some(ty) = self.ty(package, params, 0, random) {
                ops.push(Op::Method(ty, random.pick(&METHODS)));
            }
        }
        ops
    }

    fn can_use(&self, package: usize, other: usize) -> bool {
        package == other || self.lines[package].contains_key(&other)
    }

    /// The listed package that makes values of a struct for one that does not list
    /// the package of the struct.
    fn maker(&self, package: usize, of: usize) -> Option<usize> {
        let mut listed = self.lines[package].keys().copied();
        listed.find(|&other| self.lines[other].contains_key(&self.structs[of].0))
    }

    fn can_make(&self, package: usize, of: usize) -> bool {
        self.can_use(package, self.structs[of].0) || self.maker(package, of).is_some()
    }

    fn ty(&self, package: usize, params: usize, depth: usize, random: &mut Random) -> Option<Ty> {
        if params > 0 && random.percent(45) {
            return Some(Ty::Param(random.below(params)));
        }
        let known = (0..self.structs.len()).filter(|&s| self.can_make(package, s));
        let known: Vec<usize> = known.filter(|&s| depth < 2 || !self.structs[s].1).collect();
        if known.is_empty() {
            return None;
        }
        let of = random.pick(&known);
        let inner = match self.structs[of].1 {
            true => Some(Box::new(self.ty(package, params, depth + 1, random)?)),
            false => None,
        };
        Some(Ty::Struct(of, inner))
    }

    /// How a package calls something that is in another one.
    fn at(package: usize, other: usize, name: &str) -> String {
        match package == other {
            true => name.to_string(),
            false => format!("p{other}.{name}"),
        }
    }

    fn value(&self, package: usize, ty: &Ty, params: &[&str]) -> String {
        match ty {
            Ty::Param(i) => format!("copy({})", params[*i]),
            Ty::Struct(of, inner) => {
                let inner = inner.as_ref().map(|ty| self.value(package, ty, params));
                let home = self.structs[*of].0;
                if self.can_use(package, home) {
                    let name = Self::at(package, home, &format!("S{of}"));
                    return match inner {
                        Some(inner) => format!("{name} {{ inner: {inner} }}"),
                        None => format!("{name} {{ n: 1 }}"),
                    };
                }
                let maker = self.maker(package, *of).unwrap();
                format!("p{maker}.make{of}({})", inner.unwrap_or_default())
            }
        }
    }

    /// A body, where each line that does something ends with its number.
    fn body(&self, body: usize, params: &[&str]) -> String {
        let Body { package, ops, .. } = &self.bodies[body];
        let mut text = "{\n".to_string();
        for (i, op) in ops.iter().enumerate() {
            text += &match op {
                Op::Use(Effect::Files) => "let _ = File.remove(\"x\")".to_string(),
                Op::Use(Effect::Network) => "let _ = http.get(\"x\")".to_string(),
                Op::Use(Effect::Databases) => "let _ = sql.memory([])".to_string(),
                Op::Use(Effect::Environment) => "let _ = Env.get(\"x\")".to_string(),
                Op::Use(Effect::Input | Effect::Processor | Effect::Device) => {
                    unreachable!("every package can do this")
                }
                Op::Use(Effect::Raw) => match (body + i).is_multiple_of(2) {
                    true => "unsafe { in_c() }".to_string(),
                    false => "let _: Pointer<Int> = unsafe { raw.allocate(1) }".to_string(),
                },
                Op::Call(func, types) | Op::Hand(func, types) => {
                    let name = Self::at(*package, self.funcs[*func].0, &format!("f{func}"));
                    let values = types.iter().map(|ty| self.value(*package, ty, params));
                    let mut values: Vec<String> = values.collect();
                    if let Op::Call(..) = op {
                        format!("{name}({})", values.join(", "))
                    } else {
                        let hand = format!("hand{}", values.len());
                        let hand = Self::at(*package, self.lines.len() - 1, &hand);
                        values.insert(0, name);
                        format!("{hand}({})", values.join(", "))
                    }
                }
                Op::Method(ty, method) => {
                    let method = match method {
                        Method::Run => "run",
                        Method::Again => "again",
                    };
                    match ty {
                        Ty::Param(p) => format!("{}.{method}()", params[*p]),
                        _ => {
                            let value = self.value(*package, ty, params);
                            format!("let v{i} = {value}\nv{i}.{method}()")
                        }
                    }
                }
            };
            text += &format!(" // op {body}.{i}\n");
        }
        text + "}\n"
    }

    /// The only file of a package.
    fn source(&self, package: usize) -> String {
        let last = self.lines.len() - 1;
        let job = Self::at(package, last, "Job");
        let listed = self.lines[package].keys();
        let mut text: String = listed.map(|other| format!("import p{other}\n")).collect();
        // The standard library takes longer to compile than all the rest.
        let own = self.bodies.iter().filter(|body| body.package == package);
        let own: Vec<&Op> = own.flat_map(|body| &body.ops).collect();
        for (effect, needed) in [
            (Effect::Network, "import std/http\n"),
            (Effect::Databases, "import std/sql\n"),
            (Effect::Raw, "import std/raw\nextern \"c\" { fn in_c() }\n"),
        ] {
            if own
                .iter()
                .any(|op| matches!(op, Op::Use(used) if *used == effect))
            {
                text += needed;
            }
        }
        for (i, body) in self.bodies.iter().enumerate() {
            if body.package != package {
                continue;
            }
            match body.place {
                Place::Trait => {
                    let again = self.body(i, &["self"]);
                    text += &format!("pub trait Job {{\nfn run(self)\nfn again(self) {again}}}\n");
                    text += "pub fn hand0(f: fn()) { f() }\n";
                    text += "pub fn hand1<A>(f: fn(A), a: A) { f(a) }\n";
                    text += "pub fn hand2<A, B>(f: fn(A, B), a: A, b: B) { f(a, b) }\n";
                }
                Place::Struct(of, method) => {
                    let is_generic = self.structs[of].1;
                    if method == Method::Run {
                        text += &match is_generic {
                            true => format!("pub struct S{of}<T: {job}>: {job} {{\ninner: T\n"),
                            false => format!("pub struct S{of}: {job} {{\nn: Int\n"),
                        };
                    }
                    let name = if method == Method::Run {
                        "run"
                    } else {
                        "again"
                    };
                    text += &format!("fn {name}(self) {}", self.body(i, &["self.inner"]));
                    let next = self.bodies.get(i + 1).map(|body| body.place);
                    if next != Some(Place::Struct(of, Method::Again)) {
                        text += "}\n";
                    }
                }
                Place::Func(0) => text += &format!("fn main() {}", self.body(i, &[])),
                Place::Func(func) => {
                    let head = match self.funcs[func].1 {
                        0 => "()".to_string(),
                        1 => format!("<A: {job}>(a: A)"),
                        _ => format!("<A: {job}, B: {job}>(a: A, b: B)"),
                    };
                    text += &format!("pub fn f{func}{head} {}", self.body(i, &["a", "b"]));
                }
            }
        }
        for (of, &(home, is_generic)) in self.structs.iter().enumerate() {
            if !self.lines[package].contains_key(&home) {
                continue;
            }
            text += &match is_generic {
                true => format!(
                    "pub fn make{of}<T: {job}>(inner: T) -> p{home}.S{of}<T> {{\n\
                     return p{home}.S{of} {{ inner: copy(inner) }}\n}}\n"
                ),
                false => format!(
                    "pub fn make{of}() -> p{home}.S{of} {{\nreturn p{home}.S{of} {{ n: 1 }}\n}}\n"
                ),
            };
        }
        text
    }

    fn compile(&self) -> Compiled {
        let packages = self.lines.iter().enumerate().map(|(i, lines)| Package {
            name: format!("p{i}"),
            dependencies: lines
                .keys()
                .map(|&other| (format!("p{other}"), other))
                .collect(),
        });
        let packages: Vec<Package> = packages.collect();
        let compiled = compile(&packages, &|package, path| {
            let wanted = if package == 0 { "main" } else { "lib" };
            (path == wanted).then(|| self.source(package))
        });
        compiled.unwrap_or_else(|diags| panic!("{diags:?}\n{self}"))
    }

    fn lines(&self) -> Vec<Vec<Line>> {
        let lines = self.lines.iter().map(|lines| {
            let lines = lines.iter().map(|(&package, allow)| Line {
                package,
                allow: allow.clone(),
            });
            lines.collect()
        });
        lines.collect()
    }
}

const METHODS: [Method; 2] = [Method::Run, Method::Again];

impl std::fmt::Display for Packages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (package, lines) in self.lines.iter().enumerate() {
            writeln!(f, "// p{package} lists {lines:?}\n{}", self.source(package))?;
        }
        Ok(())
    }
}

/// The rule of `docs/effects.md`, word by word and without any care for speed.
struct Rule<'p> {
    packages: &'p Packages,
    effect: Effect,
    /// For each body: whether it has the effect, and which methods of its type
    /// parameters it calls, itself or by way of others.
    sums: Vec<(bool, BTreeSet<(usize, Method)>)>,
}

impl<'p> Rule<'p> {
    fn new(packages: &'p Packages, effect: Effect) -> Self {
        let mut rule = Rule {
            packages,
            effect,
            sums: vec![(false, BTreeSet::new()); packages.bodies.len()],
        };
        let mut changed = true;
        while changed {
            changed = false;
            for i in 0..packages.bodies.len() {
                let (mut has, mut opens) = rule.sums[i].clone();
                for op in &packages.bodies[i].ops {
                    match op {
                        Op::Use(used) => has |= *used == effect,
                        Op::Method(ty, method) => {
                            rule.method(ty, *method, &mut has, &mut opens);
                        }
                        Op::Call(func, types) | Op::Hand(func, types) => {
                            let (its, open) = rule.sums[rule.body(Place::Func(*func))].clone();
                            has |= its;
                            for (param, method) in open {
                                rule.method(&types[param], method, &mut has, &mut opens);
                            }
                        }
                    }
                }
                changed |= rule.sums[i] != (has, opens.clone());
                rule.sums[i] = (has, opens);
            }
        }
        rule
    }

    fn body(&self, place: Place) -> usize {
        let mut bodies = self.packages.bodies.iter();
        bodies.position(|body| body.place == place).unwrap()
    }

    /// Where a method of a struct is, with what stands for its type parameter.
    fn found<'t>(
        &self,
        of: usize,
        inner: &'t Option<Box<Ty>>,
        ty: &'t Ty,
        method: Method,
    ) -> (usize, Option<&'t Ty>) {
        let own = Place::Struct(of, method);
        match self
            .packages
            .bodies
            .iter()
            .position(|body| body.place == own)
        {
            Some(body) => (body, inner.as_deref()),
            None => (self.body(Place::Trait), Some(ty)),
        }
    }

    fn method(
        &self,
        ty: &Ty,
        method: Method,
        has: &mut bool,
        opens: &mut BTreeSet<(usize, Method)>,
    ) {
        match ty {
            Ty::Param(param) => {
                opens.insert((*param, method));
            }
            Ty::Struct(of, inner) => {
                let (body, param) = self.found(*of, inner, ty, method);
                *has |= self.sums[body].0;
                for (_, method) in self.sums[body].1.clone() {
                    self.method(param.unwrap(), method, has, opens);
                }
            }
        }
    }

    /// May a package call something of another one that has the effect?
    fn allows(&self, from: usize, to: usize) -> bool {
        match self.packages.lines[from].get(&to) {
            _ if from == to => true,
            Some(allowed) => allowed.contains(&self.effect),
            None => self.reached(from).contains(&to),
        }
    }

    fn reached(&self, from: usize) -> BTreeSet<usize> {
        let mut reached = BTreeSet::from([from]);
        let mut before = 0;
        while reached.len() > before {
            before = reached.len();
            for package in reached.clone() {
                let lines = self.packages.lines[package].iter();
                reached.extend(
                    lines
                        .filter(|(_, allowed)| allowed.contains(&self.effect))
                        .map(|(&to, _)| to),
                );
            }
        }
        reached
    }

    /// Which package lacks which one, and the first line that needs it.
    fn missing(&self) -> BTreeMap<(usize, usize), (usize, usize)> {
        // Only what is imported is there at all, and all that is listed is.
        let mut imported = BTreeSet::from([0]);
        for (package, lines) in self.packages.lines.iter().enumerate() {
            if imported.contains(&package) {
                imported.extend(lines.keys());
            }
        }
        let mut missing = BTreeMap::new();
        for (i, body) in self.packages.bodies.iter().enumerate() {
            if !imported.contains(&body.package) {
                continue;
            }
            for (at, op) in body.ops.iter().enumerate() {
                let mut needs = Vec::new();
                match op {
                    Op::Use(_) => {}
                    Op::Method(ty, method) => self.chosen(ty, *method, &mut needs),
                    Op::Call(func, types) | Op::Hand(func, types) => {
                        let (has, opens) = &self.sums[self.body(Place::Func(*func))];
                        needs.extend(has.then_some(self.packages.funcs[*func].0));
                        for &(param, method) in opens {
                            self.chosen(&types[param], method, &mut needs);
                        }
                    }
                }
                for to in needs {
                    if !self.allows(body.package, to) {
                        missing.entry((body.package, to)).or_insert((i, at));
                    }
                }
            }
        }
        missing
    }

    /// The packages that have the effect if someone chooses this type and its method is
    /// called.
    fn chosen(&self, ty: &Ty, method: Method, needs: &mut Vec<usize>) {
        let Ty::Struct(of, inner) = ty else { return };
        let (body, param) = self.found(*of, inner, ty, method);
        let (has, opens) = &self.sums[body];
        needs.extend(has.then_some(self.packages.bodies[body].package));
        for &(_, method) in opens {
            self.chosen(param.unwrap(), method, needs);
        }
    }
}

#[derive(Debug, Default)]
struct Seen {
    accepted: usize,
    /// Of these, the ones in which a package other than the project has the effect.
    with_effect: usize,
    missing: usize,
    /// Of these, where only the type was chosen there, where the package is not
    /// listed, and where the finished code has the call.
    chosen: usize,
    unlisted: usize,
    followed: usize,
    /// Lines of the project that are needed, where they are not about the package
    /// that has the effect, and that are not needed.
    used_lines: usize,
    on_the_way: usize,
    unused_lines: usize,
}

fn compare(packages: &mut Packages, compiled: &Compiled, effect: Effect, seen: &mut Seen) {
    let (effects, lines) = (&compiled.checked.effects, packages.lines());
    let mut allowed = Allowed::new(&lines);
    let mut missing = allowed.missing(effects, &compiled.tree);
    assert!(missing.is_sorted_by_key(|m| m.call.span.start));
    missing.retain(|m| m.effect == effect);
    let finished = finished(compiled, effect);
    let home = |func: usize| compiled.tree.modules[effects.funcs[func].module].package;

    // The errors are the ones that they should be, each at the first line that
    // needs it.
    let rule = Rule::new(packages, effect);
    let line = |span: cns_syntax::Span| {
        let source = &compiled.tree.sources.files()[compiled.tree.sources.index(span)];
        let rest = &source.text[(span.start - source.start) as usize..];
        let (_, number) = rest.lines().next().unwrap().split_once(" // op ").unwrap();
        let (body, op) = number.split_once('.').unwrap();
        (body.parse().unwrap(), op.parse().unwrap())
    };
    let found = missing.iter().map(|m| ((m.from, m.to), line(m.call.span)));
    let found: BTreeMap<(usize, usize), (usize, usize)> = found.collect();
    assert_eq!(found.len(), missing.len());
    assert_eq!(found, rule.missing(), "{packages}");

    for missing in &missing {
        seen.missing += 1;
        seen.chosen += usize::from(!missing.call.is_direct);
        seen.unlisted += usize::from(!packages.lines[missing.from].contains_key(&missing.to));
        assert_eq!(missing.way.steps[0], (missing.call.from, missing.call.span));
        assert_eq!(home(missing.call.to), missing.to);
        // Nothing may call that function, and then it is not in the finished code.
        let start = (0..finished.len()).filter(|&i| finished[i].origin == missing.call.from);
        let start: Vec<usize> = start.collect();
        if !start.is_empty() {
            seen.followed += 1;
            follow(compiled, &finished, start, &missing.way)
                .unwrap_or_else(|problem| panic!("{problem}\n{packages}"));
        }
    }

    // What really runs has the effect only in packages that may.
    if missing.is_empty() {
        seen.accepted += 1;
        let mut reached = BTreeSet::from([compiled.checked.main]);
        let mut next = vec![compiled.checked.main];
        while let Some(func) = next.pop() {
            let calls = finished[func].calls.iter().map(|&(callee, _)| callee);
            next.extend(calls.filter(|&callee| reached.insert(callee)));
        }
        let users = reached
            .iter()
            .filter(|&&func| !finished[func].uses.is_empty());
        let users = users.map(|&func| home(finished[func].origin));
        // What the standard library does counts for those that call it.
        let users: BTreeSet<usize> = users.filter(|&package| package != STD).collect();
        assert!(users.is_subset(&rule.reached(0)), "{users:?}\n{packages}");
        seen.with_effect += usize::from(users.iter().any(|&package| package > 0));
    }

    // A line is used if it alone allows something that is needed.
    let unused = allowed.unused(effects, &compiled.tree);
    let unused = unused.iter().filter(|(_, of)| *of == effect);
    let unused: Vec<usize> = unused.map(|&(line, _)| line).collect();
    let own = packages.lines[0].clone();
    let mut with_only = |only: Option<usize>| {
        for (package, allowed) in packages.lines[0].iter_mut() {
            allowed.retain(|&other| other != effect);
            allowed.extend((Some(*package) == only).then_some(effect));
        }
        let missing = Rule::new(packages, effect).missing().into_keys();
        let missing = missing.filter(|(from, _)| *from == 0).map(|(_, to)| to);
        missing.collect::<BTreeSet<usize>>()
    };
    let without = with_only(None);
    for (i, (&package, allowed)) in own.iter().enumerate() {
        let allowed = allowed.contains(&effect);
        let is_used = allowed && with_only(Some(package)).len() < without.len();
        if allowed {
            assert_eq!(is_used, !unused.contains(&i), "line {i} of the project");
            seen.used_lines += usize::from(is_used);
            seen.on_the_way += usize::from(is_used && !without.contains(&package));
            seen.unused_lines += usize::from(!is_used);
        } else {
            assert!(!unused.contains(&i));
        }
    }
    packages.lines[0] = own;
}

#[test]
fn packages_do_only_what_they_may() {
    let mut seen = Seen::default();
    for seed in 1..=4000_u64 {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut packages = Packages::random(&mut random);
        let compiled = packages.compile();
        for effect in Effect::ALL {
            compare(&mut packages, &compiled, effect, &mut seen);
        }
    }
    println!("{seen:?}");
    assert!(seen.with_effect > 400 && seen.missing > 600 && seen.followed > 600);
    assert!(seen.chosen > 150 && seen.unlisted > 40 && seen.on_the_way > 10);
    assert!(seen.used_lines > 600 && seen.unused_lines > 600);
}

/// A project that writes files by way of `report`.
fn shop(name: &str, dependencies: &[&str]) -> PathBuf {
    let files = [
        ("shop/common.toml", &*needs("shop", dependencies)),
        ("shop/src/main.cns", SHOP),
        ("report/common.toml", &needs("report", &[])),
        ("report/src/lib.cns", REPORT),
        ("jobs/common.toml", &needs("jobs", &[])),
        ("jobs/src/lib.cns", JOBS),
    ];
    folder(name, &files).join("shop")
}

#[test]
fn a_package_needs_to_be_allowed() {
    let dir = shop("not_allowed", &["report"]);
    let expected = r#"[E0602] Error: `report` is not allowed to use files
   ╭─[ src/main.cns:4:11 ]
   │
 4 │     match report.save("orders.txt", ["tea: 2", "cake: 1"]) {
   │           ────────────────────────┬───────────────────────  
   │                                   ╰───────────────────────── this leads to `File.write`
   │
   ├─[ ../report/src/lib.cns:6:12 ]
   │
 6 │     return File.write(path, table(rows))
   │            ──────────────┬──────────────  
   │                          ╰──────────────── here
   │ 
   │ Help: if it should be, write `report = { path = "../report", allow = ["fs"] }` in common.toml
───╯
1 error
"#;
    let rejected = (1, String::new(), expected.to_string());
    assert_eq!(cns(&dir, &["check"]), rejected);
    // Whatever would run or build it.
    let time = "2026-12-24T09:00:00Z";
    for args in [
        &["run"][..],
        &["run", "--now", time],
        &["run", "--seeds", "3"],
        &["run", "src/main.cns"],
        &["check", "src/main.cns"],
        &["build"],
        &["disasm"],
    ] {
        assert_eq!(cns(&dir, args), rejected, "{args:?}");
    }
    let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
    left.retain(|entry| entry.as_ref().unwrap().file_name() != "src");
    assert_eq!(left.len(), 1, "{left:?}");

    let dir = shop("allowed", &["report!"]);
    let (code, out, err) = cns(&dir, &["run", "--now", time]);
    assert_eq!((code, out.as_str()), (0, "wrote 14 bytes\n"), "{err}");
}

/// `raw` is for calls to C and for raw memory.
#[test]
fn raw_memory_needs_to_be_allowed() {
    let main = "import report\nfn main() { print(report.first(5)) }\n";
    let library = "import std/raw
pub fn first(value: Int) -> Int {
    let place: Pointer<Int> = unsafe { raw.allocate(1) }
    unsafe { place.write(0, value) }
    let found = unsafe { place.read(0) }
    unsafe { raw.free(place) }
    return found
}
";
    let files = [
        ("shop/common.toml", &*needs("shop", &["report"])),
        ("shop/src/main.cns", main),
        ("report/common.toml", &needs("report", &[])),
        ("report/src/lib.cns", library),
    ];
    let dir = folder("raw", &files).join("shop");
    let (code, out, err) = cns(&dir, &["run"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(
        err.contains("`report` is not allowed to use C or raw memory"),
        "{err}"
    );
    assert!(err.contains("this leads to `raw.allocate`"), "{err}");
    assert!(err.contains("allow = [\"raw\"]"), "{err}");

    let allowed = needs("shop", &["report!"]).replace("\"fs\"", "\"raw\"");
    std::fs::write(dir.join("common.toml"), allowed).unwrap();
    assert_eq!(cns(&dir, &["run"]), (0, "5\n".to_string(), String::new()));
}

/// What a service does counts for the package that chose it. The standard library in
/// between is no package.
#[test]
fn services_need_what_they_do() {
    let shop = r#"import std/http

pub struct Shop: http.Service {
    log: String

    fn answer(self, request: http.Request) -> http.Response {
        let _ = File.append(self.log, "${request.url}\n")
        return http.text(200, "")
    }
}

pub fn start() { let _ = http.serve(80, Shop { log: "a" }) }
"#;
    let main = r#"import shop
import std/http

fn main() {
    let service = shop.Shop { log: "log.txt" }
    print(service.answer(http.Request.new("GET", "/")).status)
    let _ = http.serve(8080, service)
}
"#;
    let app = |name: &str, allow: &str, main: &str| {
        let toml = needs("app", &["shop"]).replace(" }", &format!("{allow} }}"));
        let files = [
            ("app/common.toml", &*toml),
            ("app/src/main.cns", main),
            ("shop/common.toml", &needs("shop", &[])),
            ("shop/src/lib.cns", shop),
        ];
        folder(name, &files).join("app")
    };
    let dir = app("services", ", allow = [\"fs\"]", main);
    let checked = cns(&dir, &["check"]);
    assert_eq!(checked, (0, "no errors\n".to_string(), String::new()));
    let table = "\
app     fs     main (src/main.cns:6:11) > shop.Shop.answer (../shop/src/lib.cns:7:17) > File.append
app     net    main (src/main.cns:7:13) > http.serve
shop    fs     Shop.answer (../shop/src/lib.cns:7:17) > File.append
shop    net    start (../shop/src/lib.cns:12:26) > http.serve
";
    let (code, out, err) = cns(&dir, &["effects"]);
    assert_eq!((code, out.as_str(), err.as_str()), (0, table, ""));

    // By way of the standard library.
    let only_serves = main.replace("    print(service.answer", "    // print(service.answer");
    let dir = app("services_only", "", &only_serves);
    let (code, _, err) = cns(&dir, &["check"]);
    assert_eq!(code, 1);
    for part in [
        "`shop` is not allowed to use files",
        "src/main.cns:7:13",
        "this leads to `File.append` by way of `shop.Shop.answer`",
        "../shop/src/lib.cns:7:17",
        "allow = [\"fs\"] }",
    ] {
        assert!(err.contains(part), "{part}: {err}");
    }
    assert!(err.ends_with("\n1 error\n"), "{err}");

    // Both at once.
    let dir = app(
        "services_both",
        "",
        &main.replace("    let _ = http", "    shop.start()\n    // let _ = http"),
    );
    let (code, _, err) = cns(&dir, &["check"]);
    assert_eq!(code, 1);
    for part in [
        "`shop` is not allowed to use files",
        "`shop` is not allowed to use the network",
        "this leads to `http.serve`",
        "../shop/src/lib.cns:12:26",
        "allow = [\"net\"] }",
    ] {
        assert!(err.contains(part), "{part}: {err}");
    }
    let dir = app("services_net", ", allow = [\"net\", \"fs\"]", &only_serves);
    let (_, out, _) = cns(&dir, &["effects"]);
    let unused = "\nAllowed in common.toml, but not needed:\n    `shop` may use the network\n";
    assert!(out.ends_with(unused), "{out}");
}

/// `cns effects` helps to decide what to allow, so it shows everything first.
#[test]
fn effects_are_shown_even_if_they_are_not_allowed() {
    let table = "shop      fs    main (src/main.cns:4:11) > report.save \
                 (../report/src/lib.cns:6:12) > File.write\n\
                 report    fs    save (../report/src/lib.cns:6:12) > File.write\n";
    let (code, out, err) = cns(&shop("shown", &["report"]), &["effects"]);
    assert_eq!((code, out.as_str()), (1, table), "{err}");
    assert!(err.starts_with("[E0602]"), "{err}");

    // What is allowed but not needed is there as well, but only if all files of
    // the project were looked at.
    let dir = shop("unused", &["report!", "jobs!", "tasks: jobs"]);
    let other = "import jobs\nimport report\nfn main() { print(report.table([])) }";
    std::fs::write(dir.join("src/other.cns"), other).unwrap();
    let (code, out, err) = cns(&dir, &["effects"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let unused = "\nAllowed in common.toml, but not needed:\n    `jobs` may use files\n";
    assert!(out.ends_with(unused), "{out}");
    let (code, out, _) = cns(&dir.join("src"), &["effects", "other.cns"]);
    assert!(code == 0 && !out.contains("not needed"), "{out}");
    std::fs::write(dir.join("src/main.cns"), other).unwrap();
    let (_, out, _) = cns(&dir.join("src"), &["effects"]);
    let unused = "\nAllowed in ../common.toml, but not needed:\n    `jobs` may use files\n    \
                  `report` may use files\n";
    assert!(out.ends_with(unused), "{out}");
}

/// The project only chose a type here, and `jobs` calls its method.
#[test]
fn chosen_types_count_for_the_project() {
    let main = r#"import jobs
import tools

fn main() {
    print(jobs.retry(tools.Clean { path: "old.txt" }, 3))
    print(jobs.retry(Own { n: 1 }, 3))
}

struct Own: jobs.Job {
    n: Int
    fn run(self) -> Bool {
        let _ = File.remove("own.txt")
        return true
    }
}
"#;
    let tools = r#"import jobs

pub struct Clean: jobs.Job {
    path: String

    fn run(self) -> Bool {
        let _ = File.remove(self.path)
        return true
    }
}
"#;
    let files = |line: &str| {
        folder(
            "chosen_types",
            &[
                ("app/common.toml", &needs("app", &["jobs", line])),
                ("app/src/main.cns", main),
                ("jobs/common.toml", &needs("jobs", &[])),
                ("jobs/src/lib.cns", JOBS),
                ("tools/common.toml", &needs("tools", &["jobs"])),
                ("tools/src/lib.cns", tools),
            ],
        )
        .join("app")
    };
    let (code, _, err) = cns(&files("tools"), &["check"]);
    assert_eq!(code, 1);
    for part in [
        "`tools` is not allowed to use files",
        "src/main.cns:5:11",
        "this leads to `File.remove` by way of `tools.Clean.run`",
        "../tools/src/lib.cns:7:17",
    ] {
        assert!(err.contains(part), "{part}: {err}");
    }
    // Nothing about `jobs`, nor about the type of the project.
    assert!(err.ends_with("\n1 error\n"), "{err}");
    let checked = cns(&files("tools!"), &["check"]);
    assert_eq!(checked, (0, "no errors\n".to_string(), String::new()));
}

/// Does what the help says until there are no errors left, and returns what it
/// wrote, with the file.
fn follow_the_help(dir: &Path) -> Vec<(String, String)> {
    let mut written = Vec::new();
    loop {
        let (code, _, err) = cns(dir, &["check"]);
        if code == 0 {
            return written;
        }
        let help = err
            .lines()
            .find_map(|line| line.split_once("Help: "))
            .unwrap()
            .1;
        let mut parts = help.split('`');
        let (what, line) = (parts.next().unwrap(), parts.next().unwrap());
        let file = help.rsplit(' ').next().unwrap();
        let path = dir.join(file);
        let mut text = std::fs::read_to_string(&path).unwrap();
        match what {
            "if it should be, write " => {
                let name = line.split(' ').next().unwrap();
                let old = text
                    .lines()
                    .find(|old| old.starts_with(&format!("{name} ")));
                let old = old.unwrap().to_string();
                text = text.replace(&old, line);
            }
            "if it should be, add " => text += &format!("{line}\n"),
            _ => panic!("{err}"),
        }
        std::fs::write(path, text).unwrap();
        written.push((line.to_string(), file.to_string()));
        assert!(written.len() < 10, "{err}");
    }
}

/// `disk` writes files, `store` uses it, and `app` uses only `store`.
fn three(name: &str, app: &str, store: &str, main: &str) -> PathBuf {
    let disk = "pub struct File2 { path: String\n\
                pub fn save(self) { let _ = File.write(self.path, \"\") } }\n\
                pub fn open(path: String) -> File2 { return File2 { path: path } }";
    let lib = "import disk\npub fn open(path: String) -> disk.File2 { return disk.open(path) }\n\
               pub fn save(path: String) { disk.open(path).save() }";
    folder(
        name,
        &[
            ("app/common.toml", &needs("app", &[app])),
            ("app/src/main.cns", main),
            ("libs/store/common.toml", &needs("store", &[store])),
            ("libs/store/src/lib.cns", lib),
            ("libs/disk/common.toml", &needs("disk", &[])),
            ("libs/disk/src/lib.cns", disk),
        ],
    )
    .join("app")
}

#[test]
fn the_help_leads_to_a_program_that_compiles() {
    let line =
        |name: &str, path: &str| format!("{name} = {{ path = \"{path}\", allow = [\"fs\"] }}");
    let main = "import store\nfn main() { store.save(\"x\") }";
    let own = (line("store", "../libs/store"), "common.toml".to_string());
    let inner = "../libs/store/common.toml".to_string();
    let inner = (line("disk", "../disk"), inner);

    // Both lines have to allow it, and each package says so itself.
    let dir = three("both", "store: libs/store", "disk", main);
    assert_eq!(cns(&dir, &["check"]).2.matches("[E0602]").count(), 2);
    assert_eq!(follow_the_help(&dir), [own.clone(), inner.clone()]);
    let dir = three("inner", "store: libs/store!", "disk", main);
    assert_eq!(follow_the_help(&dir), [inner]);
    let dir = three("outer", "store: libs/store", "disk!", main);
    assert_eq!(follow_the_help(&dir), std::slice::from_ref(&own));
    // Then `store` is right by itself.
    let store = dir.join("../libs/store");
    assert_eq!(cns(&store, &["check"]).0, 0);

    // Here the project calls a method of a type that is not from `store`.
    let main = "import store\nfn main() { store.open(\"x\").save() }";
    let direct = (line("disk", "../libs/disk"), "common.toml".to_string());
    let dir = three("unlisted", "store: libs/store", "disk!", main);
    let err = cns(&dir, &["check"]).2;
    assert!(err.contains("`disk` is not allowed to use files"), "{err}");
    assert!(err.contains("if it should be, add `disk = {"), "{err}");
    assert_eq!(follow_the_help(&dir), [direct]);
    // If all lines on the way allow it, that is enough.
    let dir = three("way", "store: libs/store!", "disk!", main);
    assert_eq!(cns(&dir, &["check"]).0, 0);
    let (_, out, _) = cns(&dir, &["effects"]);
    assert!(!out.contains("not needed"), "{out}");
}

/// Packages can have other names where they are used, and folders the same name in
/// several places.
#[test]
fn errors_use_the_names_of_the_package_they_are_in() {
    let files = |app: &[&str], main: &str| {
        let disk = "pub struct Page { path: String\n\
                    pub fn save(self) { let _ = File.write(self.path, \"\") } }\n\
                    pub fn open(path: String) -> Page { return Page { path: path } }\n\
                    pub fn make(path: String) -> Page {\n\
                    let _ = File.append(path, \"\")\nreturn open(path) }";
        let store = "import drive\n\
                     pub fn open(path: String) -> drive.Page { return drive.open(path) }\n\
                     pub fn save(path: String) { drive.open(path).save() }";
        let of_store = needs("store", &["a: jobs", "drive: disk"]);
        folder(
            "other_names",
            &[
                ("apps/v1/shop/common.toml", &needs("shop", app)),
                ("apps/v1/shop/src/main.cns", main),
                ("libs/v1/store/common.toml", &of_store),
                ("libs/v1/store/src/lib.cns", store),
                ("libs/v1/disk/common.toml", &needs("disk", &[])),
                ("libs/v1/disk/src/lib.cns", disk),
                ("libs/v1/jobs/common.toml", &needs("jobs", &[])),
                ("libs/v1/jobs/src/lib.cns", JOBS),
            ],
        )
        .join("apps/v1/shop")
    };
    let error = |dir: &Path| {
        let (code, _, err) = cns(dir, &["check"]);
        assert!(code == 1 && err.ends_with("\n1 error\n"), "{err}");
        let help = err.lines().find_map(|line| line.split_once("Help: "));
        let first = err.lines().next().unwrap().to_string();
        (first, help.unwrap().1.to_string())
    };

    // Within `store`, where it is called `drive`.
    let main = "import shelf\nfn main() { shelf.save(\"x\") }";
    let disk = "disk: ../../libs/v1/disk";
    let dir = files(&[disk, "shelf: ../../libs/v1/store!"], main);
    let (first, help) = error(&dir);
    assert_eq!(first, "[E0602] Error: `drive` is not allowed to use files");
    let line = "`drive = { path = \"../disk\", allow = [\"fs\"] }`";
    let file = "../../../libs/v1/store/common.toml";
    assert_eq!(help, format!("if it should be, write {line} in {file}"));

    // This project does not list it. So it gets the same name, if that is free.
    let main = "import shelf\nfn main() { shelf.open(\"x\").save() }";
    let shelf = "shelf: ../../libs/v1/store";
    let other = "drive: ../../libs/v1/jobs";
    for (app, file, shown, name) in [
        (&[shelf][..], "other.cns", "drive", "drive"),
        (&[shelf], "drive.cns", "drive", "drive2"),
        (&[shelf], "drive/other.cns", "drive", "drive2"),
        (
            &[shelf, other],
            "drive2.cns",
            "drive (../../../libs/v1/store/../disk)",
            "drive3",
        ),
    ] {
        let dir = files(app, main);
        let store = needs("store", &["a: jobs", "drive: disk!"]);
        std::fs::write(dir.join("../../../libs/v1/store/common.toml"), store).unwrap();
        let own = dir.join("src").join(file);
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(own, "").unwrap();
        let (first, help) = error(&dir);
        let expected = format!("[E0602] Error: `{shown}` is not allowed to use files");
        assert_eq!(first, expected);
        let line = format!("{name} = {{ path = \"../../../libs/v1/disk\", allow = [\"fs\"] }}");
        let expected = format!("if it should be, add `{line}` to `[dependencies]` in common.toml");
        assert_eq!(help, expected);
        assert_eq!(follow_the_help(&dir), [(line, "common.toml".to_string())]);
    }

    // Of two calls that start at the same place, it is the one that happens first.
    let main = "import disk\nfn main() { disk.make(\"x\").save() }";
    let (_, _, err) = cns(&files(&[disk], main), &["check"]);
    assert!(err.contains("this leads to `File.append`"), "{err}");

    // If it lists it twice, one line is enough.
    let main = "import one\nfn main() { one.open(\"x\").save() }";
    for allowed in [
        ["one: ../../libs/v1/disk!", "two: ../../libs/v1/disk"],
        ["one: ../../libs/v1/disk", "two: ../../libs/v1/disk!"],
    ] {
        let checked = cns(&files(&allowed, main), &["check"]);
        assert_eq!(checked, (0, "no errors\n".to_string(), String::new()));
    }
}

/// Links and names with other characters do not lead to the wrong folder.
#[cfg(unix)]
#[test]
fn the_help_has_the_right_path() {
    let main = "import store\nfn main() { store.open(\"x\").save() }";
    let dir = three("links", "store: libs/store", "disk!", main);
    let above = dir.parent().unwrap();
    // The project is really somewhere else.
    std::fs::create_dir_all(above.join("deep/er")).unwrap();
    std::fs::rename(&dir, above.join("deep/er/app")).unwrap();
    std::os::unix::fs::symlink("deep/er/app", &dir).unwrap();
    let toml = dir.join("common.toml");
    let text = std::fs::read_to_string(&toml).unwrap();
    std::fs::write(&toml, text.replace("../libs", "../../../libs")).unwrap();
    let line = "disk = { path = \"../../../libs/disk\", allow = [\"fs\"] }";
    let expected = [(line.to_string(), "common.toml".to_string())];
    assert_eq!(follow_the_help(&dir), expected);
}

#[test]
fn mistakes_in_allow_are_shown() {
    let with = |name: &str, allow: &str| {
        let dir = shop(name, &["report"]);
        let toml = needs("shop", &["report"]).replace(" }", &format!(", {allow} }}"));
        std::fs::write(dir.join("common.toml"), toml).unwrap();
        dir
    };
    // The help has to name each effect that there is.
    let [others @ .., last] = Effect::ALL.map(|effect| format!("\"{effect}\""));
    let all_of_them = format!("there are {} and {last}", others.join(", "));
    for (allow, message, label) in [
        ("allow = [\"run\"]", "unknown effect", "not supported yet"),
        ("allow = [\"files\"]", "unknown effect", &all_of_them),
        ("allow = [1]", "unknown effect", &all_of_them),
        (
            "allow = \"fs\"",
            "this does not say what `report` may do",
            "write `allow = [\"fs\"]`",
        ),
        (
            "allow = true",
            "this does not say what `report` may do",
            "a list of effects is needed",
        ),
        (
            "allow = [\"fs\", \"fs\"]",
            "`fs` is allowed twice",
            "leave this out",
        ),
        (
            "allows = [\"fs\"]",
            "unknown setting `allows`",
            "there are `path` and `allow`",
        ),
    ] {
        let (code, _, err) = cns(&with("mistakes", allow), &["check"]);
        assert_eq!(code, 1, "{allow}: {err}");
        for part in ["[E0601]", message, label] {
            assert!(err.contains(part), "{allow}: {part}: {err}");
        }
        assert!(err.ends_with("\n1 error\n"), "{err}");
    }
    // An empty list says that there is nothing, which is true without it as well.
    let (_, _, err) = cns(&with("mistakes", "allow = []"), &["check"]);
    assert!(err.starts_with("[E0602]"), "{err}");
}
