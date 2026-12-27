//! What is known about the values on a way through a function, and what was decided on it.

use std::rc::Rc;

use cns_syntax::Span;

use super::MAX_PARTS;
use crate::hir::Step;
use crate::queries::Kind;

pub(super) type Value = Rc<Known>;

/// What is known about a value.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Known {
    Bool(bool),
    Int(i64),
    Str(String),
    /// Something from outside, by its number.
    Free(usize),
    Part(Value, Step),
    /// The element that a loop has in this round.
    Item(Value, usize),
    /// Its key in a Map.
    Key(Value, usize),
    Variant(usize, Vec<Value>),
    Struct(Vec<Value>),
    List(Vec<Value>),
    Query(Vec<Bit>),
    /// A Bool: whether something is one of these cases.
    Is(Case),
    /// What an operation makes of others. It makes the same of the same.
    Made(String, Vec<Value>),
}

/// A piece of a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bit {
    /// The `sql"..."` that it is written in, and where in there. Texts and values are counted separately.
    pub from: Span,
    pub at: usize,
    pub what: What,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    Text(Rc<str>),
    Value {
        kind: Rc<Kind>,
        is_list: bool,
        /// Two that are equal always have the same value.
        value: Same,
    },
}

/// Only says whether two values are the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Same(pub(super) Value);

/// Something that can be in one of several cases, and some of these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Case {
    pub(super) about: Value,
    pub(super) of: Of,
    pub(super) can: Numbers,
}

/// What the numbers of the cases mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Of {
    /// 0 is `false`, and 1 is `true`.
    Bool,
    /// Each variant of an enum has one. There are so many.
    Enum(usize),
    /// The number itself.
    Int,
    /// How many elements there are in a List or Map, or how long a String is.
    Size,
    /// Which text it is. Each one in the function has a number, and the empty one is 0.
    Text,
    /// Several ways are one now, and differ in this. There is only one case.
    Joined,
}

impl Of {
    pub(super) fn all(self) -> Numbers {
        let (first, last) = match self {
            Of::Bool => (0, 1),
            Of::Enum(count) => (0, count as i64 - 1),
            Of::Int => (i64::MIN, i64::MAX),
            Of::Size | Of::Text => (0, i64::MAX),
            Of::Joined => (0, 0),
        };
        Numbers::from(first, last)
    }
}

impl Case {
    pub(super) fn new(about: &Value, of: Of, can: Numbers) -> Self {
        Case {
            about: about.clone(),
            of,
            can: can.and(&of.all()),
        }
    }

    /// Whether they say something about the same.
    fn is_like(&self, other: &Case) -> bool {
        self.of == other.of && self.about == other.about
    }

    pub(super) fn others(&self) -> Case {
        Case {
            can: self.of.all().without(&self.can),
            ..self.clone()
        }
    }
}

/// Some numbers, as ranges with their first and last one. They are in order, and there is a gap between two.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Numbers(Vec<(i64, i64)>);

impl Numbers {
    pub(super) fn from(first: i64, last: i64) -> Self {
        Numbers(match first <= last {
            true => vec![(first, last)],
            false => Vec::new(),
        })
    }

    pub(super) fn one(number: usize) -> Self {
        Self::from(number as i64, number as i64)
    }

    pub(super) fn below(end: i64) -> Self {
        let last = end.checked_sub(1);
        last.map_or(Numbers(Vec::new()), |last| Self::from(i64::MIN, last))
    }

