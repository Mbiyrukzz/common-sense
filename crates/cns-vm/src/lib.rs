//! CSVM: runs verified bytecode.
//!
//! The interpreter contains no unsafe code. Registers are checked to exist, and
//! objects to be of the right kind, but verification guarantees that this never
//! fails. What a word is does not even get checked, see [`Word`].

mod calendar;
mod decimal;
mod heap;
mod json;
mod native;
mod text;
mod word;

use std::cmp::Ordering;
use std::fmt;
use std::io::{self, Write};
use std::rc::Rc;

use cns_bytecode::{
    ArgsIdx, Collection, Const, Decimal, Files, Function, Instr, Module, Pos, Reg, Ty,
    VerifiedModule,
};

pub use calendar::parse_time;
use heap::{Given, Key, List, Map, Meter, Object, Slot, Text, give, object};
use native::Room;
use word::Word;

/// Bounds on what a program may use.
#[derive(Clone, Debug)]
pub struct Limits {
    /// How many calls may be active at once.
    pub max_calls: usize,
    /// How many registers all active calls may use together.
    pub max_registers: usize,
    /// The longest string a program may build, in bytes.
    pub max_string: usize,
    /// How many bytes all strings, lists and maps may use together. Counted
    /// roughly, as the exact size depends on the allocator.
    pub max_memory: usize,
    /// How many calls and backward jumps may be made in total. This bounds
    /// running time, since code cannot repeat without one of them, and what a
    /// single instruction does is bounded by the memory. Sorting is not, as many
    /// elements can share one long string, so its comparisons count as well.
    pub budget: Option<u64>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_calls: 200_000,
            max_registers: 4_000_000,
            max_string: 64 << 20,
            max_memory: 1 << 30,
            budget: None,
        }
    }
}

/// What a program can reach outside of the VM. Whoever runs it decides what that
/// is, so that a run can be repeated exactly.
pub struct Host<'a> {
    pub out: &'a mut dyn Write,
    /// Gives the time, in microseconds since the start of 1970 in UTC.
    pub clock: &'a dyn Fn() -> i64,
}

/// Why a program was stopped.
#[derive(Debug)]
pub enum TrapKind {
    IntegerOverflow,
    DivideByZero,
    StackOverflow,
    NotAnInt,
    StringTooLong,
    BudgetSpent,
    Output(io::Error),
    NoSuchPosition { at: i64, len: usize },
    NoSuchKey,
    OutOfMemory,
    NoSuchSlice { start: i64, end: i64, len: usize },
    EmptyPattern,
    DecimalOverflow,
    NoSuchPlaces { places: i64 },
    NoSuchDate { year: i64, month: i64, day: i64 },
    OutOfCalendar,
}

impl TrapKind {
    pub fn code(&self) -> &'static str {
        match self {
            TrapKind::IntegerOverflow => "R0001",
            TrapKind::DivideByZero => "R0002",
            TrapKind::StackOverflow => "R0003",
            TrapKind::NotAnInt => "R0004",
            TrapKind::StringTooLong => "R0005",
            TrapKind::BudgetSpent => "R0006",
            TrapKind::Output(_) => "R0007",
            TrapKind::NoSuchPosition { .. } => "R0008",
            TrapKind::NoSuchKey => "R0009",
            TrapKind::OutOfMemory => "R0010",
            TrapKind::NoSuchSlice { .. } => "R0011",
            TrapKind::EmptyPattern => "R0012",
            TrapKind::DecimalOverflow => "R0013",
            TrapKind::NoSuchPlaces { .. } => "R0014",
            TrapKind::NoSuchDate { .. } => "R0015",
            TrapKind::OutOfCalendar => "R0016",
        }
    }
}

