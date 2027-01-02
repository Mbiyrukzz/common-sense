//! CSVM: runs verified bytecode.
//!
//! The interpreter contains no unsafe code. Registers are checked to exist, and
//! objects to be of the right kind, but verification guarantees that this never
//! fails. What a word is does not even get checked, see [`Word`].

pub mod bytes;
pub mod calendar;
mod channel;
mod clock;
mod database_faults;
pub mod databases;
pub mod decimal;
pub mod devices;
mod disk;
mod faults;
pub mod floats;
mod heap;
pub mod http;
mod input;
pub mod json;
mod memory;
mod native;
mod network;
mod outside;
pub mod pack;
mod random;
mod report;
pub mod requests;
pub mod schedule;
mod tasks;
pub mod text;
mod values;
mod word;

use std::cmp::Ordering;
use std::fmt;
use std::io::{self, Write};
use std::rc::Rc;

use cns_bytecode::whole::{Wrong, round};
use cns_bytecode::{
    ArgsIdx, Collection, Const, ConstIdx, Decimal, Effect, Files, FuncIdx, Function, Instr, Module,
    Reg, Ty, VerifiedModule, Whole,
};

pub use calendar::{http_time, parse_date, parse_time, time_text};
use channel::Channel;
pub use clock::{Clock, SimulatedClock};
pub use cns_bytecode::Pos;
pub use database_faults::DatabasesWithFaults;
use databases::Link;
pub use databases::{Answer, Databases, Done, NoDatabases, Query, Refused, SqlError, Value, Wants};
use devices::Devices;
pub use disk::{Disk, FileError, NoDisk, read_bytes, read_text};
pub use faults::Line;
use heap::{Given, Handle, Key, List, Map, Meter, Object, Slot, Text, give, object};
pub use heap::{float_order, part_of_list};
pub use http::{
    Address, Headers, MAX_ANSWER_HEAD, MAX_HEAD, Request, Response, SendError,
    is_about_the_message, is_header_name, is_method, wrong_in_header,
};
pub use input::{Input, NoInput, NoLine};
use memory::Memory;
pub use memory::{WrongMemory, moved};
use native::Room;
pub use network::{Event, Listen, Network, NoNetwork, Outgoing, SimulatedNetwork};
pub use random::Random;
pub use report::{LISTENING, TRACE_ENDS, answering, call_lines, place};
use requests::Requests;
use tasks::{At, Pause, Stack, Tasks};
use word::Word;
pub use word::{append_float, append_float32};

/// Bounds on what a program may use.
#[derive(Clone, Debug)]
pub struct Limits {
    /// How many calls may be active at once, in all tasks together.
    pub max_calls: usize,
    /// How many registers all active calls may use together.
    pub max_registers: usize,
    /// How many tasks there may be at once, besides the first one.
    pub max_tasks: usize,
    /// The longest string a program may build, in bytes.
    pub max_string: usize,
    /// How many bytes all strings, lists, maps and channels may use together. Counted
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
            max_tasks: 100_000,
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
    pub clock: &'a dyn Clock,
    pub disk: &'a dyn Disk,
    pub network: &'a dyn Network,
    /// Unlike the others, what a program has of a database can tell when it is gone.
    pub databases: Rc<dyn Databases>,
    /// The environment variables, by their names.
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// What comes after the name of the program.
    pub args: &'a [String],
    pub input: &'a dyn Input,
    /// What to do with an error in the answer to a request. All others go on after
    /// that. Without this, it stops the program like any other error.
    pub failed: Option<&'a mut dyn FnMut(&Trap)>,
    /// Which order tasks take turns in. Without a seed it is first come, first
    /// served. With one it is random, but always the same for this seed.
    pub seed: Option<u64>,
}