    pub(super) fn above(start: i64) -> Self {
        let first = start.checked_add(1);
        first.map_or(Numbers(Vec::new()), |first| Self::from(first, i64::MAX))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn has(&self, number: usize) -> bool {
        !self.and(&Self::one(number)).is_empty()
    }

    pub(super) fn and(&self, other: &Self) -> Self {
        let pairs = self
            .0
            .iter()
            .flat_map(|a| other.0.iter().map(move |b| (a, b)));
        let both = pairs.map(|(a, b)| (a.0.max(b.0), a.1.min(b.1)));
        Numbers(both.filter(|(first, last)| first <= last).collect())
    }

    pub(super) fn without(&self, other: &Self) -> Self {
        other.0.iter().fold(self.clone(), |left, (first, last)| {
            let around = [Self::below(*first).0, Self::above(*last).0].concat();
            left.and(&Numbers(around))
        })
    }

    pub(super) fn or(&self, other: &Self) -> Self {
        let mut all = [&self.0[..], &other.0].concat();
        all.sort_unstable();
        let mut joined: Vec<(i64, i64)> = Vec::new();
        for (first, last) in all {
            match joined.last_mut() {
                Some(before) if first <= before.1.saturating_add(1) => {
                    before.1 = before.1.max(last)
                }
                _ => joined.push((first, last)),
            }
        }
        Numbers(joined)
    }
}

/// What was decided on the way to here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Decision {
    pub(super) case: Case,
    /// Whether the other cases get here too, on another way.
    pub(super) is_fork: bool,
}

/// One way through the function, up to here.
#[derive(Clone)]
pub(super) struct Way {
    /// What is in each variable. Nothing if it is not there yet, or not any more.
    pub(super) locals: Vec<Option<Value>>,
    pub(super) decisions: Vec<Decision>,
    /// Whether a loop on the way can go round more often than here.
    pub(super) is_longer: bool,
    /// What says how often these loops really go round.
    pub(super) counted: Vec<Value>,
    /// Whether something later depends on that. Then nobody gets here with only so many rounds.
    pub(super) is_doubtful: bool,
}

impl Way {
    /// This says how often a loop goes round. If there is too much of that, everything later can depend on it.
    pub(super) fn counts_on(&mut self, value: &Value) {
        if self.counted.contains(value) {
            return;
        }
        if self.counted.len() == MAX_PARTS {
            self.is_doubtful = true;
            return;
        }
        self.counted.push(value.clone());
    }

    /// Whether somebody can really get here. If something else on the way has to do with a fork, nobody knows whether both
    /// go together. A fork alone counts, as nobody writes an `if` that always goes the same way.
    pub(super) fn is_certain(&self) -> bool {
        if self.is_doubtful {
            return false;
        }
        let decisions = &self.decisions;
        // Which of them belong together, by the first one.
        let mut groups: Vec<usize> = (0..decisions.len()).collect();
        for second in 0..decisions.len() {
            for first in 0..second {
                if groups[first] != groups[second]
                    && are_related(&decisions[first].case, &decisions[second].case)
                {
                    let (old, new) = (groups[second], groups[first]);
                    for group in &mut groups {
                        if *group == old {
                            *group = new;
                        }
                    }
                }
            }
        }
        let mut all = decisions.iter().zip(&groups);
        all.all(|(decision, group)| {
            // Without anything from outside, it is the same every time.
            let is_open = !leaves(&decision.case.about, None).is_empty();
            let is_alone = || groups.iter().filter(|other| *other == group).count() == 1;
            is_open && (!decision.is_fork || is_alone())
        })
    }
}

impl Known {
    /// Whether it has no more parts than there is room for.
    pub(super) fn fits(&self, room: &mut usize) -> bool {
        if *room == 0 {
            return false;
        }
        *room -= 1;
        match self {
            Known::Bool(_) | Known::Int(_) | Known::Str(_) | Known::Free(_) => true,
            Known::Part(of, _) | Known::Item(of, _) | Known::Key(of, _) => of.fits(room),
            Known::Is(case) => case.about.fits(room),
            Known::Variant(_, all)
            | Known::Struct(all)
            | Known::List(all)
            | Known::Made(_, all) => all.iter().all(|value| value.fits(room)),
            Known::Query(bits) => bits.iter().all(|bit| match &bit.what {
                What::Text(_) => Known::Bool(true).fits(room),
                What::Value { value, .. } => value.0.fits(room),
            }),
        }
    }

    pub(super) fn has_query(&self) -> bool {
        match self {
            Known::Query(_) => true,
            Known::Variant(_, all) | Known::Struct(all) | Known::List(all) => {
                all.iter().any(|value| value.has_query())
            }
            _ => false,
        }
    }
}