impl fmt::Display for TrapKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TrapKind::IntegerOverflow => "the result does not fit in an Int",
            TrapKind::DivideByZero => "division by zero",
            TrapKind::StackOverflow => "too many nested calls",
            TrapKind::NotAnInt => "this number does not fit in an Int",
            TrapKind::StringTooLong => "string is too long",
            TrapKind::BudgetSpent => "execution budget is spent",
            TrapKind::Output(error) => return write!(f, "cannot write output: {error}"),
            TrapKind::NoSuchPosition { at, len } => {
                let plural = if *len == 1 { "" } else { "s" };
                return write!(f, "no element {at} in a List of {len} element{plural}");
            }
            TrapKind::NoSuchKey => "the Map does not have this key",
            TrapKind::OutOfMemory => "the program needs more memory than it may use",
            TrapKind::NoSuchSlice { start, end, len } => {
                let plural = if *len == 1 { "" } else { "s" };
                return write!(
                    f,
                    "cannot take {start} to {end} out of a String of {len} character{plural}"
                );
            }
            TrapKind::EmptyPattern => "the String to look for is empty",
            TrapKind::DecimalOverflow => "the result has too many digits for a Decimal",
            TrapKind::NoSuchPlaces { places } => {
                let most = Decimal::DIGITS;
                return write!(
                    f,
                    "cannot round to {places} decimals, only to 0 up to {most}"
                );
            }
            TrapKind::NoSuchDate { year, month, day } => {
                return write!(
                    f,
                    "there is no day {day} of month {month} in the year {year}"
                );
            }
            TrapKind::OutOfCalendar => "the result is not in the years 1 to 9999",
        })
    }
}

/// A program that was stopped, and where.
#[derive(Debug)]
pub struct Trap {
    pub kind: TrapKind,
    /// The active calls, innermost first.
    pub trace: Vec<Location>,
}

#[derive(Debug)]
pub struct Location {
    pub func: String,
    /// The name of the file the function is in.
    pub source: String,
    /// Missing if the bytecode has no debug info.
    pub pos: Option<Pos>,
}

/// Runs a program from its entry function until it finishes or traps.
pub fn run(module: &VerifiedModule, limits: &Limits, host: Host) -> Result<(), Trap> {
    let module = module.module();
    let meter = Meter::new(limits.max_memory);
    let start = |kind| Trap {
        kind,
        trace: Vec::new(),
    };
    let strings = module.consts.iter().map(|value| string(value, &meter));
    let empty = module.collections.iter().map(|ty| empty(ty, &meter));
    let vm = Vm {
        funcs: &module.funcs,
        collections: &module.collections,
        numbers: module.consts.iter().map(number).collect(),
        strings: strings.collect::<Result<_, _>>().map_err(start)?,
        empty: empty.collect::<Result<_, _>>().map_err(start)?,
        meter: Rc::clone(&meter),
        limits,
        words: Vec::new(),
        objects: Vec::new(),
        callers: Vec::new(),
        budget: limits.budget.unwrap_or(u64::MAX),
        host,
    };
    vm.run(&module.funcs[module.entry.idx()])
        .map_err(|stop| stop.trap(module))
}

/// Like a `Trap`, but with the active calls as the VM knows them.
struct Stop<'m> {
    kind: TrapKind,
    /// Each function, and the instruction after the one it is at.
    calls: Vec<(&'m Function, usize)>,
}

impl Stop<'_> {
    fn trap(self, module: &Module) -> Trap {
        let calls = self.calls.into_iter();
        let trace = calls.map(|(func, pc)| Location {
            func: func.name.clone(),
            source: module.sources[func.source as usize].clone(),
            pos: func.debug.get(pc - 1).copied(),
        });
        Trap {
            kind: self.kind,
            trace: trace.collect(),
        }
    }
}

fn number(value: &Const) -> Word {
    match value {
        Const::Int(n) => (*n).into(),
        Const::Float(f) => (*f).into(),
        Const::Str(_) => Word::EMPTY,
    }
}

fn string(value: &Const, meter: &Rc<Meter>) -> Result<Slot, TrapKind> {
    Ok(match value {
        Const::Str(s) => Object::Text(Text::new(s.clone(), meter)?).into(),
        _ => None,
    })
}

fn empty(ty: &Collection, meter: &Rc<Meter>) -> Result<Slot, TrapKind> {
    let width = ty.parts().count();
    Ok(match ty {
        Collection::List(_) => Object::List(List::new(width, meter)?).into(),
        Collection::Map { .. } => Object::Map(Box::new(Map::new(width, meter)?)).into(),
    })
}

/// What to restore when a call returns.
struct Caller<'m> {
    func: &'m Function,
    pc: usize,
    /// Where the caller wants the results.
    results: ArgsIdx,
}

struct Vm<'m, 'o> {
    funcs: &'m [Function],
    collections: &'m [Collection],
    /// The constants that are numbers. The others are `EMPTY` here.
    numbers: Vec<Word>,
    /// The constants that are strings. The others are `None` here.
    strings: Vec<Slot>,
    /// An empty collection of each type. All new ones start as a copy, which
    /// allocates nothing until something is added.
    empty: Vec<Slot>,
    meter: Rc<Meter>,
    limits: &'m Limits,
    /// The word registers of every active call, one window after another.
    /// Behind these is whatever earlier calls left.
    words: Vec<Word>,
    /// The same for objects. Behind the windows there is always `None`, as
    /// each call frees its own when it returns.
    objects: Vec<Slot>,
    callers: Vec<Caller<'m>>,
    budget: u64,
    host: Host<'o>,
}