/// Why a program was stopped.
#[derive(Debug)]
pub enum TrapKind {
    IntegerOverflow,
    DivideByZero,
    StackOverflow,
    NotAnInt,
    StringTooLong,
    BytesTooLong,
    BudgetSpent,
    Output(io::Error),
    NoSuchPosition {
        at: i64,
        len: usize,
    },
    NoSuchKey,
    OutOfMemory,
    NoSuchSlice {
        start: i64,
        end: i64,
        len: usize,
    },
    /// The same for a List.
    NoSuchPart {
        start: i64,
        end: i64,
        len: i64,
    },
    /// The same for Bytes, and for one of them.
    NoSuchBytes {
        start: i64,
        end: i64,
        len: usize,
    },
    NoSuchByte {
        at: i64,
        len: usize,
    },
    EmptyPattern,
    DecimalOverflow,
    NoSuchPlaces {
        places: i64,
    },
    NoSuchDate {
        year: i64,
        month: i64,
        day: i64,
    },
    OutOfCalendar,
    Stuck,
    ChannelClosed,
    TooManyTasks,
    NoSuchSize {
        size: i64,
    },
    NoSuchLimit {
        limit: i64,
    },
    /// With the text of the condition.
    NotTrue(String),
    /// By `?` in a test. Says what gives no value, and what is there instead.
    NoValue(String),
    /// A part of a request or response that cannot be. Says which, and why.
    NotHttp(String),
    /// A Float that a Json cannot hold.
    NotInJson {
        value: f64,
    },
    NoSuchExitCode {
        code: i64,
    },
    /// The same as the first ones, for a type of whole numbers that is not Int.
    Whole(Wrong),
    /// In the VM, a function in C was called. With its name.
    InC(String),
    /// The same for a function of Godot, such as `Node3D.rotate_y`.
    InGodot(String),
    /// These are only in native programs. C gave a pointer to nothing.
    NothingFromC,
    /// C takes a zero for the end of a text.
    ZeroInText,
    /// A function that C calls would let other tasks go on, while C is in the middle of something.
    WaitsInC,
    /// C called this function where nothing else of the program runs.
    OtherThread(String),
    /// There is no such address: it is 0, or too far away.
    NoAddress {
        is_zero: bool,
    },
    /// Less than no elements of raw memory.
    NoSuchCount {
        count: i64,
    },
    /// A mistake with raw memory that only the VM finds.
    Memory(WrongMemory),
    /// No interrupt can come from the line with this number.
    NoSuchLine {
        line: i64,
    },
    /// Two tasks simulate a device.
    SecondDevice,
    /// In a browser, a call of JavaScript did not work. This says what it did, as in "has failed".
    JavaScript(String),
    /// Somebody has freed this object of Godot. With its class.
    Gone(String),
    /// The Godot that runs the program does not have this, such as `Node3D.rotate_y`.
    NotInGodot(String),
    /// Godot could not call a function that a program only names, such as with `Object.call`. This says which one, and why.
    NotCalled(String),
    /// The processor has found a mistake, in a program that has no system. With its number for that, and the address
    /// that is not there.
    Processor {
        error: u64,
        address: u64,
    },
}

impl From<Wrong> for TrapKind {
    fn from(wrong: Wrong) -> Self {
        match wrong {
            Wrong::DividedByZero => TrapKind::DivideByZero,
            Wrong::Result(Whole::Int) => TrapKind::IntegerOverflow,
            Wrong::Number(Whole::Int) => TrapKind::NotAnInt,
            wrong => TrapKind::Whole(wrong),
        }
    }
}

