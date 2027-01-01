//! What functions do to the world outside of the program. See `docs/effects.md`.
//!
//! This looks at functions as they are written. A generic one may call a method
//! of a type that it leaves open. That counts for whoever chooses the type, so
//! there it is as if that code called the method itself.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashSet};

use cns_bytecode::{Effect, Native};
use cns_syntax::{Diagnostic, Span};

use crate::check::Signature;
use crate::forms::{Does, Forms};
use crate::hir::{Asked, ParamId, Type};
use crate::natives::full_name;
use crate::types::{Found, Types};

/// Something in a function that matters for its effects.
pub struct Use {
    /// The function, by its position in the program.
    pub by: usize,
    pub span: Span,
    pub what: What,
}

pub enum What {
    /// Calls a built-in function that has an effect.
    Native(Native),
    /// Calls this function in C.
    C(usize),
    /// Calls Godot.
    Godot(Asked),
    /// Calls a function with a body, with these types for its parameters.
    Call { func: usize, types: Vec<Type> },
    /// Calls a method of a type that the function leaves open.
    Open { param: ParamId, name: String },
}

/// The effects of each function.
#[derive(Debug, Default)]
pub struct Effects {
    /// All functions with a body, generic ones as they are written.
    pub funcs: Vec<Written>,
    /// The fact behind each effect of a function.
    has: BTreeMap<(usize, Effect), usize>,
    facts: Vec<Known>,
    sites: Vec<Site>,
}

#[derive(Debug)]
pub struct Written {
    pub name: String,
    pub module: usize,
    /// Where its name is.
    pub span: Span,
    /// For a function of the standard library: how programs call it, such as
    /// `http.get`.
    pub in_std: Option<String>,
}

/// How a function comes to an effect. For a program, the standard library is part
/// of the language, so its functions that call each other count as one.
#[derive(Debug, PartialEq, Eq)]
pub struct Way {
    /// The functions on the way, each with the call in it that leads on.
    pub steps: Vec<(usize, Span)>,
    /// What the last one calls. If the standard library does so, this is what it calls inside.
    pub to: Reached,
    /// What the program calls, as it is written there.
    pub target: String,
}

/// What has an effect of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reached {
    Native(Native),
    /// A function in C, by its position in the program.
    C(usize),
    /// A function of Godot. Some of them can do anything, such as opening a file.
    Godot(Asked),
}

/// A call that leads from one function to another.
#[derive(Clone, Copy, Debug)]
pub struct Call {
    pub from: usize,
    pub to: usize,
    pub span: Span,
    /// False if `from` only chose the type, and it is others who call this method
    /// of it.
    pub is_direct: bool,
    site: usize,
}

/// Something that is true for a function.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Fact<'u> {
    Has(Effect),
    /// It calls this method of a type that it leaves open, itself or by way of
    /// another function.
    Open(ParamId, &'u str),
}

/// A fact about a function, with the shortest way to what makes it true.
#[derive(Debug)]
struct Known {
    func: usize,
    /// How many functions there are on that way.
    length: usize,
    why: Why,
}

#[derive(Clone, Copy, Debug)]
enum Why {
    Reaches(Reached, Span),
    Open(Span),
    /// It calls a function for which it is true, by position in `sites` and
    /// `facts`.
    Call {
        site: usize,
        fact: usize,
    },
}

/// A call from one function to another.
#[derive(Debug)]
struct Site {
    from: usize,
    to: usize,
    /// What the parameters of the other function stand for.
    types: Vec<Type>,
    span: Span,
    /// If `from` only chose the type, and this is a method of it that others
    /// call: the call that they got the type from, and the fact that they call
    /// such a method.
    through: Option<(usize, usize)>,
    /// How many functions there are on the way to the other one.
    length: usize,
}

/// A part of a way.
enum Part {
    Fact(usize),
    Site(usize),
}