impl<'m> Vm<'m, '_> {
    fn run(mut self, entry: &'m Function) -> Result<(), Stop<'m>> {
        // The state every instruction needs is kept in local variables, which
        // the compiler can hold in machine registers.
        let mut func = entry;
        // The next instruction.
        let mut pc = 0;
        // Where the current call's registers start.
        let mut base = Files::<usize>::default();
        self.reserve(func.regs.count());
        let mut regs = &mut self.words[..];
        let mut objs = &mut self.objects[..];

        macro_rules! trap {
            ($kind:expr) => {
                return Err(self.stop($kind, func, pc))
            };
        }
        macro_rules! attempt {
            ($result:expr) => {
                match $result {
                    Ok(value) => value,
                    Err(kind) => trap!(kind),
                }
            };
        }
        macro_rules! spend {
            ($amount:expr) => {
                match self.budget.checked_sub($amount) {
                    Some(left) => self.budget = left,
                    None => trap!(TrapKind::BudgetSpent),
                }
            };
        }
        macro_rules! jump {
            ($to:expr) => {{
                let to = $to.idx();
                if to < pc {
                    spend!(1);
                }
                pc = to;
            }};
        }
        // `dst = a op b` for words, with operands of the given type.
        macro_rules! binary {
            ($dst:expr, $a:expr, $b:expr, $get:ident, $op:expr) => {{
                let (a, b) = (regs[$a.w()].$get(), regs[$b.w()].$get());
                regs[$dst.w()] = $op(a, b).into();
            }};
        }
        // Like `binary` for Ints, but the operation may overflow.
        macro_rules! checked {
            ($dst:expr, $a:expr, $b:expr, $op:expr) => {{
                let (a, b) = (regs[$a.w()].int(), regs[$b.w()].int());
                match $op(a, b) {
                    Some(n) => regs[$dst.w()] = Word::from(n),
                    None => trap!(TrapKind::IntegerOverflow),
                }
            }};
        }

        loop {
            let instr = func.code[pc];
            pc += 1;
            match instr {
                Instr::Copy { dst, src } => regs[dst.w()] = regs[src.w()],
                Instr::LoadConst { dst, value } => regs[dst.w()] = self.numbers[value.idx()],
                Instr::LoadInt { dst, value } => regs[dst.w()] = i64::from(value).into(),
                Instr::LoadBool { dst, value } => regs[dst.w()] = value.into(),
                Instr::LoadStr { dst, value } => {
                    objs[dst.o()] = self.strings[value.idx()].clone();
                }
                Instr::Share { dst, src } => objs[dst.o()] = objs[src.o()].clone(),
                Instr::Move { dst, src } => {
                    let object = objs[src.o()].take();
                    objs[dst.o()] = object;
                }
                Instr::Clear { reg } => objs[reg.o()] = None,

                Instr::AddInt { dst, a, b } => checked!(dst, a, b, i64::checked_add),
                Instr::SubInt { dst, a, b } => checked!(dst, a, b, i64::checked_sub),
                Instr::MulInt { dst, a, b } => checked!(dst, a, b, i64::checked_mul),
                Instr::DivInt { dst, a, b } => {
                    if regs[b.w()].int() == 0 {
                        trap!(TrapKind::DivideByZero);
                    }
                    checked!(dst, a, b, i64::checked_div);
                }
                Instr::RemInt { dst, a, b } => {
                    if regs[b.w()].int() == 0 {
                        trap!(TrapKind::DivideByZero);
                    }
                    // Wrapping only matters for MIN % -1, where 0 is correct.
                    binary!(dst, a, b, int, i64::wrapping_rem);
                }
                Instr::NegInt { dst, src } => match regs[src.w()].int().checked_neg() {
                    Some(n) => regs[dst.w()] = n.into(),
                    None => trap!(TrapKind::IntegerOverflow),
                },

                Instr::AddFloat { dst, a, b } => binary!(dst, a, b, float, |a, b| a + b),
                Instr::SubFloat { dst, a, b } => binary!(dst, a, b, float, |a, b| a - b),
                Instr::MulFloat { dst, a, b } => binary!(dst, a, b, float, |a, b| a * b),
                Instr::DivFloat { dst, a, b } => binary!(dst, a, b, float, |a, b| a / b),
                Instr::RemFloat { dst, a, b } => binary!(dst, a, b, float, |a, b| a % b),
                Instr::NegFloat { dst, src } => {
                    regs[dst.w()] = (-regs[src.w()].float()).into();
                }

                Instr::EqInt { dst, a, b } => binary!(dst, a, b, int, |a, b| a == b),
                Instr::LtInt { dst, a, b } => binary!(dst, a, b, int, |a, b| a < b),
                Instr::LeInt { dst, a, b } => binary!(dst, a, b, int, |a, b| a <= b),
                Instr::EqFloat { dst, a, b } => binary!(dst, a, b, float, |a, b| a == b),
                Instr::LtFloat { dst, a, b } => binary!(dst, a, b, float, |a, b| a < b),
                Instr::LeFloat { dst, a, b } => binary!(dst, a, b, float, |a, b| a <= b),
                Instr::EqBool { dst, a, b } => binary!(dst, a, b, bool, |a, b| a == b),
                Instr::EqStr { dst, a, b } => {
                    let same = object(&objs[a.o()]).str() == object(&objs[b.o()]).str();
                    regs[dst.w()] = same.into();
                }
                Instr::LtStr { dst, a, b } => {
                    regs[dst.w()] = compare(objs, a, b).is_lt().into();
                }
                Instr::LeStr { dst, a, b } => {
                    regs[dst.w()] = compare(objs, a, b).is_le().into();
                }
                Instr::Not { dst, src } => regs[dst.w()] = (!regs[src.w()].bool()).into(),

                Instr::IntToFloat { dst, src } => {
                    regs[dst.w()] = (regs[src.w()].int() as f64).into();
                }
                Instr::FloatToInt { dst, src } => {
                    let value = regs[src.w()].float().trunc();
                    // Both bounds are exact powers of two, and NaN fails both.
                    if !(value >= i64::MIN as f64 && value < -(i64::MIN as f64)) {
                        trap!(TrapKind::NotAnInt);
                    }
                    regs[dst.w()] = (value as i64).into();
                }
                Instr::Format { dst, args, count } => {
                    let args = &func.args[args.idx()..][..count.into()];
                    let max = self.limits.max_string;
                    let text = attempt!(format(args, func, regs, objs, max));
                    let text = attempt!(Text::new(text, &self.meter));
                    objs[dst.o()] = Object::Text(text).into();
                }

                Instr::Jump { to } => jump!(to),
                Instr::JumpIf { cond, to } => {
                    if regs[cond.w()].bool() {
                        jump!(to);
                    }
                }
                Instr::JumpIfNot { cond, to } => {
                    if !regs[cond.w()].bool() {
                        jump!(to);
                    }
                }
                Instr::Call {
                    func: callee,
                    args,
                    results,
                } => {
                    spend!(1);
                    let callee = &self.funcs[callee.idx()];
                    let own = func.regs.count();
                    let next = Files {
                        words: base.words + own.words,
                        objects: base.objects + own.objects,
                    };
                    let needed = callee.regs.count();
                    let end = Files {
                        words: next.words + needed.words,
                        objects: next.objects + needed.objects,
                    };
                    // The entry function is not in `callers`, hence the + 1.
                    if self.callers.len() + 1 >= self.limits.max_calls
                        || end.total() > self.limits.max_registers
                    {
                        trap!(TrapKind::StackOverflow);
                    }
                    if end.words > self.words.len() || end.objects > self.objects.len() {
                        self.reserve(end);
                    }
                    let args = &func.args[args.idx()..];
                    let words = usize::from(callee.params.words);
                    let (from, to) = self.words[base.words..].split_at_mut(own.words);
                    if cfg!(debug_assertions) {
                        to[..needed.words].fill(Word::EMPTY);
                    }
                    for (to, arg) in to.iter_mut().zip(&args[..words]) {
                        *to = from[arg.w()];
                    }
                    if callee.params.objects > 0 {
                        let args = &args[words..][..callee.params.objects.into()];
                        let (from, to) = self.objects[base.objects..].split_at_mut(own.objects);
                        for (to, arg) in to.iter_mut().zip(args) {
                            *to = give(&mut from[arg.o()]);
                        }
                    }
                    self.callers.push(Caller { func, pc, results });
                    func = callee;
                    pc = 0;
                    base = next;
                    regs = &mut self.words[base.words..];
                    objs = &mut self.objects[base.objects..];
                }
                Instr::Return { values } => {
                    let Some(caller) = self.callers.pop() else {
                        return Ok(());
                    };
                    let count = func.results.count();
                    let own = caller.func.regs.count();
                    let values = &func.args[values.idx()..][..count.total()];
                    let targets = &caller.func.args[caller.results.idx()..][..count.total()];
                    base = Files {
                        words: base.words - own.words,
                        objects: base.objects - own.objects,
                    };
                    let (to, from) = self.words[base.words..].split_at_mut(own.words);
                    for (value, target) in values.iter().zip(targets).take(count.words) {
                        to[target.w()] = from[value.w()];
                    }
                    let held = func.regs.objects.len();
                    if held > 0 {
                        let (to, from) = self.objects[base.objects..].split_at_mut(own.objects);
                        for (value, target) in values.iter().zip(targets).skip(count.words) {
                            to[target.o()] = from[value.o()].clone();
                        }
                        // Frees everything the call still held.
                        from[..held].fill(None);
                    }
                    func = caller.func;
                    pc = caller.pc;
                    regs = &mut self.words[base.words..];
                    objs = &mut self.objects[base.objects..];
                }

                Instr::Print { src } => {
                    let max = usize::MAX;
                    let mut text = attempt!(format(&[src], func, regs, objs, max));
                    text.push('\n');
                    if let Err(error) = self.host.out.write_all(text.as_bytes()) {
                        trap!(TrapKind::Output(error));
                    }
                }

                Instr::Native {
                    func: function,
                    args,
                    results,
                } => {
                    let room = Room {
                        meter: &self.meter,
                        max: self.limits.max_string,
                        clock: self.host.clock,
                    };
                    attempt!(native::call(
                        function, args, results, func, regs, objs, room
                    ));
                }
                Instr::Sort { list } => {
                    // About how many comparisons it takes.
                    let len = object(&objs[list.o()]).len() as u64;
                    spend!(len * u64::from(len.checked_ilog2().unwrap_or(0)));
                    attempt!(sort(list, func, objs, self.collections));
                }

                _ => attempt!(collection(instr, func, regs, objs, &self.empty)),
            }
        }
    }

    /// Makes room for this many registers in total.
    #[cold]
    #[inline(never)]
    fn reserve(&mut self, needed: Files<usize>) {
        // Growing in large steps keeps the average cost low.
        let size = |needed: usize, now: usize| match needed > now {
            true => needed.max(2 * now),
            false => now,
        };
        let words = size(needed.words, self.words.len());
        self.words.resize(words, Word::EMPTY);
        let objects = size(needed.objects, self.objects.len());
        self.objects.resize(objects, None);
    }

    #[cold]
    fn stop(&self, kind: TrapKind, func: &'m Function, pc: usize) -> Stop<'m> {
        let callers = self.callers.iter().rev().map(|c| (c.func, c.pc));
        let calls = std::iter::once((func, pc)).chain(callers).collect();
        Stop { kind, calls }
    }
}

/// Joins the text forms of registers, up to `max` bytes.
fn format(
    args: &[Reg],
    func: &Function,
    regs: &[Word],
    objs: &[Slot],
    max: usize,
) -> Result<String, TrapKind> {
    let mut text = String::new();
    for &arg in args {
        match arg.is_object() {
            true => text.push_str(object(&objs[arg.o()]).str()),
            false => regs[arg.w()].append_to(func.regs.words[arg.w()], &mut text),
        }
        if text.len() > max {
            return Err(TrapKind::StringTooLong);
        }
    }
    Ok(text)
}

/// How two strings are ordered.
#[inline(never)]
fn compare(objs: &[Slot], a: Reg, b: Reg) -> Ordering {
    object(&objs[a.o()]).str().cmp(object(&objs[b.o()]).str())
}

/// Sorts the list in a register. Kept out of the main loop, which gets slower if
/// it has much code in it.
#[inline(never)]
fn sort(
    list: Reg,
    func: &Function,
    objs: &mut [Slot],
    collections: &[Collection],
) -> Result<(), TrapKind> {
    let Ty::Collection(idx) = func.regs.objects[list.o()] else {
        unreachable!("verified to be a collection");
    };
    heap::list_mut(&mut objs[list.o()])?.sort(collections[idx.idx()].parts());
    Ok(())
}

/// Runs one of the instructions for lists and maps.
#[inline(always)]
fn collection(
    instr: Instr,
    func: &Function,
    regs: &mut [Word],
    objs: &mut [Slot],
    empties: &[Slot],
) -> Result<(), TrapKind> {
    let empty = |reg: Reg| match func.regs.objects[reg.o()] {
        Ty::Collection(ty) => &empties[ty.idx()],
        _ => unreachable!("verified to be a collection"),
    };
    let key = |reg: Reg, regs: &[Word], objs: &[Slot]| match reg.is_object() {
        false => Key::Word(regs[reg.w()]),
        true => Key::Text(objs[reg.o()].clone().expect("verified to be written")),
    };
    // Changes the collection in a register, using the values in others. It is
    // taken out meanwhile, as they are all in the same slice.
    macro_rules! change {
        ($reg:expr, $values:expr, $change:expr) => {{
            let mut target = objs[$reg.o()].take();
            let width = object(&target).width().total();
            let given = Given {
                words: regs,
                objects: objs,
                regs: &func.args[$values.idx()..][..width],
            };
            let result = $change(&mut target, given);
            objs[$reg.o()] = target;
            result?;
        }};
    }
    match instr {
        Instr::New { dst } => objs[dst.o()] = empty(dst).clone(),
        Instr::Len { dst, src } => {
            regs[dst.w()] = (object(&objs[src.o()]).len() as i64).into();
        }
        Instr::Find { dst, from, key: by } => {
            let found = match object(&objs[from.o()]) {
                // The key of a list is the position.
                list @ Object::List(_) => {
                    let at = regs[by.w()].int();
                    if list.has(at) { at } else { -1 }
                }
                // No collection comes close to that many elements.
                map => match map.map().find(&key(by, regs, objs)) {
                    Some(at) => at as i64,
                    None => -1,
                },
            };
            regs[dst.w()] = found.into();
        }
        Instr::Locate { dst, map, key: by } => {
            let map = object(&objs[map.o()]).map();
            let Some(at) = map.find(&key(by, regs, objs)) else {
                return Err(TrapKind::NoSuchKey);
            };
            regs[dst.w()] = (at as i64).into();
        }
        Instr::Get {
            dst,
            from,
            at,
            part,
        } => {
            let at = regs[at.w()].int();
            regs[dst.w()] = object(&objs[from.o()]).word(at, part)?;
        }
        Instr::GetObject {
            dst,
            from,
            at,
            part,
        } => {
            let at = regs[at.w()].int();
            let found = object(&objs[from.o()]).object(at, part)?.clone();
            objs[dst.o()] = found;
        }
        Instr::Take {
            dst,
            from,
            at,
            part,
        } => {
            let at = regs[at.w()].int();
            let part = heap::object_mut(&mut objs[from.o()], at, part)?;
            let taken = std::mem::replace(part, empty(dst).clone());
            objs[dst.o()] = taken;
        }
        Instr::Set { to, at, part, src } => {
            let at = regs[at.w()].int();
            *heap::word_mut(&mut objs[to.o()], at, part)? = regs[src.w()];
        }
        Instr::SetObject { to, at, part, src } => {
            let at = regs[at.w()].int();
            let value = give(&mut objs[src.o()]);
            *heap::object_mut(&mut objs[to.o()], at, part)? = value;
        }
        Instr::Push { list, values } => {
            change!(list, values, |list, given| heap::list_mut(list)?
                .push(given));
        }
        Instr::Insert { list, at, values } => {
            let at = regs[at.w()].int();
            change!(list, values, |list, given| heap::list_mut(list)?
                .insert(at, given));
        }
        Instr::Put {
            map,
            key: by,
            values,
        } => {
            let key = key(by, regs, objs);
            change!(map, values, |map, given| heap::map_mut(map)?
                .put(key, given));
        }
        Instr::Remove { from, at } => {
            let at = regs[at.w()].int();
            heap::remove(&mut objs[from.o()], at)?;
        }
        Instr::Keys { dst, map } => {
            let width = object(empty(dst)).width();
            let keys = object(&objs[map.o()]).map().keys(width)?;
            objs[dst.o()] = Object::List(keys).into();
        }
        Instr::Values { dst, map } => {
            let values = object(&objs[map.o()]).map().values()?;
            objs[dst.o()] = Object::List(values).into();
        }
        _ => unreachable!("handled by the main loop"),
    }
    Ok(())
}