impl TrapKind {
    pub fn code(&self) -> &'static str {
        match self {
            TrapKind::IntegerOverflow => "R0001",
            TrapKind::DivideByZero => "R0002",
            TrapKind::StackOverflow => "R0003",
            TrapKind::NotAnInt => "R0004",
            TrapKind::StringTooLong | TrapKind::BytesTooLong => "R0005",
            TrapKind::BudgetSpent => "R0006",
            TrapKind::Output(_) => "R0007",
            TrapKind::NoSuchPosition { .. } | TrapKind::NoSuchByte { .. } => "R0008",
            TrapKind::NoSuchKey => "R0009",
            TrapKind::OutOfMemory => "R0010",
            TrapKind::NoSuchSlice { .. }
            | TrapKind::NoSuchPart { .. }
            | TrapKind::NoSuchBytes { .. } => "R0011",
            TrapKind::EmptyPattern => "R0012",
            TrapKind::DecimalOverflow => "R0013",
            TrapKind::NoSuchPlaces { .. } => "R0014",
            TrapKind::NoSuchDate { .. } => "R0015",
            TrapKind::OutOfCalendar => "R0016",
            TrapKind::Stuck => "R0017",
            TrapKind::ChannelClosed => "R0018",
            TrapKind::TooManyTasks => "R0019",
            TrapKind::NoSuchSize { .. }
            | TrapKind::NoSuchLimit { .. }
            | TrapKind::NoSuchCount { .. } => "R0020",
            TrapKind::NotTrue(_) => "R0021",
            TrapKind::NotHttp(_) => "R0022",
            TrapKind::NotInJson { .. } => "R0023",
            TrapKind::NoValue(_) => "R0024",
            TrapKind::NoSuchExitCode { .. } => "R0025",
            TrapKind::Whole(Wrong::Result(_)) => "R0001",
            TrapKind::Whole(Wrong::DividedByZero) => "R0002",
            TrapKind::Whole(Wrong::Number(_)) => "R0004",
            TrapKind::Whole(Wrong::Moved { .. }) => "R0026",
            TrapKind::InC(_) | TrapKind::InGodot(_) => "R0027",
            TrapKind::NothingFromC => "R0028",
            TrapKind::ZeroInText => "R0029",
            TrapKind::WaitsInC => "R0030",
            TrapKind::OtherThread(_) => "R0031",
            TrapKind::NoAddress { .. } => "R0032",
            TrapKind::Memory(wrong) => wrong.code(),
            TrapKind::Processor { .. } => "R0037",
            TrapKind::NoSuchLine { .. } => "R0038",
            TrapKind::SecondDevice => "R0039",
            TrapKind::JavaScript(_) => "R0040",
            TrapKind::Gone(_) | TrapKind::NotInGodot(_) => "R0041",
            TrapKind::NotCalled(_) => "R0043",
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
            TrapKind::BytesTooLong => "these are too many bytes",
            TrapKind::BudgetSpent => "execution budget is spent",
            TrapKind::Output(error) => return write!(f, "cannot write output: {error}"),
            TrapKind::NoSuchPosition { at, len } => {
                return match *len {
                    0 => write!(f, "no element {at} in an empty List"),
                    1 => write!(f, "no element {at}, as the only one is 0"),
                    _ => write!(f, "no element {at}, as they go from 0 to {}", len - 1),
                };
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
            TrapKind::NoSuchPart { start, end, len } => {
                let plural = if *len == 1 { "" } else { "s" };
                return write!(
                    f,
                    "cannot take {start} to {end} out of a List of {len} element{plural}"
                );
            }
            TrapKind::NoSuchByte { at, len } => {
                let plural = if *len == 1 { "" } else { "s" };
                return write!(f, "no byte {at} in {len} byte{plural}");
            }
            TrapKind::NoSuchBytes { start, end, len } => {
                let plural = if *len == 1 { "" } else { "s" };
                return write!(f, "cannot take {start} to {end} out of {len} byte{plural}");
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
            TrapKind::Stuck => "every task is waiting, and nothing can wake one",
            TrapKind::ChannelClosed => "cannot send, because the Channel is closed",
            TrapKind::TooManyTasks => "too many tasks at once",
            TrapKind::NoSuchSize { size } => {
                return write!(f, "a Channel needs room for at least 1 value, not {size}");
            }
            TrapKind::NoSuchLimit { limit } => {
                return write!(f, "a scope needs room for at least 1 task, not {limit}");
            }
            TrapKind::NotTrue(condition) => return write!(f, "`{condition}` is false"),
            TrapKind::NoValue(message) => return f.write_str(message),
            TrapKind::NotHttp(why) => why,
            TrapKind::NotInJson { value } => {
                return write!(f, "{value:?} cannot be a number in JSON");
            }
            TrapKind::NoSuchExitCode { code } => {
                return write!(f, "an exit code is a number from 0 to 255, not {code}");
            }
            TrapKind::InC(name) => {
                return write!(
                    f,
                    "`{name}` is in C, which only native programs can call, as with `cns run --native`"
                );
            }
            TrapKind::InGodot(name) => {
                return write!(
                    f,
                    "`{name}` is a part of Godot, which is not here; it starts the program with `cns run --native`"
                );
            }
            TrapKind::NothingFromC => {
                "C gave a pointer to nothing, and the declaration says that something is there"
            }
            TrapKind::ZeroInText => "C cannot get this String, as there is a zero in it",
            TrapKind::WaitsInC => "a function that C calls cannot wait for anything",
            TrapKind::OtherThread(name) => {
                return write!(f, "C has called `{name}` from another thread");
            }
            TrapKind::NoAddress { is_zero: true } => {
                "a Pointer always refers to something, and the address 0 stands for nothing"
            }
            TrapKind::NoAddress { is_zero: false } => "there is no address this far away",
            TrapKind::NoSuchCount { count } => {
                return write!(f, "there cannot be {count} elements");
            }
            TrapKind::Memory(wrong) => return write!(f, "{wrong}"),
            TrapKind::NoSuchLine { line } => {
                return write!(
                    f,
                    "no interrupt comes from the line {line}, only from 1 to 15 without 2"
                );
            }
            TrapKind::SecondDevice => "another task simulates the device already",
            TrapKind::JavaScript(what) => return write!(f, "JavaScript {what}"),
            TrapKind::Gone(class) => {
                return write!(f, "this {class} is gone, as somebody has freed it");
            }
            TrapKind::NotCalled(why) => return write!(f, "{why}"),
            TrapKind::NotInGodot(name) => {
                return write!(f, "this version of Godot has no `{name}` of this kind");
            }
            TrapKind::Processor { error, address } => {
                return match error {
                    6 => write!(f, "the processor does not know this instruction"),
                    13 => write!(f, "the processor does not allow this, or there can be no such address"),
                    14 => write!(f, "there is no memory at the address {address:#x}"),
                    _ => write!(f, "the processor has found the error {error}"),
                };
            }
            TrapKind::Whole(wrong) => return write!(f, "{wrong}"),
        })
    }
}