pub(super) fn not(value: &Value) -> Value {
    match &**value {
        Known::Bool(is) => Rc::new(Known::Bool(!is)),
        Known::Is(case) => Rc::new(Known::Is(case.others())),
        Known::Made(name, of) if name == "Not" => of[0].clone(),
        _ => Rc::new(Known::Made("Not".to_string(), vec![value.clone()])),
    }
}

pub(super) fn part(value: &Value, step: Step) -> Value {
    let known = match (&**value, step) {
        (Known::Struct(fields), Step::Field(at)) => fields.get(at),
        (Known::Variant(own, values), Step::Payload { variant, index }) if *own == variant => {
            values.get(index)
        }
        _ => None,
    };
    match known {
        Some(known) => known.clone(),
        None => Rc::new(Known::Part(value.clone(), step)),
    }
}

/// Whether an Int is one of these.
pub(super) fn is_in(value: &Value, numbers: Numbers) -> Known {
    Known::Is(match &**value {
        Known::Made(name, of) if name == "Len" => Case::new(&of[0], Of::Size, numbers),
        // Whether a text is empty is one question, no matter how somebody asks it.
        Known::Made(name, of) if name == "Letters" => {
            let sizes = numbers.and(&Of::Size.all());
            let is_known = sizes == Numbers::one(0) || sizes == Numbers::above(0);
            let kind = if is_known { Of::Text } else { Of::Size };
            Case::new(&of[0], kind, numbers)
        }
        _ => Case::new(value, Of::Int, numbers),
    })
}

/// Goes on with only these cases. Nothing if none of them is possible any more.
pub(super) fn settle(way: &Way, case: &Case) -> Option<Way> {
    if let (Known::Variant(at, _), Of::Enum(_)) = (&*case.about, case.of) {
        return case.can.has(*at).then(|| way.clone());
    }
    let mut way = way.clone();
    match way.decisions.iter_mut().find(|own| own.case.is_like(case)) {
        Some(own) => {
            let can = own.case.can.and(&case.can);
            if can.is_empty() {
                return None;
            }
            if can != own.case.can {
                own.case.can = can;
                own.is_fork = true;
                way.is_doubtful |= way.counted.contains(&case.about);
            }
        }
        None if case.can.is_empty() => return None,
        None if case.can == case.of.all() => {}
        None => way.decisions.push(Decision {
            case: case.clone(),
            is_fork: true,
        }),
    }
    // An empty text has no letters.
    let is = |of: Of, fits: &dyn Fn(&Numbers) -> bool| {
        let mut all = way.decisions.iter().map(|decision| &decision.case);
        all.any(|own| own.of == of && own.about == case.about && fits(&own.can))
    };
    let is_text = matches!(case.of, Of::Text | Of::Size);
    if is_text && is(Of::Text, &|can| *can == Numbers::one(0)) && is(Of::Size, &|can| !can.has(0)) {
        return None;
    }
    Some(way)
}

/// For a way that leaves a loop now, but could also go round more often. Then what comes after the loop is the same,
/// but not that it left just now. `before` is what was decided before that.
pub(super) fn go_on_like(before: &[Decision], way: &mut Way) {
    let mut counted = Vec::new();
    for decision in &mut way.decisions {
        if before.contains(decision) {
            continue;
        }
        counted.push(decision.case.about.clone());
        match before.iter().find(|old| old.case.is_like(&decision.case)) {
            Some(old) => decision.clone_from(old),
            None => {
                decision.case.can = decision.case.of.all();
                decision.is_fork = false;
            }
        }
    }
    counted.iter().for_each(|value| way.counts_on(value));
}

/// If all ways that go on have made the same decision, the others have left, and it is no fork. If only some have, it
/// is one, even if the others left there: they can still get here on another way. `before` is what was decided already.
pub(super) fn only_forks(before: &[Decision], ways: &mut [Way]) {
    if ways.is_empty() {
        return;
    }
    let mut made: Vec<Case> = Vec::new();
    for decision in ways.iter().flat_map(|way| &way.decisions) {
        let is_old = before.contains(decision) || decision.case.of == Of::Joined;
        if !is_old && !made.contains(&decision.case) {
            made.push(decision.case.clone());
        }
    }
    for case in made {
        let is_in = |way: &Way| way.decisions.iter().any(|own| own.case == case);
        let was_fork = before
            .iter()
            .find(|old| old.case.is_like(&case))
            .is_some_and(|old| old.is_fork);
        let is_fork = was_fork || !ways.iter().all(is_in);
        for decision in ways.iter_mut().flat_map(|way| &mut way.decisions) {
            if decision.case == case && !before.contains(decision) {
                decision.is_fork = is_fork;
            }
        }
    }
}

