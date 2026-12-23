//! CSVM: runs verified bytecode.
//!
//! The interpreter contains no unsafe code. It still checks every access, but
//! verification guarantees those checks never fail.

mod value;

use std::fmt;
use std::io::{self, Write};
use std::rc::Rc;

use cns_bytecode::{ArgsIdx, Const, Function, Instr, Pos, VerifiedModule};

use value::Value;

/// Bounds on what a program may use.
#[derive(Clone, Debug)]
pub struct Limits {
    /// How many calls may be active at once.
    pub max_calls: usize,
    /// How many registers all active calls may use together.
    pub max_registers: usize,
    /// The longest string a program may build, in bytes.
    pub max_string: usize,
    /// How many calls and backward jumps may be made in total. This bounds
    /// running time, since code cannot repeat without one of them.
    pub budget: Option<u64>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_calls: 200_000,
            max_registers: 4_000_000,
            max_string: 64 << 20,
            budget: None,
        }
    }
}

/// Why a program was stopped.
#[derive(Debug)]
pub enum TrapKind {
    IntegerOverflow,
    DivideByZero,
    StackOverflow,
    FloatNotAnInt,
    StringTooLong,
    BudgetSpent,
    Output(io::Error),
}

impl TrapKind {
    pub fn code(&self) -> &'static str {
        match self {
            TrapKind::IntegerOverflow => "R0001",
            TrapKind::DivideByZero => "R0002",
            TrapKind::StackOverflow => "R0003",
            TrapKind::FloatNotAnInt => "R0004",
            TrapKind::StringTooLong => "R0005",
            TrapKind::BudgetSpent => "R0006",
            TrapKind::Output(_) => "R0007",
        }
    }
}

impl fmt::Display for TrapKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TrapKind::IntegerOverflow => "the result does not fit in an Int",
            TrapKind::DivideByZero => "division by zero",
            TrapKind::StackOverflow => "too many nested calls",
            TrapKind::FloatNotAnInt => "this Float does not fit in an Int",
            TrapKind::StringTooLong => "string is too long",
            TrapKind::BudgetSpent => "execution budget is spent",
            TrapKind::Output(error) => return write!(f, "cannot write output: {error}"),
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
    /// Missing if the bytecode has no debug info.
    pub pos: Option<Pos>,
}

/// Runs a program from its entry function until it finishes or traps.
pub fn run(module: &VerifiedModule, limits: &Limits, out: &mut dyn Write) -> Result<(), Trap> {
    let module = module.module();
    let vm = Vm {
        funcs: &module.funcs,
        consts: module.consts.iter().map(constant).collect(),
        limits,
        stack: Vec::new(),
        callers: Vec::new(),
        budget: limits.budget.unwrap_or(u64::MAX),
        out,
    };
    vm.run(&module.funcs[module.entry.idx()])
}

fn constant(value: &Const) -> Value {
    match value {
        Const::Int(n) => Value::Int(*n),
        Const::Float(f) => Value::Float(*f),
        Const::Str(s) => Value::Str(Rc::new(s.clone())),
    }
}

/// What to restore when a call returns.
struct Caller<'m> {
    func: &'m Function,
    pc: usize,
    base: usize,
    /// Where the caller wants the results.
    results: ArgsIdx,
}

struct Vm<'m, 'o> {
    funcs: &'m [Function],
    consts: Vec<Value>,
    limits: &'m Limits,
    /// The registers of every active call, one window after another.
    stack: Vec<Value>,
    callers: Vec<Caller<'m>>,
    budget: u64,
    out: &'o mut dyn Write,
}