/// A program that was stopped, and where.
#[derive(Debug)]
pub struct Trap {
    pub kind: TrapKind,
    /// The active calls, innermost first. After those of a task come the ones that
    /// led to it.
    pub trace: Vec<Location>,
    /// If all tasks are waiting: the same for some of the others.
    pub waiting: Vec<Vec<Location>>,
    /// The request that the program was answering, such as `GET /stock`.
    pub request: Option<String>,
    /// If all tasks are waiting: what that has to do with a server or a device.
    pub note: Option<&'static str>,
}

#[derive(Debug)]
pub struct Location {
    pub func: String,
    /// The name of the file the function is in.
    pub source: String,
    /// Missing if the bytecode has no debug info.
    pub pos: Option<Pos>,
    /// True if this is where the task of the calls before it was started.
    pub started_task: bool,
}

/// How a program that was not stopped has ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    /// With this exit code. If the program says nothing, it is 0.
    Code(u8),
    /// With an error, in its own words.
    Error(String),
}

impl Default for Exit {
    fn default() -> Self {
        Exit::Code(0)
    }
}

impl Exit {
    /// What the program chose itself. Systems only know these exit codes. Others would be cut off, and
    /// 256 would be the same as 0.
    pub fn with(code: i64) -> Result<Self, TrapKind> {
        let known = u8::try_from(code).map(Exit::Code);
        known.map_err(|_| TrapKind::NoSuchExitCode { code })
    }

    /// The exit code, and the line that says why it is not 0.
    pub fn parts(&self) -> (u8, Option<String>) {
        match self {
            Exit::Code(code) => (*code, None),
            Exit::Error(why) => (1, Some(format!("error: {why}"))),
        }
    }
}