/// What is left if one gets here with these or with those. Nothing if that is not so simple.
pub(super) fn union(first: &[Decision], second: &[Decision]) -> Option<Vec<Decision>> {
    let has = |all: &[Decision], one: &Decision| all.iter().any(|other| other.case == one.case);
    let mut only_first = first.iter().filter(|one| !has(second, one));
    let mut only_second = second.iter().filter(|one| !has(first, one));
    let (a, b) = match (only_first.next(), only_second.next()) {
        (None, _) => return Some(first.to_vec()),
        (_, None) => return Some(second.to_vec()),
        (Some(a), Some(b)) => (a, b),
    };
    let is_alone = only_first.next().is_none() && only_second.next().is_none();
    if !is_alone || !a.case.is_like(&b.case) {
        return None;
    }
    let mut all: Vec<Decision> = first.iter().filter(|one| *one != a).cloned().collect();
    let can = a.case.can.or(&b.case.can);
    if can != a.case.of.all() {
        all.push(Decision {
            case: Case::new(&a.case.about, a.case.of, can),
            is_fork: a.is_fork || b.is_fork,
        });
    }
    Some(all)
}

/// Where a value comes from.
pub(super) struct Leaf {
    /// The value from outside, and the way from there to the part.
    root: usize,
    path: Vec<Link>,
    pub(super) value: Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    Step(Step),
    Item(usize),
    Key(usize),
}

/// All values from outside that are in this one. Parts of `whole` do not count.
pub(super) fn leaves(value: &Value, whole: Option<&Value>) -> Vec<Leaf> {
    let mut found = Vec::new();
    collect(value, whole, &mut found);
    found
}

pub(super) fn collect(value: &Value, whole: Option<&Value>, found: &mut Vec<Leaf>) {
    let mut path = Vec::new();
    let mut root = value;
    loop {
        let (of, link) = match &**root {
            Known::Part(of, step) => (of, Link::Step(*step)),
            Known::Item(of, round) => (of, Link::Item(*round)),
            Known::Key(of, round) => (of, Link::Key(*round)),
            _ => break,
        };
        if Some(of) == whole {
            return;
        }
        path.push(link);
        root = of;
    }
    path.reverse();
    let mut all = |values: &[Value]| values.iter().for_each(|value| collect(value, whole, found));
    match &**root {
        Known::Free(id) => found.push(Leaf {
            root: *id,
            path,
            value: value.clone(),
        }),
        Known::Variant(_, values)
        | Known::Struct(values)
        | Known::List(values)
        | Known::Made(_, values) => all(values),
        Known::Is(case) => all(std::slice::from_ref(&case.about)),
        Known::Query(bits) => {
            for bit in bits {
                if let What::Value { value, .. } = &bit.what {
                    all(std::slice::from_ref(&value.0));
                }
            }
        }
        _ => {}
    }
}

/// Whether two decisions can depend on each other, as they look at the same.
fn are_related(first: &Case, second: &Case) -> bool {
    // Which variant it is says nothing about what is in it. It is the same for a List and its elements.
    let outside = |case: &Case| {
        let is_outside = matches!(case.of, Of::Enum(_) | Of::Size);
        is_outside.then(|| case.about.clone())
    };
    let first_leaves = leaves(&first.about, outside(second).as_ref());
    let second_leaves = leaves(&second.about, outside(first).as_ref());
    let mut pairs = first_leaves
        .iter()
        .flat_map(|first| second_leaves.iter().map(move |second| (first, second)));
    pairs.any(|(first, second)| {
        let mut path = first.path.iter().zip(&second.path);
        let is_everything = first.root == 0 || second.root == 0;
        is_everything || first.root == second.root && path.all(|(first, second)| first == second)
    })
}