impl Effects {
    /// Works out the effects of `funcs`. The first `funcs.len()` signatures are
    /// theirs, and `forms` knows which function is behind a method of a type, or behind
    /// `to_json` and the like. This can make new types.
    pub fn find<'p>(
        funcs: Vec<Written>,
        uses: &[Use],
        signatures: &[Signature],
        forms: Forms<'_, 'p>,
        types: &mut Types<'p>,
        diags: &mut Vec<Diagnostic>,
    ) -> Effects {
        let mut effects = Effects {
            funcs,
            ..Effects::default()
        };
        // Most programs are done here.
        if !uses
            .iter()
            .any(|u| matches!(u.what, What::Native(_) | What::C(_) | What::Godot(_)))
        {
            return effects;
        }
        let count = effects.funcs.len();
        let mut search = Search {
            effects: &mut effects,
            signatures,
            forms,
            types,
            diags,
            calls: vec![Vec::new(); count],
            about: vec![Vec::new(); count],
            settled: HashSet::new(),
            called: HashSet::new(),
            offers: Vec::new(),
            queue: BinaryHeap::new(),
        };
        for &Use { by, span, ref what } in uses {
            let offer = match what {
                &What::Native(native) => {
                    let effects = native.effects().iter().copied();
                    for effect in effects.chain(native.needs()) {
                        let why = Why::Reaches(Reached::Native(native), span);
                        search.offer(1, span, Offer::Fact(by, Fact::Has(effect), why));
                    }
                    continue;
                }
                &What::C(func) => {
                    let why = Why::Reaches(Reached::C(func), span);
                    Offer::Fact(by, Fact::Has(Effect::Raw), why)
                }
                &What::Godot(asked) => {
                    let why = Why::Reaches(Reached::Godot(asked), span);
                    Offer::Fact(by, Fact::Has(Effect::Raw), why)
                }
                What::Open { param, name } => {
                    Offer::Fact(by, Fact::Open(*param, name), Why::Open(span))
                }
                What::Call { func, types } => Offer::Site(Site {
                    from: by,
                    to: *func,
                    types: types.clone(),
                    span,
                    through: None,
                    length: 1,
                }),
            };
            search.offer(1, span, offer);
        }
        search.run();
        effects
    }

    /// The effects of a function that a package can be allowed, in a fixed order.
    pub fn of(&self, func: usize) -> impl Iterator<Item = Effect> + '_ {
        let all = Effect::ALL.into_iter();
        all.filter(move |&effect| self.has.contains_key(&(func, effect)))
    }

    /// The function from which it is the shortest way to this effect, among
    /// those that `is_wanted` accepts.
    pub fn nearest(&self, effect: Effect, is_wanted: impl Fn(&Written) -> bool) -> Option<usize> {
        let all = self.has.iter().filter(|((_, has), _)| *has == effect);
        let all = all.filter(|((func, _), _)| is_wanted(&self.funcs[*func]));
        let nearest = all.min_by_key(|&(&(func, _), &fact)| (self.facts[fact].length, func))?;
        Some(nearest.0.0)
    }

    /// Every call, if the program has effects at all. Those where the way between
    /// the two functions is short come first.
    pub fn calls(&self) -> impl Iterator<Item = Call> + '_ {
        let sites = self.sites.iter().enumerate();
        sites.map(|(i, site)| Call {
            from: site.from,
            to: site.to,
            span: site.span,
            is_direct: site.through.is_none(),
            site: i,
        })
    }

    /// The shortest way from a function to an effect that it has.
    pub fn way(&self, func: usize, effect: Effect) -> Option<Way> {
        let fact = *self.has.get(&(func, effect))?;
        self.follow(vec![Part::Fact(fact)])
    }

    /// The same, starting with a call that leads to such a function.
    pub fn way_from(&self, call: &Call, effect: Effect) -> Option<Way> {
        let fact = *self.has.get(&(call.to, effect))?;
        self.follow(vec![Part::Fact(fact), Part::Site(call.site)])
    }

    /// Leaves out what the standard library does inside.
    fn shorten(&self, mut steps: Vec<(usize, Span)>, to: Reached) -> Way {
        let in_std = |&(func, _): &(usize, Span)| self.funcs[func].in_std.as_ref();
        steps.dedup_by(|step, before| in_std(step).and(in_std(before)).is_some());
        let std = steps.last().and_then(in_std).cloned();
        if std.is_some() {
            steps.pop();
        }
        let target = std.unwrap_or_else(|| match to {
            Reached::Native(native) => full_name(native).unwrap_or_else(|| native.to_string()),
            Reached::C(func) => self.funcs[func].name.clone(),
            Reached::Godot(asked) => format!("godot.{}", asked.name()),
        });
        Way { steps, to, target }
    }

    /// The way that consists of these parts, the last one first.
    fn follow(&self, mut next: Vec<Part>) -> Option<Way> {
        let mut steps = Vec::new();
        // Not recursive, because a way can be very long.
        while let Some(part) = next.pop() {
            match part {
                Part::Fact(fact) => {
                    let known = &self.facts[fact];
                    match known.why {
                        Why::Reaches(to, span) => {
                            steps.push((known.func, span));
                            return Some(self.shorten(steps, to));
                        }
                        Why::Open(span) => steps.push((known.func, span)),
                        Why::Call { site, fact } => {
                            next.extend([Part::Fact(fact), Part::Site(site)]);
                        }
                    }
                }
                Part::Site(site) => match self.sites[site].through {
                    Some((site, open)) => next.extend([Part::Fact(open), Part::Site(site)]),
                    None => steps.push((self.sites[site].from, self.sites[site].span)),
                },
            }
        }
        None
    }
}

