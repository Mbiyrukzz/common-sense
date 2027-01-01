//! Follows the ways through a function, to see which queries it can put together. See `docs/queries.md`.
//!
//! Nobody knows here what comes from outside, but each such value has a number. So a condition that comes twice
//! goes the same way twice, and a variable such as `is_first` has the value that it would really have.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cns_syntax::Span;

use crate::hir::*;
use crate::queries::{Finder, Kind, Text};

mod known;
pub use known::{Bit, What};
use known::{
    Case, Decision, Known, Numbers, Of, Same, Value, Way, go_on_like, is_in, leaves, not,
    only_forks, part, settle, union,
};

/// From so many ways on, nobody follows them.
const MAX_WAYS: usize = 100;

/// The same for how much there is to do in a function.
const MAX_WORK: usize = 50_000;

/// From so many texts and values on, a query is too long. One that adds itself to itself soon is.
const MAX_BITS: usize = 1_000;

/// The same for its letters.
const MAX_LETTERS: usize = 100_000;

/// How often a loop can go round if this is known.
const MAX_ROUNDS: usize = 20;

/// A value that is made of more parts than this only keeps where they come from.
const MAX_PARTS: usize = 64;

/// There is more than anybody wants to look at.
pub struct TooMuch;

type Tried<T> = Result<T, TooMuch>;

/// Those on which something is true, and those on which it is not.
type Both = (Vec<Way>, Vec<Way>);

/// All ways after an expression, each with its value.
type Ways = Vec<(Way, Value)>;

/// What a `sql"..."` consists of. There is one more text than parts.
pub struct Literal<'a> {
    pub texts: Vec<Rc<str>>,
    pub parts: Vec<(&'a Expr, Hole)>,
}

/// Which kind of value it is, and whether it is a List of them. Nothing for a part that is a query itself.
pub type Hole = Option<(Rc<Kind>, bool)>;

/// A loop that somebody goes through.
#[derive(Default)]
struct Loop {
    /// Those that got to a `break`.
    left: Vec<Way>,
    /// Those that got to a `continue`.
    again: Vec<Way>,
}

/// Something that decides which way to go, or does so in the middle of an expression.
#[derive(Clone, Copy)]
enum Node<'a> {
    Stmt(&'a Stmt),
    Expr(&'a Expr),
}

impl<'a> Node<'a> {
    fn id(self) -> usize {
        match self {
            Node::Stmt(stmt) => stmt as *const Stmt as usize,
            Node::Expr(expr) => expr as *const Expr as usize,
        }
    }

    fn walk(self, visit: &mut dyn FnMut(Piece<'a>)) {
        match self {
            Node::Stmt(stmt) => walk(std::slice::from_ref(stmt), visit),
            Node::Expr(expr) => expr.walk(visit),
        }
    }

    /// The expressions that decide.
    fn conditions(self) -> Vec<&'a Expr> {
        match self {
            Node::Stmt(stmt) => match &stmt.kind {
                StmtKind::If { arms, .. } => arms.iter().map(|(cond, _)| cond).collect(),
                StmtKind::While { cond, .. } => vec![cond],
                StmtKind::For { start, end, .. } => vec![start, end],
                StmtKind::ForEach { items, .. } => vec![items],
                _ => Vec::new(),
            },
            Node::Expr(expr) => match &expr.kind {
                ExprKind::Match(found) => found.init.iter().collect(),
                ExprKind::Binary(_, first, _) => vec![first],
                _ => Vec::new(),
            },
        }
    }
}

pub struct Follower<'a> {
    finder: &'a Finder<'a>,
    func: &'a Func,
    /// Each `sql"..."` by its place in memory.
    literals: HashMap<usize, Rc<Literal<'a>>>,
    /// Whether a function always gives the same for the same.
    is_pure: HashMap<FuncId, bool>,
    /// The variables that can change which query comes out. Ways that only differ in others are one.
    matters: HashSet<LocalId>,
    /// The same for the places where the way can be another one.
    forks: HashSet<usize>,
    /// The next number for something from outside.
    next: usize,
    work: usize,
    loops: Vec<Loop>,
    /// All texts that something is compared with. The place of each is its number.
    texts: Vec<String>,
    /// All queries for each place that asks for one, or nothing if somebody else has made a part of it.
    asked: HashMap<usize, Option<Vec<Text>>>,
}

impl<'a> Follower<'a> {
    pub fn new(finder: &'a Finder<'a>, func: &'a Func) -> Self {
        Follower {
            finder,
            func,
            literals: HashMap::new(),
            is_pure: HashMap::new(),
            matters: HashSet::new(),
            forks: HashSet::new(),
            // A variable without a value has its own number. 0 is related to everything.
            next: func.locals.len() + 1,
            work: 0,
            loops: Vec::new(),
            texts: vec![String::new()],
            asked: HashMap::new(),
        }
    }

    /// The query, if all of it is written here.
    pub fn alone(&mut self, query: &'a Expr) -> Option<Text> {
        let literal = self.literal(query)?;
        if literal.parts.iter().any(|(_, kind)| kind.is_none()) {
            return None;
        }
        let ways = self.value(query, self.start()).ok()?;
        match &*ways.first()?.1 {
            Known::Query(bits) => Some(self.finder.text(bits)),
            _ => None,
        }
    }