impl<'m> Vm<'m, '_> {
    fn run(mut self, entry: &'m Function) -> Result<(), Trap> {
        // The state every instruction needs is kept in local variables, which
        // the compiler can hold in machine registers.
        let mut func = entry;
        // The next instruction.
        let mut pc = 0;
        // Where the current call's registers start in the stack.
        let mut base = 0;
        self.stack.resize(func.regs.len(), Value::Empty);
        let mut regs = &mut self.stack[..];

        macro_rules! trap {
            ($kind:expr) => {
                return Err(self.trap($kind, func, pc))
            };
        }
        macro_rules! spend {
            () => {
                match self.budget.checked_sub(1) {
                    Some(left) => self.budget = left,
                    None => trap!(TrapKind::BudgetSpent),
                }
            };
        }
        macro_rules! jump {
            ($to:expr) => {{
                let to = $to.idx();
                if to < pc {
                    spend!();
                }
                pc = to;
            }};
        }
        // `dst = a op b`, with operands and result of the given types.
        macro_rules! binary {
            ($dst:expr, $a:expr, $b:expr, $get:ident => $result:ident, $op:expr) => {{
                let (a, b) = (regs[$a.idx()].$get(), regs[$b.idx()].$get());
                regs[$dst.idx()] = Value::$result($op(a, b));
            }};
        }
        // Like `binary` for Ints, but the operation may overflow.
        macro_rules! checked {
            ($dst:expr, $a:expr, $b:expr, $op:expr) => {{
                let (a, b) = (regs[$a.idx()].int(), regs[$b.idx()].int());
                match $op(a, b) {
                    Some(n) => regs[$dst.idx()] = Value::Int(n),
                    None => trap!(TrapKind::IntegerOverflow),
                }
            }};
        }

        loop {
            let instr = func.code[pc];
            pc += 1;
            match instr {
                Instr::Copy { dst, src } => regs[dst.idx()] = regs[src.idx()].clone(),
                Instr::LoadConst { dst, value } => {
                    regs[dst.idx()] = self.consts[value.idx()].clone();
                }
                Instr::LoadInt { dst, value } => regs[dst.idx()] = Value::Int(value.into()),
                Instr::LoadBool { dst, value } => regs[dst.idx()] = Value::Bool(value),

                Instr::AddInt { dst, a, b } => checked!(dst, a, b, i64::checked_add),
                Instr::SubInt { dst, a, b } => checked!(dst, a, b, i64::checked_sub),
                Instr::MulInt { dst, a, b } => checked!(dst, a, b, i64::checked_mul),
                Instr::DivInt { dst, a, b } => {
                    if regs[b.idx()].int() == 0 {
                        trap!(TrapKind::DivideByZero);
                    }
                    checked!(dst, a, b, i64::checked_div);
                }
                Instr::RemInt { dst, a, b } => {
                    if regs[b.idx()].int() == 0 {
                        trap!(TrapKind::DivideByZero);
                    }
                    // Wrapping only matters for MIN % -1, where 0 is correct.
                    binary!(dst, a, b, int => Int, i64::wrapping_rem);
                }
                Instr::NegInt { dst, src } => match regs[src.idx()].int().checked_neg() {
                    Some(n) => regs[dst.idx()] = Value::Int(n),
                    None => trap!(TrapKind::IntegerOverflow),
                },

                Instr::AddFloat { dst, a, b } => binary!(dst, a, b, float => Float, |a, b| a + b),
                Instr::SubFloat { dst, a, b } => binary!(dst, a, b, float => Float, |a, b| a - b),
                Instr::MulFloat { dst, a, b } => binary!(dst, a, b, float => Float, |a, b| a * b),
                Instr::DivFloat { dst, a, b } => binary!(dst, a, b, float => Float, |a, b| a / b),
                Instr::RemFloat { dst, a, b } => binary!(dst, a, b, float => Float, |a, b| a % b),
                Instr::NegFloat { dst, src } => {
                    regs[dst.idx()] = Value::Float(-regs[src.idx()].float());
                }

                Instr::EqInt { dst, a, b } => binary!(dst, a, b, int => Bool, |a, b| a == b),
                Instr::LtInt { dst, a, b } => binary!(dst, a, b, int => Bool, |a, b| a < b),
                Instr::LeInt { dst, a, b } => binary!(dst, a, b, int => Bool, |a, b| a <= b),
                Instr::EqFloat { dst, a, b } => binary!(dst, a, b, float => Bool, |a, b| a == b),
                Instr::LtFloat { dst, a, b } => binary!(dst, a, b, float => Bool, |a, b| a < b),
                Instr::LeFloat { dst, a, b } => binary!(dst, a, b, float => Bool, |a, b| a <= b),
                Instr::EqBool { dst, a, b } => binary!(dst, a, b, bool => Bool, |a, b| a == b),
                Instr::EqStr { dst, a, b } => binary!(dst, a, b, str => Bool, |a, b| a == b),
                Instr::Not { dst, src } => {
                    regs[dst.idx()] = Value::Bool(!regs[src.idx()].bool());
                }

                Instr::IntToFloat { dst, src } => {
                    regs[dst.idx()] = Value::Float(regs[src.idx()].int() as f64);
                }
                Instr::FloatToInt { dst, src } => {
                    let value = regs[src.idx()].float().trunc();
                    // Both bounds are exact powers of two, and NaN fails both.
                    if !(value >= i64::MIN as f64 && value < -(i64::MIN as f64)) {
                        trap!(TrapKind::FloatNotAnInt);
                    }
                    regs[dst.idx()] = Value::Int(value as i64);
                }
                Instr::Format { dst, args, count } => {
                    let mut text = String::new();
                    for arg in &func.args[args.idx()..][..count.into()] {
                        regs[arg.idx()].append_to(&mut text);
                        if text.len() > self.limits.max_string {
                            trap!(TrapKind::StringTooLong);
                        }
                    }
                    regs[dst.idx()] = Value::Str(Rc::new(text));
                }

                Instr::Jump { to } => jump!(to),
                Instr::JumpIf { cond, to } => {
                    if regs[cond.idx()].bool() {
                        jump!(to);
                    }
                }
                Instr::JumpIfNot { cond, to } => {
                    if !regs[cond.idx()].bool() {
                        jump!(to);
                    }
                }
                Instr::Call {
                    func: callee,
                    args,
                    results,
                } => {
                    spend!();
                    let callee = &self.funcs[callee.idx()];
                    let new_base = self.stack.len();
                    let end = new_base + callee.regs.len();
                    // The entry function is not in `callers`, hence the + 1.
                    if self.callers.len() + 1 >= self.limits.max_calls
                        || end > self.limits.max_registers
                    {
                        trap!(TrapKind::StackOverflow);
                    }
                    for arg in &func.args[args.idx()..][..callee.params.into()] {
                        let value = self.stack[base + arg.idx()].clone();
                        self.stack.push(value);
                    }
                    self.stack.resize(end, Value::Empty);
                    self.callers.push(Caller {
                        func,
                        pc,
                        base,
                        results,
                    });
                    func = callee;
                    pc = 0;
                    base = new_base;
                    regs = &mut self.stack[base..];
                }
                Instr::Return { values } => {
                    let Some(caller) = self.callers.pop() else {
                        return Ok(());
                    };
                    let count = func.results.len();
                    let values = &func.args[values.idx()..][..count];
                    let targets = &caller.func.args[caller.results.idx()..][..count];
                    for (value, target) in values.iter().zip(targets) {
                        let value = self.stack[base + value.idx()].clone();
                        self.stack[caller.base + target.idx()] = value;
                    }
                    // Frees everything the call still held.
                    self.stack.truncate(base);
                    func = caller.func;
                    pc = caller.pc;
                    base = caller.base;
                    regs = &mut self.stack[base..];
                }

                Instr::Print { src } => {
                    let mut text = String::new();
                    regs[src.idx()].append_to(&mut text);
                    text.push('\n');
                    if let Err(error) = self.out.write_all(text.as_bytes()) {
                        trap!(TrapKind::Output(error));
                    }
                }
            }
        }
    }

    #[cold]
    fn trap(&self, kind: TrapKind, func: &Function, pc: usize) -> Trap {
        let callers = self.callers.iter().rev().map(|c| (c.func, c.pc));
        let trace = std::iter::once((func, pc))
            .chain(callers)
            .map(|(func, pc)| Location {
                func: func.name.clone(),
                // `pc` has already moved past the instruction in question.
                pos: func.debug.get(pc - 1).copied(),
            })
            .collect();
        Trap { kind, trace }
    }
}