/// Goes from the functions that are called to those that call them, and from
/// short ways to longer ones. So everything is found once, and the shortest way
/// first.
struct Search<'s, 'u, 'p> {
    effects: &'s mut Effects,
    signatures: &'s [Signature],
    forms: Forms<'s, 'p>,
    types: &'s mut Types<'p>,
    diags: &'s mut Vec<Diagnostic>,
    /// For each function, the calls that lead to it.
    calls: Vec<Vec<usize>>,
    /// For each function, what is true for it.
    about: Vec<Vec<(Fact<'u>, usize)>>,
    settled: HashSet<(usize, Fact<'u>)>,
    /// The calls that were found: from where to where, and with which types.
    called: HashSet<(u32, usize, usize, Vec<Type>)>,
    offers: Vec<Option<Offer<'u>>>,
    /// The offers that were not looked at yet, with the length of the way. If that
    /// is the same, the call that comes first in the source is better.
    queue: BinaryHeap<Reverse<(usize, u32, usize)>>,
}

/// Something that was found, for which there may be a shorter way.
enum Offer<'u> {
    Fact(usize, Fact<'u>, Why),
    Site(Site),
}

impl<'u> Search<'_, 'u, '_> {
    /// `span` is where the way starts.
    fn offer(&mut self, length: usize, span: Span, offer: Offer<'u>) {
        let next = (length, span.start, self.offers.len());
        self.queue.push(Reverse(next));
        self.offers.push(Some(offer));
    }

    fn run(&mut self) {
        while let Some(Reverse((length, _, offer))) = self.queue.pop() {
            match self.offers[offer].take() {
                Some(Offer::Fact(func, fact, why)) => {
                    if !self.settled.insert((func, fact)) {
                        continue;
                    }
                    let known = self.effects.facts.len();
                    self.effects.facts.push(Known { func, length, why });
                    if let Fact::Has(effect) = fact {
                        self.effects.has.insert((func, effect), known);
                    }
                    self.about[func].push((fact, known));
                    for site in self.calls[func].clone() {
                        self.pass_on(site, fact, known);
                    }
                }
                Some(Offer::Site(site)) => {
                    let start = site.span.start;
                    let key = (start, site.from, site.to, site.types.clone());
                    if !self.called.insert(key) {
                        continue;
                    }
                    let (to, index) = (site.to, self.effects.sites.len());
                    self.effects.sites.push(site);
                    self.calls[to].push(index);
                    for (fact, known) in self.about[to].clone() {
                        self.pass_on(index, fact, known);
                    }
                }
                None => {}
            }
        }
    }

    /// Finds out what a fact about a function means for one that calls it.
    fn pass_on(&mut self, index: usize, fact: Fact<'u>, known: usize) {
        let site = &self.effects.sites[index];
        let length = site.length + self.effects.facts[known].length;
        let why = Why::Call {
            site: index,
            fact: known,
        };
        let (from, span) = (site.from, site.span);
        let Fact::Open(param, name) = fact else {
            self.offer(length, span, Offer::Fact(from, fact, why));
            return;
        };
        let own = &self.signatures[site.to].own;
        let Some(place) = own.iter().position(|&own| own == param) else {
            return;
        };
        let ty = site.types[place];
        if let Type::Param(param) = ty {
            self.offer(
                length,
                span,
                Offer::Fact(from, Fact::Open(param, name), why),
            );
        } else if let Some((to, types)) = self.method(ty, name, from, span) {
            self.offer(
                length,
                span,
                Offer::Site(Site {
                    from,
                    to,
                    types,
                    span,
                    through: Some((index, known)),
                    length,
                }),
            );
        }
    }

    /// The function behind a method of a type, and what its parameters stand for. The methods
    /// of built-in types have no effects, but turning what is in them into JSON can.
    fn method(
        &mut self,
        ty: Type,
        name: &str,
        from: usize,
        span: Span,
    ) -> Option<(usize, Vec<Type>)> {
        let Some(declared) = self.types.declared_type(ty) else {
            return self.forms.find(Does::named(name)?, ty, self.types);
        };
        let index = *self.forms.members.get(&(declared, name))?;
        let signature = &self.signatures[index];
        if !signature.has_self {
            return Some((index, self.types.args(ty).to_vec()));
        }
        let &(_, this) = signature.params.first()?;
        self.types.module = self.effects.funcs[from].module;
        let mut found = Found::new(&signature.own);
        self.types.learn(this, ty, &mut found);
        // A trait can have parameters too, and the method can be from there.
        self.types.learn_traits(&mut found, span, self.diags);
        // A type can only be missing if it got too large, which was reported.
        let types: Option<Vec<Type>> = found.types.into_iter().collect();
        Some((index, types?))
    }
}