    /// Goes through the whole function. For each of these places, it gives all queries that can get there. If it
    /// says nothing about one, others have made a part of it, or no way gets there.
    pub fn follow(&mut self, places: &[&'a Expr]) -> Tried<HashMap<usize, Vec<Text>>> {
        self.find_forks(places);
        for place in places {
            self.asked.insert(id(place), Some(Vec::new()));
        }
        let start = self.start();
        self.run(&self.func.body, vec![start])?;
        let asked = self.asked.drain();
        let asked = asked.filter_map(|(place, texts)| Some((place, texts?)));
        Ok(asked.filter(|(_, texts)| !texts.is_empty()).collect())
    }

    fn start(&self) -> Way {
        Way {
            locals: vec![None; self.func.locals.len()],
            decisions: Vec::new(),
            is_longer: false,
            counted: Vec::new(),
            is_doubtful: false,
        }
    }

    // What to look at.

    /// Finds the places where it matters which way the function goes, and the variables that decide it.
    fn find_forks(&mut self, places: &[&'a Expr]) {
        let places: HashSet<usize> = places.iter().map(|place| id(place)).collect();
        for (local, declared) in self.func.locals.iter().enumerate() {
            if self.finder.has_query(declared.ty) {
                self.matters.insert(local);
            }
        }
        let mut nodes = Vec::new();
        let mut pieces = Vec::new();
        walk(&self.func.body, &mut |piece| {
            pieces.push(piece);
            nodes.extend(match piece {
                Piece::Stmt(stmt) if !matches!(stmt.kind, StmtKind::Scope { .. }) => {
                    Some(Node::Stmt(stmt))
                }
                Piece::Expr(expr) => Some(Node::Expr(expr)),
                _ => None,
            });
        });
        nodes.retain(|node| match node {
            Node::Stmt(stmt) => matches!(
                stmt.kind,
                StmtKind::If { .. }
                    | StmtKind::While { .. }
                    | StmtKind::For { .. }
                    | StmtKind::ForEach { .. }
            ),
            Node::Expr(expr) => matches!(
                expr.kind,
                ExprKind::Match(_) | ExprKind::Binary(BinOp::And | BinOp::Or, ..)
            ),
        });
        loop {
            let before = (self.matters.len(), self.forks.len());
            for node in &nodes {
                if self.forks.contains(&node.id()) {
                    continue;
                }
                let mut matters = match node {
                    Node::Expr(expr) => self.finder.has_query(expr.ty),
                    Node::Stmt(_) => false,
                };
                node.walk(&mut |piece| matters |= self.matters_in(piece, &places));
                if matters {
                    self.decides(*node);
                }
            }
            for piece in &pieces {
                self.spread(*piece);
            }
            if before == (self.matters.len(), self.forks.len()) {
                break;
            }
        }
    }

    /// Whether this can change which queries there are.
    fn matters_in(&self, piece: Piece<'a>, places: &HashSet<usize>) -> bool {
        let is_known =
            |place: Option<&Place>| place.is_some_and(|place| self.matters.contains(&place.local));
        match piece {
            Piece::Stmt(stmt) => match &stmt.kind {
                StmtKind::Set(place, _) => is_known(Some(place)),
                StmtKind::SetElement { target, .. } => is_known(target.root()),
                StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue => true,
                _ => false,
            },
            Piece::Expr(expr) => {
                places.contains(&id(expr))
                    || match &expr.kind {
                        ExprKind::Try(..) | ExprKind::TryInTest { .. } | ExprKind::Assert(_) => {
                            true
                        }
                        ExprKind::Method { on, base, .. } => on.changes() && is_known(base.root()),
                        ExprKind::Call(_, args) => args
                            .iter()
                            .any(|arg| matches!(arg, Arg::Mut(value) if is_known(value.root()))),
                        _ => false,
                    }
            }
        }
    }

    fn decides(&mut self, node: Node<'a>) {
        self.forks.insert(node.id());
        for cond in node.conditions() {
            self.all_matter(cond);
        }
        if let Node::Expr(expr) = node
            && let ExprKind::Match(found) = &expr.kind
        {
            self.matters.insert(found.place.local);
        }
    }

    /// All that this value depends on.
    fn all_matter(&mut self, value: &'a Expr) {
        value.walk(&mut |piece| {
            let Piece::Expr(expr) = piece else { return };
            match &expr.kind {
                ExprKind::Place(place) | ExprKind::Move(place) => {
                    self.matters.insert(place.local);
                }
                ExprKind::Match(found) => {
                    self.matters.insert(found.place.local);
                    self.forks.insert(id(expr));
                }
                ExprKind::Binary(BinOp::And | BinOp::Or, ..) => {
                    self.forks.insert(id(expr));
                }
                _ => {}
            }
        });
    }

    /// If a variable matters, so does what goes into it. The values in a query do not.
    fn spread(&mut self, piece: Piece<'a>) {
        let matters = |all: &Self, local: LocalId| {
            let ty = all.func.locals[local].ty;
            all.matters.contains(&local) && Some(ty) != all.finder.query_type()
        };
        match piece {
            Piece::Stmt(stmt) => match &stmt.kind {
                StmtKind::Set(place, value) if matters(self, place.local) => self.all_matter(value),
                StmtKind::SetElement { target, value } => {
                    if target.root().is_some_and(|root| matters(self, root.local)) {
                        self.all_matter(target);
                        self.all_matter(value);
                    }
                }
                StmtKind::ForEach {
                    items, key, item, ..
                } => {
                    let mut own = key.iter().chain(item);
                    if own.any(|local| self.matters.contains(local)) {
                        self.all_matter(items);
                    }
                }
                StmtKind::For {
                    local, start, end, ..
                } if self.matters.contains(local) => {
                    self.all_matter(start);
                    self.all_matter(end);
                }
                _ => {}
            },
            Piece::Expr(expr) => match &expr.kind {
                ExprKind::Match(found) => {
                    let mut copies = found.arms.iter().flat_map(|arm| &arm.copies);
                    if copies.any(|(local, _)| self.matters.contains(local)) {
                        self.matters.insert(found.place.local);
                    }
                    if let Some(init) = &found.init
                        && self.matters.contains(&found.place.local)
                    {
                        self.all_matter(init);
                    }
                }
                ExprKind::Method { on, base, args }
                    if on.changes()
                        && base.root().is_some_and(|root| matters(self, root.local)) =>
                {
                    args.iter().for_each(|arg| self.all_matter(arg));
                }
                _ => {}
            },
        }
    }

    // Statements.

    fn run(&mut self, body: &'a [Stmt], mut ways: Vec<Way>) -> Tried<Vec<Way>> {
        for stmt in body {
            let mut next = Vec::new();
            for way in ways {
                next.extend(self.stmt(stmt, way)?);
            }
            // What was declared in it is not there any more, except for what it declares itself.
            let own = match &stmt.kind {
                StmtKind::Set(place, _) => Some(place.local),
                _ => None,
            };
            for (local, declared) in self.func.locals.iter().enumerate() {
                let is_inside =
                    stmt.span.start <= declared.span.start && declared.span.end <= stmt.span.end;
                if is_inside && Some(local) != own {
                    next.iter_mut().for_each(|way| way.locals[local] = None);
                }
            }
            ways = self.merge(next)?;
        }
        Ok(ways)
    }

    fn stmt(&mut self, stmt: &'a Stmt, way: Way) -> Tried<Vec<Way>> {
        self.count(way.decisions.len() + way.counted.len())?;
        let decides = matches!(
            stmt.kind,
            StmtKind::If { .. }
                | StmtKind::While { .. }
                | StmtKind::For { .. }
                | StmtKind::ForEach { .. }
        );
        if decides && !self.forks.contains(&id_of(stmt)) {
            let mut way = way;
            self.skip(Node::Stmt(stmt), &mut way);
            return Ok(vec![way]);
        }
        Ok(match &stmt.kind {
            StmtKind::Set(place, value) => {
                let mut ways = Vec::new();
                for (mut way, value) in self.value(value, way)? {
                    self.set(place, value, &mut way);
                    ways.push(way);
                }
                ways
            }
            StmtKind::SetElement { target, value } => {
                let mut ways = Vec::new();
                for (mut way, values) in self.each(&[target, value], way)? {
                    if let Some(root) = target.root() {
                        let old = self.read(&way, &whole(root.local));
                        way.locals[root.local] =
                            Some(self.new_from(&[&[old], &values[..]].concat()));
                    }
                    ways.push(way);
                }
                ways
            }
            StmtKind::Expr(value) => {
                let ways = self.value(value, way)?;
                ways.into_iter().map(|(way, _)| way).collect()
            }
            StmtKind::Return(value) => {
                if let Some(value) = value {
                    self.value(value, way)?;
                }
                Vec::new()
            }
            StmtKind::If { arms, otherwise } => {
                let before = way.decisions.clone();
                let mut done = Vec::new();
                let mut rest = vec![way];
                for (cond, body) in arms {
                    let mut others = Vec::new();
                    for way in rest {
                        let (yes, no) = self.branch(cond, way)?;
                        done.extend(self.run(body, yes)?);
                        others.extend(no);
                    }
                    rest = others;
                }
                done.extend(self.run(otherwise, rest)?);
                only_forks(&before, &mut done);
                done
            }
            StmtKind::While { cond, body, .. } => {
                let mut head = |all: &mut Self, way, _| all.branch(cond, way);
                self.go_round(stmt, way, &mut head, body)?
            }
            StmtKind::For {
                local,
                start,
                end,
                body,
            } => {
                let mut ways = Vec::new();
                for (way, bounds) in self.each(&[start, end], way)? {
                    let mut head = |all: &mut Self, mut way: Way, round: usize| {
                        let round = Rc::new(Known::Int(round as i64));
                        let at = all.binary(BinOp::Add, &bounds[0], &round, Type::Int);
                        let goes_on = all.binary(BinOp::Lt, &at, &bounds[1], Type::Int);
                        way.locals[*local] = Some(at);
                        Ok(all.decide(&goes_on, way))
                    };
                    ways.extend(self.go_round(stmt, way, &mut head, body)?);
                }
                ways
            }
            StmtKind::ForEach {
                items,
                key,
                item,
                body,
            } => {
                let mut ways = Vec::new();
                for (way, all_items) in self.value(items, way)? {
                    let ty = items.ty;
                    let mut head = |all: &mut Self, mut way: Way, round: usize| {
                        let (at, value) = all.in_round(&all_items, ty, round);
                        if let Some(key) = key {
                            way.locals[*key] = Some(at);
                        }
                        if let Some(item) = item {
                            way.locals[*item] = Some(value);
                        }
                        Ok(all.has_more(&all_items, ty, round, way))
                    };
                    ways.extend(self.go_round(stmt, way, &mut head, body)?);
                }
                ways
            }
            StmtKind::Scope { limit, body } => {
                let ways = match limit {
                    Some(limit) => {
                        let ways = self.value(limit, way)?;
                        ways.into_iter().map(|(way, _)| way).collect()
                    }
                    None => vec![way],
                };
                self.run(body, ways)?
            }
            StmtKind::Break => {
                if let Some(all) = self.loops.last_mut() {
                    all.left.push(way);
                }
                Vec::new()
            }
            StmtKind::Continue => {
                if let Some(all) = self.loops.last_mut() {
                    all.again.push(way);
                }
                Vec::new()
            }
        })
    }

    /// The key and the element that a loop has in this round.
    fn in_round(&mut self, items: &Value, ty: Type, round: usize) -> (Value, Value) {
        let at = Rc::new(Known::Int(round as i64));
        match (&**items, ty) {
            (Known::List(all), _) => {
                let value = all.get(round).cloned();
                (at, value.unwrap_or_else(|| self.new_from(&[])))
            }
            (_, Type::Channel(_)) => (at, self.new_from(std::slice::from_ref(items))),
            (_, Type::Map(_)) => (
                Rc::new(Known::Key(items.clone(), round)),
                Rc::new(Known::Item(items.clone(), round)),
            ),
            _ => (at, Rc::new(Known::Item(items.clone(), round))),
        }
    }

    /// Whether there is one for this round.
    fn has_more(&mut self, items: &Value, ty: Type, round: usize, way: Way) -> Both {
        if let Known::List(all) = &**items {
            return match round < all.len() {
                true => (vec![way], Vec::new()),
                false => (Vec::new(), vec![way]),
            };
        }
        let is_more = match ty {
            // Others decide this each time.
            Type::Channel(_) => self.new_from(&[]),
            _ => {
                let more = Numbers::above(round as i64);
                Rc::new(Known::Is(Case::new(items, Of::Size, more)))
            }
        };
        self.decide(&is_more, way)
    }

    /// Goes through a loop. `head` says which ways go through another round, and which do not. If nobody knows how
    /// many there are, it is at most one, or two if the second changes a query.
    fn go_round(
        &mut self,
        stmt: &'a Stmt,
        way: Way,
        head: &mut dyn FnMut(&mut Self, Way, usize) -> Tried<Both>,
        body: &'a [Stmt],
    ) -> Tried<Vec<Way>> {
        let before = way.clone();
        let is_endless = matches!(&stmt.kind, StmtKind::While { cond, .. }
            if matches!(cond.kind, ExprKind::Bool(true)));
        let mut is_known = true;
        let mut done = Vec::new();
        let mut ways = vec![way];
        for round in 0.. {
            // Those that have to go on, and those that could also leave.
            let (mut forced, mut free) = (Vec::new(), Vec::new());
            for way in ways {
                let decisions = way.decisions.clone();
                let (more, mut out) = head(self, way, round)?;
                let is_open = !more.is_empty() && !out.is_empty();
                if is_open && round > 0 {
                    out.iter_mut().for_each(|way| go_on_like(&decisions, way));
                }
                // Only a `break` ends an endless one, and nobody knows when.
                let is_free = is_open || is_endless && !is_known;
                is_known &= !is_open;
                if is_free { &mut free } else { &mut forced }.extend(more);
                done.extend(out);
            }
            if round >= 2 {
                free.clear();
            }
            if forced.is_empty() && free.is_empty() {
                break;
            }
            if round == MAX_ROUNDS {
                return Err(TooMuch);
            }
            if round == 0 {
                forced.append(&mut free);
            }
            let (mut next, mut left) = self.one_round(body, forced)?;
            for way in free {
                let old = self.queries_in(stmt, &way);
                let (more, more_left) = self.one_round(body, vec![way])?;
                // Such as the comma that only comes between two, or if there is none.
                let is_new = |way: &Way| self.queries_in(stmt, way) != old;
                next.extend(more.into_iter().filter(is_new));
                left.extend(more_left.into_iter().filter(is_new));
            }
            is_known &= !is_endless || left.is_empty() || next.is_empty();
            done.extend(left);
            ways = self.merge(next)?;
        }
        if !is_known {
            let read = self.read_in(Node::Stmt(stmt), &before);
            let mut uses_queries = false;
            Node::Stmt(stmt).walk(&mut |piece| {
                uses_queries |= matches!(piece, Piece::Expr(expr) if self.is_literal(expr));
            });
            for way in &mut done {
                way.is_longer |= uses_queries;
                for (local, old) in before.locals.iter().enumerate() {
                    // After more rounds, this can be something else.
                    if let Some(value) = &way.locals[local]
                        && Some(value) != old.as_ref()
                        && !value.has_query()
                    {
                        way.locals[local] = Some(self.new_from(&read));
                    }
                }
            }
        }
        only_forks(&before.decisions, &mut done);
        Ok(done)
    }

    /// All variables with queries in them. Those of this loop are gone after it.
    fn queries_in(&self, stmt: &Stmt, way: &Way) -> Vec<(LocalId, Value)> {
        let locals = way.locals.iter().zip(&self.func.locals).enumerate();
        let queries = locals.filter_map(|(local, (value, declared))| {
            let is_inside =
                stmt.span.start <= declared.span.start && declared.span.end <= stmt.span.end;
            let value = value.as_ref().filter(|value| value.has_query())?;
            (!is_inside).then(|| (local, value.clone()))
        });
        queries.collect()
    }

    /// The ways that go on after a round, and those that leave the loop in it.
    fn one_round(&mut self, body: &'a [Stmt], ways: Vec<Way>) -> Tried<(Vec<Way>, Vec<Way>)> {
        self.loops.push(Loop::default());
        let mut next = self.run(body, ways)?;
        let Loop { left, again } = self.loops.pop().unwrap_or_default();
        next.extend(again);
        Ok((next, left))
    }

    /// Goes past something that does not matter. Its variables can have any value then, and so can it.
    fn skip(&mut self, node: Node<'a>, way: &mut Way) -> Value {
        let read = self.read_in(node, way);
        let mut changed = Vec::new();
        node.walk(&mut |piece| match piece {
            Piece::Stmt(stmt) => match &stmt.kind {
                StmtKind::Set(place, _) => changed.push(place.local),
                StmtKind::SetElement { target, .. } => {
                    changed.extend(target.root().map(|root| root.local));
                }
                _ => {}
            },
            Piece::Expr(expr) => match &expr.kind {
                ExprKind::Method { on, base, .. } if on.changes() => {
                    changed.extend(base.root().map(|root| root.local));
                }
                ExprKind::Call(_, args) => {
                    for arg in args {
                        if let Arg::Mut(value) = arg {
                            changed.extend(value.root().map(|root| root.local));
                        }
                    }
                }
                _ => {}
            },
        });
        for local in changed {
            way.locals[local] = Some(self.new_from(&read));
        }
        self.new_from(&read)
    }

    /// What this looks at. What it only declares itself does not count.
    fn read_in(&self, node: Node<'a>, way: &Way) -> Vec<Value> {
        let mut read: Vec<Value> = Vec::new();
        node.walk(&mut |piece| {
            let Piece::Expr(expr) = piece else { return };
            let place = match &expr.kind {
                ExprKind::Place(place) | ExprKind::Move(place) => place,
                ExprKind::Match(found) => &found.place,
                _ => return,
            };
            if way.locals[place.local].is_some() || place.local < self.func.params {
                let value = self.read(way, place);
                if !read.contains(&value) {
                    read.push(value);
                }
            }
        });
        read
    }

    // Decisions.

    /// The ways on which this is true, and those on which it is not.
    fn branch(&mut self, cond: &'a Expr, way: Way) -> Tried<Both> {
        let (mut yes, mut no) = (Vec::new(), Vec::new());
        for (way, value) in self.value(cond, way)? {
            let (more, others) = self.decide(&value, way);
            yes.extend(more);
            no.extend(others);
        }
        Ok((yes, no))
    }

    fn decide(&mut self, value: &Value, way: Way) -> Both {
        let parts = |parts: &[Value]| (parts[0].clone(), parts[1].clone());
        let case = match &**value {
            Known::Bool(true) => return (vec![way], Vec::new()),
            Known::Bool(false) => return (Vec::new(), vec![way]),
            Known::Made(name, of) if name == "Not" => {
                let (yes, no) = self.decide(&of[0], way);
                return (no, yes);
            }
            Known::Made(name, of) if name == "And" || name == "Or" => {
                let (first, second) = parts(of);
                let (yes, no) = self.decide(&first, way);
                let (open, mut decided) = if name == "And" { (yes, no) } else { (no, yes) };
                let (mut yes, mut no) = (Vec::new(), Vec::new());
                for way in open {
                    let (more, others) = self.decide(&second, way);
                    yes.extend(more);
                    no.extend(others);
                }
                if name == "And" { &mut no } else { &mut yes }.append(&mut decided);
                return (yes, no);
            }
            Known::Is(case) => case.clone(),
            _ => Case::new(value, Of::Bool, Numbers::one(1)),
        };
        let no = settle(&way, &case.others());
        (
            settle(&way, &case).into_iter().collect(),
            no.into_iter().collect(),
        )
    }

    /// Two ways that no later statement can tell apart are one.
    fn merge(&mut self, ways: Vec<Way>) -> Tried<Vec<Way>> {
        let is_same = |a: &Way, b: &Way| {
            let mut matters = self.matters.iter();
            a.is_longer == b.is_longer && matters.all(|local| a.locals[*local] == b.locals[*local])
        };
        let mut groups: Vec<Vec<Way>> = Vec::new();
        for way in ways {
            match groups.iter_mut().find(|group| is_same(&group[0], &way)) {
                Some(group) => group.push(way),
                None => groups.push(vec![way]),
            }
        }
        if groups.len() >= MAX_WAYS {
            return Err(TooMuch);
        }
        Ok(groups.into_iter().map(|group| self.join(group)).collect())
    }

    fn join(&mut self, mut group: Vec<Way>) -> Way {
        let mut at = 0;
        while at < group.len() {
            let joined = (at + 1..group.len()).find_map(|other| {
                let decisions = union(&group[at].decisions, &group[other].decisions)?;
                Some((other, decisions))
            });
            match joined {
                Some((other, decisions)) => {
                    let gone = group.remove(other);
                    self.same_values(&mut group[at], std::slice::from_ref(&gone));
                    group[at].decisions = decisions;
                    group[at].is_doubtful |= gone.is_doubtful;
                    // Now it can fit to one before.
                    at = 0;
                }
                None => at += 1,
            }
        }
        let mut way = group.remove(0);
        if group.is_empty() {
            return way;
        }
        // Nobody can say in short which of these it is. So what they depend on only goes together from now on.
        let is_common = |decision: &Decision| {
            let mut others = group.iter();
            others.all(|other| other.decisions.contains(decision))
        };
        let (common, own): (Vec<_>, Vec<_>) =
            way.decisions.clone().into_iter().partition(is_common);
        let others = group.iter().flat_map(|other| &other.decisions);
        let others = others.filter(|decision| !common.contains(decision));
        let about: Vec<Value> = own
            .iter()
            .chain(others)
            .map(|decision| decision.case.about.clone())
            .collect();
        self.same_values(&mut way, &group);
        // One that really gets here is enough.
        way.is_doubtful = !way.is_certain() && !group.iter().any(Way::is_certain);
        way.decisions = common;
        way.decisions.push(Decision {
            case: Case::new(&self.new_from(&about), Of::Joined, Of::Joined.all()),
            is_fork: true,
        });
        way
    }

    /// Where these have another value, nobody knows which one it is.
    fn same_values(&mut self, way: &mut Way, others: &[Way]) {
        for local in 0..way.locals.len() {
            let own = &way.locals[local];
            if others.iter().all(|other| other.locals[local] == *own) {
                continue;
            }
            let mut from: Vec<Value> = Vec::new();
            for other in others.iter().chain([&*way]) {
                from.extend(other.locals[local].clone());
                let abouts = other.decisions.iter();
                from.extend(abouts.map(|decision| decision.case.about.clone()));
            }
            way.locals[local] = Some(self.new_from(&from));
        }
        for other in others {
            for value in &other.counted {
                way.counts_on(value);
            }
        }
    }

    // Expressions.

    /// Counts the work, which is more for something with many parts.
    fn count(&mut self, parts: usize) -> Tried<()> {
        self.work += 1 + parts / 8;
        match self.work > MAX_WORK {
            true => Err(TooMuch),
            false => Ok(()),
        }
    }

    /// The same for several expressions, one after the other.
    fn each(&mut self, exprs: &[&'a Expr], way: Way) -> Tried<Vec<(Way, Vec<Value>)>> {
        let mut ways = vec![(way, Vec::new())];
        for expr in exprs {
            let mut next = Vec::new();
            for (way, values) in ways {
                for (way, value) in self.value(expr, way)? {
                    let mut values = values.clone();
                    values.push(value);
                    next.push((way, values));
                }
            }
            ways = next;
        }
        Ok(ways)
    }

    fn value(&mut self, expr: &'a Expr, way: Way) -> Tried<Ways> {
        self.count(0)?;
        if let Some(literal) = self.literal(expr) {
            return self.query(expr.span, &literal, way);
        }
        let one = |known: Known, way: Way| Ok(vec![(way, Rc::new(known))]);
        // What is only made of others.
        let (name, parts): (String, Vec<&'a Expr>) = match &expr.kind {
            ExprKind::Int(value) => return one(Known::Int(*value), way),
            ExprKind::Bool(value) => return one(Known::Bool(*value), way),
            ExprKind::Str(value) => return one(Known::Str(value.clone()), way),
            ExprKind::Float(value) => (format!("{value:?}"), Vec::new()),
            ExprKind::Decimal(value) => (format!("{value:?}"), Vec::new()),
            ExprKind::Place(place) | ExprKind::Move(place) => {
                let value = self.read(&way, place);
                return Ok(vec![(way, value)]);
            }
            ExprKind::Copy(inner) => return self.value(inner, way),
            ExprKind::Fixed(inner) => return self.value(inner, way),
            ExprKind::Filled(inner, size) => (format!("Filled {size}"), vec![inner]),
            ExprKind::Field(inner, field) => {
                let ways = self.value(inner, way)?.into_iter();
                let step = Step::Field(*field);
                return Ok(ways.map(|(way, value)| (way, part(&value, step))).collect());
            }
            ExprKind::Struct(fields) => {
                let values: Vec<&Expr> = fields.iter().map(|(_, value)| value).collect();
                let ways = self.each(&values, way)?.into_iter();
                let ways = ways.map(|(way, values)| {
                    let mut all: Vec<(usize, Value)> =
                        fields.iter().map(|(at, _)| *at).zip(values).collect();
                    all.sort_by_key(|(at, _)| *at);
                    let all = all.into_iter().map(|(_, value)| value).collect();
                    (way, self.limited(Known::Struct(all)))
                });
                return Ok(ways.collect());
            }
            ExprKind::Variant(at, values) => {
                let ways = self.each(&values.iter().collect::<Vec<_>>(), way)?;
                let ways = ways.into_iter();
                return Ok(ways
                    .map(|(way, values)| (way, self.limited(Known::Variant(*at, values))))
                    .collect());
            }
            ExprKind::List(values) => {
                let ways = self.each(&values.iter().collect::<Vec<_>>(), way)?;
                let ways = ways.into_iter();
                return Ok(ways
                    .map(|(way, values)| (way, self.limited(Known::List(values))))
                    .collect());
            }
            ExprKind::Try(inner, _) | ExprKind::TryInTest { value: inner, .. } => {
                let of = Of::Enum(self.finder.variants(inner.ty));
                let mut ways = Vec::new();
                for (way, value) in self.value(inner, way)? {
                    let case = Case::new(&value, of, Numbers::one(0));
                    let before = way.decisions.clone();
                    let mut way: Vec<Way> = settle(&way, &case).into_iter().collect();
                    // The other one leaves the function.
                    only_forks(&before, &mut way);
                    let step = Step::Payload {
                        variant: 0,
                        index: 0,
                    };
                    ways.extend(way.into_iter().map(|way| (way, part(&value, step))));
                }
                return Ok(ways);
            }
            ExprKind::Match(found) => return self.one_of(expr, found, way),
            ExprKind::Unary(UnOp::Not, inner) => {
                let ways = self.value(inner, way)?.into_iter();
                return Ok(ways.map(|(way, value)| (way, not(&value))).collect());
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), first, second)
                if self.forks.contains(&id(expr)) =>
            {
                // The second one only happens if the first one does not say it already.
                let (yes, no) = self.branch(first, way)?;
                let (open, decided) = if *op == BinOp::And {
                    (yes, no)
                } else {
                    (no, yes)
                };
                let is_true = Rc::new(Known::Bool(*op == BinOp::Or));
                let mut ways: Ways = decided
                    .into_iter()
                    .map(|way| (way, is_true.clone()))
                    .collect();
                for way in open {
                    ways.extend(self.value(second, way)?);
                }
                return Ok(ways);
            }
            ExprKind::Binary(op, first, second) => {
                let ways = self.each(&[first, second], way)?;
                let mut all = Vec::new();
                for (way, values) in ways {
                    let value = self.binary(*op, &values[0], &values[1], first.ty);
                    all.push((way, value));
                }
                return Ok(all);
            }
            ExprKind::Assert(cond) => {
                let before = way.decisions.clone();
                let (mut yes, _) = self.branch(cond, way)?;
                only_forks(&before, &mut yes);
                let unit = Rc::new(Known::Bool(true));
                return Ok(yes.into_iter().map(|way| (way, unit.clone())).collect());
            }
            ExprKind::Call(func, args) => return self.call(*func, args, way),
            ExprKind::Spawn(_, args) => {
                let args: Vec<&Expr> = args.iter().collect();
                let ways = self.each(&args, way)?;
                let mut all = Vec::new();
                for (way, values) in ways {
                    for (arg, value) in args.iter().zip(&values) {
                        self.ask(arg, value, &way)?;
                    }
                    all.push((way, self.new_from(&values)));
                }
                return Ok(all);
            }
            ExprKind::Method { on, base, args } => {
                let parts: Vec<&Expr> = std::iter::once(&**base).chain(args).collect();
                let ways = self.each(&parts, way)?;
                let mut all = Vec::new();
                for (mut way, values) in ways {
                    let value = self.method(*on, base, &values, &mut way);
                    all.push((way, value));
                }
                return Ok(all);
            }
            ExprKind::Native(native, args) => {
                let args: Vec<&Expr> = args.iter().collect();
                let ways = self.each(&args, way)?;
                let mut all = Vec::new();
                for (way, values) in ways {
                    let value = match (*native, &values[..]) {
                        (Native::Length, [text]) => match &**text {
                            Known::Str(text) if text.is_empty() => Rc::new(Known::Int(0)),
                            _ => self.made("Letters".to_string(), values),
                        },
                        _ if gives_the_same(*native) => self.made(format!("{native:?}"), values),
                        _ => self.new_from(&values),
                    };
                    all.push((way, value));
                }
                return Ok(all);
            }
            ExprKind::Element(element) => {
                let ways = self.each(&[&element.of, &element.key], way)?;
                let mut all = Vec::new();
                for (way, values) in ways {
                    let value = match (&*values[0], &*values[1]) {
                        (Known::List(all), Known::Int(at)) => usize::try_from(*at)
                            .ok()
                            .and_then(|at| all.get(at).cloned()),
                        _ => None,
                    };
                    let value = value.unwrap_or_else(|| self.made("Element".to_string(), values));
                    let mut steps = element.path.iter();
                    let value = steps.try_fold(value, |value, step| Some(part(&value, *step)));
                    all.extend(value.map(|value| (way, value)));
                }
                return Ok(all);
            }
            ExprKind::Map(entries) => {
                let parts = entries.iter().flat_map(|(key, value)| [key, value]);
                ("Map".to_string(), parts.collect())
            }
            // Which type a number has makes a difference here.
            ExprKind::Unary(op, inner) => (format!("{op:?} {:?}", expr.ty), vec![inner]),
            ExprKind::ToInt(inner) => (format!("ToInt {:?} {:?}", inner.ty, expr.ty), vec![inner]),
            ExprKind::ToFloat(inner) => {
                (format!("ToFloat {:?} {:?}", inner.ty, expr.ty), vec![inner])
            }
            ExprKind::Low(inner) => (format!("Low {:?}", expr.ty), vec![inner]),
            ExprKind::SwapBytes(inner) => (format!("SwapBytes {:?}", expr.ty), vec![inner]),
            ExprKind::ToBytes(inner) => ("ToBytes".to_string(), vec![inner]),
            ExprKind::FromBytes(bytes, at) => (format!("FromBytes {:?}", expr.ty), vec![bytes, at]),
            ExprKind::Raw(op, args) => match op.reaches() {
                None => (format!("{op:?} {:?}", expr.ty), args.iter().collect()),
                Some(_) => (String::new(), args.iter().collect()),
            },
            // Nobody here knows what Godot does.
            ExprKind::Godot(_, args) => (String::new(), args.iter().collect()),
            ExprKind::Up(inner) => return self.value(inner, way),
            ExprKind::Wrapping(op, first, second) => (
                format!("Wrapping {op:?} {:?}", expr.ty),
                vec![first, second],
            ),
            ExprKind::Format(parts) => ("Format".to_string(), parts.iter().collect()),
            // Something new each time.
            ExprKind::Old | ExprKind::Failure => (String::new(), Vec::new()),
            ExprKind::Wait(inner)
            | ExprKind::Cancel(inner)
            | ExprKind::Sleep(inner)
            | ExprKind::Channel(inner)
            | ExprKind::Print(inner) => (String::new(), vec![inner]),
            ExprKind::WaitAtMost(first, second) => (String::new(), vec![first, second]),
        };
        let ways = self.each(&parts, way)?;
        let mut all = Vec::new();
        for (way, values) in ways {
            let value = match name.is_empty() {
                true => self.new_from(&values),
                false => self.made(name.clone(), values),
            };
            all.push((way, value));
        }
        Ok(all)
    }

    /// Puts a `sql"..."` together.
    fn query(&mut self, span: Span, literal: &Literal<'a>, way: Way) -> Tried<Ways> {
        let parts: Vec<&Expr> = literal.parts.iter().map(|(value, _)| *value).collect();
        let mut ways = Vec::new();
        for (way, values) in self.each(&parts, way)? {
            let mut bits = Vec::new();
            let mut is_known = true;
            for (at, text) in literal.texts.iter().enumerate() {
                bits.push(Bit {
                    from: span,
                    at,
                    what: What::Text(text.clone()),
                });
                let Some((value, (_, kind))) = values.get(at).zip(literal.parts.get(at)) else {
                    continue;
                };
                match (kind, &**value) {
                    (Some((kind, is_list)), _) => bits.push(Bit {
                        from: span,
                        at,
                        what: What::Value {
                            kind: kind.clone(),
                            is_list: *is_list,
                            value: Same(value.clone()),
                        },
                    }),
                    (None, Known::Query(more)) if bits.len() + more.len() > MAX_BITS => {
                        return Err(TooMuch);
                    }
                    (None, Known::Query(more)) => bits.extend(more.iter().cloned()),
                    (None, _) => is_known = false,
                }
            }
            let value = match is_known {
                true => self.joined(bits)?,
                false => self.new_from(&values),
            };
            ways.push((way, value));
        }
        Ok(ways)
    }

    fn joined(&mut self, bits: Vec<Bit>) -> Tried<Value> {
        self.count(bits.len())?;
        let letters = bits.iter().map(|bit| match &bit.what {
            What::Text(text) => text.len(),
            What::Value { .. } => 0,
        });
        match letters.sum::<usize>() > MAX_LETTERS {
            true => Err(TooMuch),
            false => Ok(Rc::new(Known::Query(bits))),
        }
    }

    /// The same for a List, or anything else with parts. If there are too many, only where they come from is left.
    fn limited(&mut self, known: Known) -> Value {
        let mut room = MAX_BITS;
        match known.fits(&mut room) {
            true => Rc::new(known),
            false => self.new_from(&[Rc::new(known)]),
        }
    }

    fn one_of(&mut self, expr: &'a Expr, found: &'a Match, way: Way) -> Tried<Ways> {
        if !self.forks.contains(&id(expr)) {
            let mut way = way;
            let value = self.skip(Node::Expr(expr), &mut way);
            return Ok(vec![(way, value)]);
        }
        let mut before = vec![way];
        if let Some(init) = &found.init {
            let mut next = Vec::new();
            for way in before {
                for (mut way, value) in self.value(init, way)? {
                    self.set(&found.place, value, &mut way);
                    next.push(way);
                }
            }
            before = next;
        }
        let ty = self.finder.type_at(self.func, &found.place);
        if !matches!(ty, Type::Enum(_)) {
            return self.one_value_of(found, ty, before);
        }
        let of = Of::Enum(self.finder.variants(ty));
        let mut all = Vec::new();
        for before in before {
            let about = self.read(&before, &found.place);
            let mut left = of.all();
            let mut done: Ways = Vec::new();
            for arm in &found.arms {
                let fits = match arm.fits {
                    Fits::Variant(at) => Numbers::one(at),
                    _ => of.all(),
                };
                let case = Case::new(&about, of, left.and(&fits));
                left = left.without(&fits);
                let Some(mut way) = settle(&before, &case) else {
                    continue;
                };
                for (local, place) in &arm.copies {
                    way.locals[*local] = Some(self.read(&way, place));
                }
                done.extend(self.arm(&arm.body, way)?);
            }
            let (mut ways, values): (Vec<Way>, Vec<Value>) = done.into_iter().unzip();
            only_forks(&before.decisions, &mut ways);
            all.extend(ways.into_iter().zip(values));
        }
        Ok(all)
    }

    /// The same for a `match` on an Int, a String or a Bool, or an `if` that gives a value.
    fn one_value_of(&mut self, found: &'a Match, ty: Type, before: Vec<Way>) -> Tried<Ways> {
        let mut all = Vec::new();
        for before in before {
            let decisions = before.decisions.clone();
            let mut rest = vec![before];
            let mut done: Ways = Vec::new();
            for arm in &found.arms {
                let known = match &arm.fits {
                    Fits::Bool(is) => Some(Known::Bool(*is)),
                    Fits::Int(number) => Some(Known::Int(*number)),
                    Fits::Text(text) => Some(Known::Str(text.clone())),
                    Fits::All | Fits::Variant(_) => None,
                };
                let known = known.map(Rc::new);
                let mut others = Vec::new();
                for way in rest {
                    let (yes, no) = match &known {
                        Some(known) => {
                            let about = self.read(&way, &found.place);
                            let is_this = self.binary(BinOp::Eq, &about, known, ty);
                            self.decide(&is_this, way)
                        }
                        None => (vec![way], Vec::new()),
                    };
                    for way in yes {
                        done.extend(self.arm(&arm.body, way)?);
                    }
                    others.extend(no);
                }
                rest = others;
            }
            let (mut ways, values): (Vec<Way>, Vec<Value>) = done.into_iter().unzip();
            only_forks(&decisions, &mut ways);
            all.extend(ways.into_iter().zip(values));
        }
        Ok(all)
    }

    fn arm(&mut self, body: &'a ArmBody, way: Way) -> Tried<Ways> {
        match body {
            ArmBody::Value(value) => self.value(value, way),
            ArmBody::Block(body) => {
                let unit = Rc::new(Known::Bool(true));
                let ways = self.run(body, vec![way])?.into_iter();
                Ok(ways.map(|way| (way, unit.clone())).collect())
            }
        }
    }

    fn call(&mut self, func: FuncId, args: &'a [Arg], way: Way) -> Tried<Ways> {
        let values = args.iter().map(|arg| match arg {
            Arg::Value(value) | Arg::Mut(value) => value,
        });
        let exprs: Vec<&Expr> = values.collect();
        let name = self.finder.name_in_sql(func);
        let mut all = Vec::new();
        for (mut way, values) in self.each(&exprs, way)? {
            if name == Some("join")
                && let [Known::Query(first), Known::Query(second)] = [&*values[0], &*values[1]]
            {
                if first.len() + second.len() > MAX_BITS {
                    return Err(TooMuch);
                }
                let query = self.joined(first.iter().chain(second).cloned().collect())?;
                all.push((way, query));
                continue;
            }
            let mut is_asked = false;
            for (arg, value) in exprs.iter().zip(&values) {
                is_asked |= self.ask(arg, value, &way)?;
            }
            // It can do anything with this.
            for (arg, value) in args.iter().zip(&values) {
                if let Arg::Mut(target) = arg
                    && let Some(root) = target.root()
                {
                    let old = self.read(&way, &whole(root.local));
                    let from = [&[old, value.clone()], &values[..]].concat();
                    way.locals[root.local] = Some(self.new_from(&from));
                }
            }
            let value = if is_asked {
                // Nobody here knows what is in a database.
                self.new_from(&[])
            } else if self.is_pure(func) {
                self.made(format!("call {func}"), values)
            } else {
                self.new_from(&values)
            };
            all.push((way, value));
        }
        Ok(all)
    }

    /// Notes a query if this is where one gets to a database.
    fn ask(&mut self, place: &'a Expr, value: &Value, way: &Way) -> Tried<bool> {
        if !self.asked.contains_key(&id(place)) {
            return Ok(false);
        }
        let text = match &**value {
            Known::Query(bits) => Some(Text {
                is_certain: way.is_certain(),
                can_be_longer: way.is_longer || self.finder.text(bits).can_be_longer,
                ..self.finder.text(bits)
            }),
            _ => None,
        };
        let known = self.asked.entry(id(place)).or_default();
        match (text, &mut *known) {
            (Some(text), Some(all)) => {
                let same = all.iter_mut().find(|own| own.is_same(&text));
                match same {
                    Some(own) => {
                        let clear = |text: &Text| (text.is_certain, !text.can_be_longer);
                        if clear(&text) > clear(own) {
                            *own = text;
                        }
                    }
                    None => all.push(text),
                }
                if all.len() >= MAX_WAYS {
                    return Err(TooMuch);
                }
            }
            _ => *known = None,
        }
        Ok(true)
    }

    fn method(&mut self, on: Method, base: &'a Expr, values: &[Value], way: &mut Way) -> Value {
        if let (true, Some(root)) = (on.changes(), base.root()) {
            let old = self.read(way, &whole(root.local));
            let is_whole = matches!(&base.kind, ExprKind::Place(place) if place.path.is_empty());
            let new = match (&*old, on) {
                (Known::List(all), Method::Push) if is_whole => {
                    self.limited(Known::List([&all[..], &values[1..]].concat()))
                }
                _ => self.new_from(&[&[old], values].concat()),
            };
            way.locals[root.local] = Some(new);
        }
        match on {
            Method::Len if let Type::Array(id) = base.ty => {
                Rc::new(Known::Int(self.finder.size(id) as i64))
            }
            Method::Len => self.length(&values[0]),
            _ if on.acts() => self.new_from(values),
            _ => self.made(format!("{on:?}"), values.to_vec()),
        }
    }

    fn length(&mut self, of: &Value) -> Value {
        match &**of {
            Known::List(all) => Rc::new(Known::Int(all.len() as i64)),
            _ => self.made("Len".to_string(), vec![of.clone()]),
        }
    }

    /// `ty` is the type of both sides.
    fn binary(&mut self, op: BinOp, first: &Value, second: &Value, ty: Type) -> Value {
        use BinOp::*;
        let is_float = matches!(ty, Type::Float | Type::Float32);
        // What does not fit into one of these is not known here, and neither is their order, if the highest bit
        // is no sign.
        if let Type::Small(of) = ty
            && (!op.is_question() || of == Whole::UInt64 && !matches!(op, Eq | Ne))
        {
            return self.made(
                format!("{op:?} {ty:?}"),
                vec![first.clone(), second.clone()],
            );
        }
        match op {
            Ne => return not(&self.binary(Eq, first, second, ty)),
            Gt => return self.binary(Lt, second, first, ty),
            // Only numbers that are none are neither less nor more.
            Ge if !is_float => return not(&self.binary(Lt, first, second, ty)),
            Le if !is_float => return not(&self.binary(Lt, second, first, ty)),
            _ => {}
        }
        if let (Eq, Some(fields)) = (op, self.finder.fields(ty)) {
            return self.is_same(first, second, &fields);
        }
        if let (Eq, Known::Int(_) | Known::Str(_)) = (op, &**first)
            && !matches!(**second, Known::Int(_) | Known::Str(_))
        {
            return self.binary(Eq, second, first, ty);
        }
        let known = match (op, &**first, &**second) {
            (Add, Known::Int(a), Known::Int(b)) => a.checked_add(*b).map(Known::Int),
            (Add, _, Known::Int(0)) => return first.clone(),
            (Sub, Known::Int(a), Known::Int(b)) => a.checked_sub(*b).map(Known::Int),
            (Mul, Known::Int(a), Known::Int(b)) => a.checked_mul(*b).map(Known::Int),
            (Lt, Known::Int(a), Known::Int(b)) => Some(Known::Bool(a < b)),
            (Eq, Known::Int(a), Known::Int(b)) => Some(Known::Bool(a == b)),
            (Eq, Known::Str(a), Known::Str(b)) => Some(Known::Bool(a == b)),
            (Eq, Known::Bool(is), _) => {
                return if *is { second.clone() } else { not(second) };
            }
            (Eq, _, Known::Bool(is)) => return if *is { first.clone() } else { not(first) },
            (Eq, Known::Variant(a, x), Known::Variant(b, y))
                if a != b || x.is_empty() && y.is_empty() =>
            {
                Some(Known::Bool(a == b))
            }
            (Eq, Known::Variant(at, values), _) if values.is_empty() => {
                Some(self.is_variant(second, *at, ty))
            }
            (Eq, _, Known::Variant(at, values)) if values.is_empty() => {
                Some(self.is_variant(first, *at, ty))
            }
            (Eq, _, Known::Str(text)) => {
                let known = self.texts.iter().position(|own| own == text);
                let number = known.unwrap_or(self.texts.len());
                if known.is_none() {
                    self.texts.push(text.clone());
                }
                Some(Known::Is(Case::new(first, Of::Text, Numbers::one(number))))
            }
            (Eq, _, Known::Int(number)) => Some(is_in(first, Numbers::from(*number, *number))),
            (Lt, _, Known::Int(number)) => Some(is_in(first, Numbers::below(*number))),
            (Lt, Known::Int(number), _) => Some(is_in(second, Numbers::above(*number))),
            _ => None,
        };
        match known {
            Some(known) => Rc::new(known),
            None if op == Eq && !is_float && first == second => Rc::new(Known::Bool(true)),
            None => self.made(format!("{op:?}"), vec![first.clone(), second.clone()]),
        }
    }

    /// Whether two structs with these fields are equal.
    fn is_same(&mut self, first: &Value, second: &Value, fields: &[Type]) -> Value {
        let mut open = Vec::new();
        for (at, &ty) in fields.iter().enumerate() {
            let step = Step::Field(at);
            let same = self.binary(BinOp::Eq, &part(first, step), &part(second, step), ty);
            match *same {
                Known::Bool(true) => {}
                Known::Bool(false) => return same,
                _ => open.push(same),
            }
        }
        let all = open
            .into_iter()
            .reduce(|all, same| self.made("And".to_string(), vec![all, same]));
        all.unwrap_or_else(|| Rc::new(Known::Bool(true)))
    }

    fn is_variant(&self, value: &Value, at: usize, ty: Type) -> Known {
        let of = Of::Enum(self.finder.variants(ty));
        Known::Is(Case::new(value, of, Numbers::one(at)))
    }

    fn is_pure(&mut self, func: FuncId) -> bool {
        if let Some(is_pure) = self.is_pure.get(&func) {
            return *is_pure;
        }
        let is_pure = self.finder.gives_the_same(func);
        self.is_pure.insert(func, is_pure);
        is_pure
    }

    fn is_literal(&self, expr: &Expr) -> bool {
        matches!(&expr.kind, ExprKind::Call(func, _) if self.finder.name_in_sql(*func) == Some("new"))
    }

    fn literal(&mut self, expr: &'a Expr) -> Option<Rc<Literal<'a>>> {
        if !self.is_literal(expr) {
            return None;
        }
        if let Some(literal) = self.literals.get(&id(expr)) {
            return Some(literal.clone());
        }
        let literal = Rc::new(self.finder.literal(expr)?);
        self.literals.insert(id(expr), literal.clone());
        Some(literal)
    }

    // Values.

    fn read(&self, way: &Way, place: &Place) -> Value {
        let own = || Rc::new(Known::Free(1 + place.local));
        let value = way.locals[place.local].clone().unwrap_or_else(own);
        let mut steps = place.path.iter();
        steps
            .by_ref()
            .fold(value, |value, step| part(&value, *step))
    }

    fn set(&mut self, place: &Place, value: Value, way: &mut Way) {
        if place.path.is_empty() {
            way.locals[place.local] = Some(value);
            return;
        }
        let old = self.read(way, &whole(place.local));
        let new = match (&*old, &place.path[..]) {
            (Known::Struct(fields), [Step::Field(at)]) => {
                let mut fields = fields.clone();
                fields[*at] = value;
                self.limited(Known::Struct(fields))
            }
            (_, path) => self.made(format!("with {path:?}"), vec![old.clone(), value]),
        };
        way.locals[place.local] = Some(new);
    }

    /// Something that nobody knows, but that has to do with these.
    fn new_from(&mut self, values: &[Value]) -> Value {
        let new = Rc::new(Known::Free(self.next));
        self.next += 1;
        let mut from: Vec<Value> = Vec::new();
        for value in values {
            for leaf in leaves(value, None) {
                if !from.contains(&leaf.value) {
                    from.push(leaf.value);
                }
            }
        }
        if from.is_empty() {
            return new;
        }
        if from.len() > MAX_PARTS {
            from = vec![Rc::new(Known::Free(0))];
        }
        from.push(new);
        Rc::new(Known::Made("something".to_string(), from))
    }

    fn made(&mut self, name: String, values: Vec<Value>) -> Value {
        let mut room = MAX_PARTS;
        match values.iter().all(|value| value.fits(&mut room)) {
            true => Rc::new(Known::Made(name, values)),
            false => self.new_from(&values),
        }
    }
}

/// The address of an expression, which says which one it is.
pub fn id(expr: &Expr) -> usize {
    expr as *const Expr as usize
}

fn id_of(stmt: &Stmt) -> usize {
    stmt as *const Stmt as usize
}

fn whole(local: LocalId) -> Place {
    Place {
        local,
        path: Vec::new(),
        alias: None,
    }
}

pub fn gives_the_same(native: Native) -> bool {
    native.effects().is_empty() && !native.can_wait() && native != Native::Now
}