/// Runs a program from its entry function until it finishes or traps.
pub fn run(module: &VerifiedModule, limits: &Limits, host: Host) -> Result<Exit, Trap> {
    run_from(module.module().entry, module, limits, host).result
}

/// What `run_from` can tell about a run.
pub struct Outcome {
    pub result: Result<Exit, Trap>,
    /// If there was only one task, the seed did not decide anything in the VM.
    pub had_tasks: bool,
}

/// The same from any function that takes nothing and returns nothing, as tests do.
pub fn run_from(entry: FuncIdx, module: &VerifiedModule, limits: &Limits, host: Host) -> Outcome {
    let module = module.module();
    let entry = &module.funcs[entry.idx()];
    let takes_nothing = entry.params == Files::default();
    let gives_nothing = entry.results == Files::default();
    assert!(takes_nothing && gives_nothing, "nobody would use it");
    match Vm::new(module, entry, limits, host) {
        Ok(mut vm) => Outcome {
            result: match vm.run(entry) {
                Ok(()) => Ok(std::mem::take(&mut vm.exit)),
                Err(stop) => Err(stop.trap(module)),
            },
            had_tasks: vm.tasks.schedule.had_others(),
        },
        Err(trap) => Outcome {
            result: Err(trap),
            had_tasks: false,
        },
    }
}

/// Like a `Trap`, but with the active calls as the VM knows them.
struct Stop<'m> {
    kind: TrapKind,
    calls: Vec<Call<'m>>,
    waiting: Vec<Vec<Call<'m>>>,
    request: Option<String>,
    note: Option<&'static str>,
}

/// A function, and the instruction it is at.
struct Call<'m> {
    func: &'m Function,
    pc: usize,
    started_task: bool,
}

impl Stop<'_> {
    fn trap(self, module: &Module) -> Trap {
        let locate = |calls: Vec<Call>| {
            let calls = calls.into_iter();
            let calls = calls.map(|call| Location {
                func: call.func.name.clone(),
                source: module.sources[call.func.source as usize].clone(),
                pos: call.func.debug.get(call.pc).copied(),
                started_task: call.started_task,
            });
            calls.collect()
        };
        Trap {
            kind: self.kind,
            trace: locate(self.calls),
            waiting: self.waiting.into_iter().map(locate).collect(),
            request: self.request,
            note: self.note,
        }
    }
}

fn number(value: &Const) -> Word {
    match value {
        Const::Int(n) => (*n).into(),
        Const::Float(f) => (*f).into(),
        Const::Str(_) | Const::List(_) => Word::EMPTY,
    }
}

/// The Strings and Lists that a program starts with. The others are `None` here.
fn objects(module: &Module, meter: &Rc<Meter>) -> Result<Vec<Slot>, TrapKind> {
    let mut all: Vec<Slot> = Vec::with_capacity(module.consts.len());
    for value in &module.consts {
        let object = match value {
            Const::Str(s) => Object::Text(Text::new(s.clone(), meter)?).into(),
            Const::List(table) => {
                let Collection::List(types) = &module.collections[table.of.idx()] else {
                    unreachable!("verified to be a List");
                };
                let part = |object: &ConstIdx| all[object.idx()].clone();
                Object::List(List::constant(table, types, part, meter)?).into()
            }
            Const::Int(_) | Const::Float(_) => None,
        };
        all.push(object);
    }
    Ok(all)
}

