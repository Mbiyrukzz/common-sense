//! Which packages may have which effects. See `docs/effects.md`.
//!
//! Only calls from one package to another matter. A method that is called through
//! a trait counts for the package that chose the type, see `effects`.

use std::collections::{BTreeMap, HashMap, HashSet};

use cns_bytecode::Effect;
use cns_syntax::{Program, STD};

use crate::effects::{Call, Effects, Way};

/// A package that another one uses, as in its `common.toml`.
#[derive(Clone, Debug)]
pub struct Line {
    pub package: usize,
    pub allow: Vec<Effect>,
}

/// An effect that a package has without being allowed to.
#[derive(Debug)]
pub struct Missing {
    pub effect: Effect,
    /// The package that would have to allow it, and which one it is about.
    pub from: usize,
    pub to: usize,
    /// The first call that leads there.
    pub call: Call,
    pub way: Way,
}

/// What each package allows the ones that it uses.
pub struct Allowed<'l> {
    /// For each package, the ones that it lists.
    lines: &'l [Vec<Line>],
    /// The packages that can be reached from one of them by lines that all allow
    /// an effect.
    reached: HashMap<(usize, Effect), HashSet<usize>>,
}

impl<'l> Allowed<'l> {
    pub fn new(lines: &'l [Vec<Line>]) -> Self {
        Allowed {
            lines,
            reached: HashMap::new(),
        }
    }

    /// Everything that is not allowed, each once, in the order of the source.
    pub fn missing(&mut self, effects: &Effects, program: &Program) -> Vec<Missing> {
        let mut first: BTreeMap<(usize, usize, Effect), Call> = BTreeMap::new();
        for (from, to, call) in between_packages(effects, program) {
            for effect in effects.of(call.to) {
                if self.allows(from, to, effect) {
                    continue;
                }
                let known = first.entry((from, to, effect)).or_insert(call);
                if call.span.start < known.span.start {
                    *known = call;
                }
            }
        }
        let missing = first.into_iter().map(|((from, to, effect), call)| Missing {
            effect,
            from,
            to,
            call,
            way: effects
                .way_from(&call, effect)
                .expect("what it calls has the effect"),
        });
        let mut missing: Vec<Missing> = missing.collect();
        missing.sort_by_key(|missing| missing.call.span.start);
        missing
    }

    /// What the first package allows although none of its calls need it: which of
    /// its lines, and the effect.
    pub fn unused(&mut self, effects: &Effects, program: &Program) -> Vec<(usize, Effect)> {
        let calls = between_packages(effects, program);
        let needed = calls.filter(|&(from, ..)| from == 0);
        let needed = needed.flat_map(|(_, to, call)| effects.of(call.to).map(move |e| (to, e)));
        let needed: HashSet<(usize, Effect)> = needed.collect();
        let mut unused = Vec::new();
        for (i, line) in self.lines[0].iter().enumerate() {
            for &effect in &line.allow {
                let mut is_used = needed.contains(&(line.package, effect));
                // It may also be a part of the way to a package without a line.
                for &(to, needed) in &needed {
                    is_used |= needed == effect
                        && !self.lists(0, to)
                        && self.reaches(line.package, to, effect);
                }
                if !is_used {
                    unused.push((i, effect));
                }
            }
        }
        unused
    }

    /// Whether a package has a line for another one. If so, only that one counts.
    fn lists(&self, from: usize, to: usize) -> bool {
        self.lines[from].iter().any(|line| line.package == to)
    }

    /// Whether a package may lead to an effect of another one.
    fn allows(&mut self, from: usize, to: usize, effect: Effect) -> bool {
        if self.lists(from, to) {
            // The same package can be there under two names.
            let mut own = self.lines[from].iter().filter(|line| line.package == to);
            return own.any(|line| line.allow.contains(&effect));
        }
        self.reaches(from, to, effect)
    }

    /// Whether there is a way between packages on which every line allows this.
    fn reaches(&mut self, from: usize, to: usize, effect: Effect) -> bool {
        let lines = self.lines;
        let reached = self.reached.entry((from, effect)).or_insert_with(|| {
            let mut reached = HashSet::new();
            let mut next = vec![from];
            while let Some(package) = next.pop() {
                for line in &lines[package] {
                    if line.allow.contains(&effect) && reached.insert(line.package) {
                        next.push(line.package);
                    }
                }
            }
            reached
        });
        reached.contains(&to)
    }
}

/// The calls that lead from one package to another, with both packages.
fn between_packages<'e>(
    effects: &'e Effects,
    program: &'e Program,
) -> impl Iterator<Item = (usize, usize, Call)> + 'e {
    let home = |func: usize| program.modules[effects.funcs[func].module].package;
    let calls = effects.calls();
    let calls = calls.map(move |call| (home(call.from), home(call.to), call));
    // Nobody has to allow the standard library anything. It only calls others by way of
    // types that somebody else chose, and that counts there.
    calls.filter(|(from, to, _)| from != to && *to != STD)
}