fn empty(ty: &Collection, meter: &Rc<Meter>) -> Result<Slot, TrapKind> {
    let width = ty.parts().count();
    Ok(match ty {
        Collection::List(_) => Object::List(List::new(width, meter)?).into(),
        Collection::Map { key, .. } => {
            let map = Map::with_keys(key.count().total(), width, meter)?;
            Object::Map(Box::new(map)).into()
        }
        Collection::Task(_) => Object::Task(Box::new(Handle::new(None, width, meter)?)).into(),
        Collection::Channel(_) => {
            let channel = Channel::new(1, width, meter)?;
            channel.close();
            Object::Channel(Box::new(channel)).into()
        }
        Collection::Link => Object::Link(Link::new(None, meter)?).into(),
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
    module: &'m Module,
    funcs: &'m [Function],
    collections: &'m [Collection],
    /// The constants that are numbers. The others are `EMPTY` here.
    numbers: Vec<Word>,
    /// The constants that are strings and lists. The others are `None` here.
    objects: Vec<Slot>,
    /// An empty collection of each type. All new ones start as a copy, which
    /// allocates nothing until something is added. For a Task, one that never ends,
    /// for a Channel, one that is closed, and for a Link, one that leads nowhere.
    empty: Vec<Slot>,
    meter: Rc<Meter>,
    /// What the program manages itself.
    memory: Memory,
    limits: &'m Limits,
    /// What `limits` leaves for the current task, after what others use.
    max_calls: usize,
    max_registers: usize,
    /// The registers and calls of the current task.
    stack: Stack<'m>,
    tasks: Tasks<'m>,
    requests: Requests<heap::Charge>,
    devices: Devices,
    /// The number of the function that shows the text of `print`, if the program has one.
    printer: Option<i64>,
    /// Whether the program has ended itself, in the middle of what it did.
    is_halted: bool,
    /// What is left of the budget for this turn, and what is left after it.
    budget: u64,
    later: u64,
    /// What the program has said about that so far.
    exit: Exit,
    host: Host<'o>,
}

impl<'m, 'o> Vm<'m, 'o> {
    /// This fails if not even the constants of the program fit in its memory.
    fn new(
        module: &'m Module,
        entry: &'m Function,
        limits: &'m Limits,
        host: Host<'o>,
    ) -> Result<Self, Trap> {
        let meter = Meter::new(limits.max_memory);
        let start = |kind| Trap {
            kind,
            trace: Vec::new(),
            waiting: Vec::new(),
            request: None,
            note: None,
        };
        let empty = module.collections.iter().map(|ty| empty(ty, &meter));
        Ok(Vm {
            module,
            funcs: &module.funcs,
            collections: &module.collections,
            numbers: module.consts.iter().map(number).collect(),
            objects: objects(module, &meter).map_err(start)?,
            empty: empty.collect::<Result<_, _>>().map_err(start)?,
            meter: Rc::clone(&meter),
            memory: Memory::new(&meter),
            limits,
            max_calls: limits.max_calls,
            max_registers: limits.max_registers,
            stack: Stack::default(),
            tasks: Tasks::new(entry, host.seed),
            requests: Requests::default(),
            devices: Devices::new(host.seed),
            printer: None,
            is_halted: false,
            budget: limits.budget.unwrap_or(u64::MAX),
            later: 0,
            exit: Exit::default(),
            host,
        })
    }
}

impl<'m> Vm<'m, '_> {
    /// Runs the current task until something stops it.
    fn turn(&mut self, at: &mut At<'m>) -> Pause {
        // The state every instruction needs is kept in local variables, which
        // the compiler can hold in machine registers.
        let At {
            mut func,
            mut pc,
            mut base,
        } = *at;
        let mut regs = &mut self.stack.words[base.words..];
        let mut objs = &mut self.stack.objects[base.objects..];

        macro_rules! pause {
            ($why:expr) => {{
                *at = At { func, pc, base };
                return $why;
            }};
        }
        macro_rules! trap {
            ($kind:expr) => {
                pause!(Pause::Trap($kind))
            };
        }
        macro_rules! attempt {
            ($result:expr) => {
                match $result {
                    Ok(value) => value,
                    Err(kind) => trap!(kind.into()),
                }
            };
        }
        macro_rules! spend {
            ($amount:expr) => {
                match self.budget.checked_sub($amount) {
                    Some(left) => self.budget = left,
                    None => pause!(Pause::Spent($amount)),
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
                Instr::LoadObject { dst, value } => {
                    objs[dst.o()] = self.objects[value.idx()].clone();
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
                Instr::Calc { dst, a, b, op } => {
                    let result = attempt!(op.run(regs[a.w()].int(), regs[b.w()].int()));
                    regs[dst.w()] = match op.compares() {
                        true => (result != 0).into(),
                        false => result.into(),
                    };
                }
                Instr::Convert { dst, src, op } => {
                    let from = regs[src.w()];
                    regs[dst.w()] = match op.op().types() {
                        (Ty::Int, Ty::Int) => attempt!(op.run(from.int())).into(),
                        (Ty::Int, _) => op.to_float(from.int()).into(),
                        (_, Ty::Int) => attempt!(op.of().from_float(from.float())).into(),
                        _ => round(from.float()).into(),
                    };
                }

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
                    let same = object(&objs[a.o()]).bytes() == object(&objs[b.o()]).bytes();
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
                    if self.stack.callers.len() + 1 >= self.max_calls
                        || end.total() > self.max_registers
                    {
                        trap!(TrapKind::StackOverflow);
                    }
                    if end.words > self.stack.words.len() || end.objects > self.stack.objects.len()
                    {
                        self.reserve(end);
                    }
                    let args = &func.args[args.idx()..];
                    let words = usize::from(callee.params.words);
                    let (from, to) = self.stack.words[base.words..].split_at_mut(own.words);
                    if cfg!(debug_assertions) {
                        to[..needed.words].fill(Word::EMPTY);
                    }
                    for (to, arg) in to.iter_mut().zip(&args[..words]) {
                        *to = from[arg.w()];
                    }
                    if callee.params.objects > 0 {
                        let args = &args[words..][..callee.params.objects.into()];
                        let (from, to) =
                            self.stack.objects[base.objects..].split_at_mut(own.objects);
                        for (to, arg) in to.iter_mut().zip(args) {
                            *to = give(&mut from[arg.o()]);
                        }
                    }
                    self.stack.callers.push(Caller { func, pc, results });
                    func = callee;
                    pc = 0;
                    base = next;
                    regs = &mut self.stack.words[base.words..];
                    objs = &mut self.stack.objects[base.objects..];
                }
                Instr::Return { values } => {
                    let Some(caller) = self.stack.callers.pop() else {
                        pause!(Pause::Done(values));
                    };
                    let count = func.results.count();
                    let own = caller.func.regs.count();
                    let values = &func.args[values.idx()..][..count.total()];
                    let targets = &caller.func.args[caller.results.idx()..][..count.total()];
                    base = Files {
                        words: base.words - own.words,
                        objects: base.objects - own.objects,
                    };
                    let (to, from) = self.stack.words[base.words..].split_at_mut(own.words);
                    for (value, target) in values.iter().zip(targets).take(count.words) {
                        to[target.w()] = from[value.w()];
                    }
                    let held = func.regs.objects.len();
                    if held > 0 {
                        let (to, from) =
                            self.stack.objects[base.objects..].split_at_mut(own.objects);
                        for (value, target) in values.iter().zip(targets).skip(count.words) {
                            to[target.o()] = from[value.o()].clone();
                        }
                        // Frees everything the call still held.
                        from[..held].fill(None);
                    }
                    func = caller.func;
                    pc = caller.pc;
                    regs = &mut self.stack.words[base.words..];
                    objs = &mut self.stack.objects[base.objects..];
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
                    match function.effects() {
                        [] if !outside::is_there(function) => {}
                        // Tasks share the files, so it matters when they use them.
                        [Effect::Files | Effect::Environment] => spend!(1),
                        // Nobody else has a turn in the middle of this.
                        [Effect::Raw] if !function.is_port() => {}
                        _ => pause!(Pause::Task),
                    }
                    let room = Room::new(&self.meter, &self.memory, self.limits, &self.host);
                    attempt!(native::call(
                        function, args, results, func, regs, objs, room
                    ));
                }
                Instr::Sort { list, unsigned } => {
                    // About how many comparisons it takes.
                    let len = object(&objs[list.o()]).len() as u64;
                    spend!(len * u64::from(len.checked_ilog2().unwrap_or(0)));
                    attempt!(sort(list, unsigned, func, objs, self.collections));
                }

                Instr::Fail { text } => {
                    let text = object(&self.objects[text.idx()]).text().str();
                    trap!(TrapKind::NotTrue(text.to_string()));
                }
                Instr::Stop { text, why } => {
                    let what = object(&self.objects[text.idx()]).text().str();
                    let why = object(&objs[why.o()]).text().str();
                    trap!(TrapKind::NoValue(format!("`{what}` gives {why}")));
                }

                Instr::New { .. }
                | Instr::Len { .. }
                | Instr::Find { .. }
                | Instr::Locate { .. }
                | Instr::Get { .. }
                | Instr::GetObject { .. }
                | Instr::Take { .. }
                | Instr::Set { .. }
                | Instr::SetObject { .. }
                | Instr::Push { .. }
                | Instr::Insert { .. }
                | Instr::Put { .. }
                | Instr::Remove { .. }
                | Instr::Keys { .. }
                | Instr::Values { .. } => {
                    attempt!(collection(instr, func, regs, objs, &self.empty));
                }

                // Those for tasks, and rare ones. Even one more call in this loop made all
                // others up to 40% slower.
                _ => pause!(Pause::Task),
            }
        }
    }

    /// Runs an instruction that few programs use.
    fn rare(&mut self, instr: Instr, at: &At) -> Result<(), TrapKind> {
        let regs = &mut self.stack.words[at.base.words..];
        let objs = &mut self.stack.objects[at.base.objects..];
        match instr {
            Instr::Fill { dst, count, values } => {
                let Ty::Collection(ty) = at.func.regs.objects[dst.o()] else {
                    unreachable!("verified to be a collection");
                };
                let width = object(&self.empty[ty.idx()]).width();
                let given = Given {
                    words: regs,
                    objects: objs,
                    regs: &at.func.args[values.idx()..][..width.total()],
                };
                let count = given.words[count.w()].int();
                let list = List::filled(count, width, given, &self.meter)?;
                objs[dst.o()] = Object::List(list).into();
            }
            Instr::Unpack {
                dst,
                from,
                at,
                form,
            } => {
                let (bytes, start) = (object(&objs[from.o()]).bytes(), regs[at.w()].int());
                let end = start.saturating_add(form.size() as i64);
                let bits = form.of_bytes(bytes::slice(bytes, start, end)?);
                regs[dst.w()] = Word::constant(bits, form.ty());
            }
            _ => unreachable!("handled by the main loop"),
        }
        Ok(())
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
        let words = size(needed.words, self.stack.words.len());
        self.stack.words.resize(words, Word::EMPTY);
        let objects = size(needed.objects, self.stack.objects.len());
        self.stack.objects.resize(objects, None);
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
    unsigned: bool,
    func: &Function,
    objs: &mut [Slot],
    collections: &[Collection],
) -> Result<(), TrapKind> {
    let Ty::Collection(idx) = func.regs.objects[list.o()] else {
        unreachable!("verified to be a collection");
    };
    heap::list_mut(&mut objs[list.o()])?.sort(collections[idx.idx()].parts(), unsigned);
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
    // The key of a Map that is given by the registers from here on.
    let key = |map: Reg, start: ArgsIdx, regs: &[Word], objs: &[Slot]| {
        let part = |reg: &Reg| match reg.is_object() {
            false => Key::Word(regs[reg.w()]),
            true => Key::Text(objs[reg.o()].clone().expect("verified to be written")),
        };
        let count = object(&objs[map.o()]).map().key_count();
        match &func.args[start.idx()..][..count] {
            [one] => part(one),
            several => Key::Several(Rc::new(several.iter().map(part).collect())),
        }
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
                    let at = regs[func.args[by.idx()].w()].int();
                    if list.has(at) { at } else { -1 }
                }
                // No collection comes close to that many elements.
                map => match map.map().find(&key(from, by, regs, objs)) {
                    Some(at) => at as i64,
                    None => -1,
                },
            };
            regs[dst.w()] = found.into();
        }
        Instr::Locate { dst, map, key: by } => {
            let key = key(map, by, regs, objs);
            let Some(at) = object(&objs[map.o()]).map().find(&key) else {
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
            let key = key(map, by, regs, objs);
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
