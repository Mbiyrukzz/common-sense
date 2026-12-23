//! The verifier. It assumes nothing about where the bytecode came from: the
//! declared types are claims, and every instruction is checked against them.
//!
//! A module that passes has these properties, which the VM relies on:
//! - every index (register, constant, function, argument list, jump) is valid;
//! - every instruction gets operands of the types it works on;
//! - no register is read before it has been written;
//! - execution cannot run past the end of a function;
//! - every call matches the signature of the function it calls.

use std::fmt;

use crate::{ArgsIdx, Const, Function, Instr, MAX_REGS, Module, Reg, Ty};

/// A module that passed verification. Only [`verify`] can create one.
#[derive(Debug)]
pub struct VerifiedModule(Module);

impl VerifiedModule {
    pub fn module(&self) -> &Module {
        &self.0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct VerifyError {
    pub func: String,
    /// The instruction at fault, if the problem is in the code.
    pub pc: Option<usize>,
    pub message: String,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} in function `{}`", self.message, self.func)?;
        match self.pc {
            Some(pc) => write!(f, " at instruction {pc}"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for VerifyError {}

pub fn verify(module: Module) -> Result<VerifiedModule, VerifyError> {
    let entry_error = |message: &str| VerifyError {
        func: "(entry)".to_string(),
        pc: None,
        message: message.to_string(),
    };
    let entry = module
        .funcs
        .get(module.entry.idx())
        .ok_or_else(|| entry_error("entry function does not exist"))?;
    if entry.params != 0 || entry.ret != Ty::Unit {
        return Err(entry_error("entry function has the wrong signature"));
    }
    for func in &module.funcs {
        let checker = Checker {
            module: &module,
            func,
        };
        checker.check().map_err(|(pc, message)| VerifyError {
            func: func.name.clone(),
            pc,
            message,
        })?;
    }
    Ok(VerifiedModule(module))
}

type Check<T = ()> = Result<T, (Option<usize>, String)>;

struct Checker<'m> {
    module: &'m Module,
    func: &'m Function,
}

impl<'m> Checker<'m> {
    fn check(&self) -> Check {
        let func = self.func;
        let whole = |message: &str| Err((None, message.to_string()));
        if func.regs.len() > MAX_REGS {
            return whole("too many registers");
        }
        if usize::from(func.params) > func.regs.len() {
            return whole("more parameters than registers");
        }
        if !func.debug.is_empty() && func.debug.len() != func.code.len() {
            return whole("debug info does not match the code");
        }
        if func.args.iter().any(|reg| reg.idx() >= func.regs.len()) {
            return whole("argument list names a register that does not exist");
        }
        if !func.code.last().is_some_and(|last| last.ends_flow()) {
            return whole("code can run past the end");
        }
        for (pc, &instr) in func.code.iter().enumerate() {
            self.check_types(instr)
                .map_err(|message| (Some(pc), message))?;
        }
        self.check_initialized()
    }

    fn reg(&self, reg: Reg) -> Result<Ty, String> {
        match self.func.regs.get(reg.idx()) {
            Some(&ty) => Ok(ty),
            None => Err(format!("{reg} does not exist")),
        }
    }

    fn expect(&self, reg: Reg, want: Ty) -> Result<(), String> {
        let ty = self.reg(reg)?;
        if ty == want {
            Ok(())
        } else {
            Err(format!("{reg} is {ty:?}, expected {want:?}"))
        }
    }

    fn arg_list(&self, start: ArgsIdx, count: usize) -> Result<&'m [Reg], String> {
        self.func
            .args
            .get(start.idx()..start.idx() + count)
            .ok_or_else(|| "argument list is out of range".to_string())
    }

    fn check_types(&self, instr: Instr) -> Result<(), String> {
        use Instr::*;
        let all = |regs: &[(Reg, Ty)]| regs.iter().try_for_each(|&(r, ty)| self.expect(r, ty));
        if let Some(to) = instr.target()
            && to.idx() >= self.func.code.len()
        {
            return Err("jump leaves the function".to_string());
        }
        match instr {
            Copy { dst, src } => self.expect(dst, self.reg(src)?),
            LoadConst { dst, value } => match self.module.consts.get(value.idx()) {
                Some(Const::Int(_)) => self.expect(dst, Ty::Int),
                Some(Const::Float(_)) => self.expect(dst, Ty::Float),
                Some(Const::Str(_)) => self.expect(dst, Ty::Str),
                None => Err(format!("{value} does not exist")),
            },
            LoadInt { dst, .. } => self.expect(dst, Ty::Int),
            LoadBool { dst, .. } => self.expect(dst, Ty::Bool),
            AddInt { dst, a, b }
            | SubInt { dst, a, b }
            | MulInt { dst, a, b }
            | DivInt { dst, a, b }
            | RemInt { dst, a, b } => all(&[(dst, Ty::Int), (a, Ty::Int), (b, Ty::Int)]),
            NegInt { dst, src } => all(&[(dst, Ty::Int), (src, Ty::Int)]),
            AddFloat { dst, a, b }
            | SubFloat { dst, a, b }
            | MulFloat { dst, a, b }
            | DivFloat { dst, a, b }
            | RemFloat { dst, a, b } => all(&[(dst, Ty::Float), (a, Ty::Float), (b, Ty::Float)]),
            NegFloat { dst, src } => all(&[(dst, Ty::Float), (src, Ty::Float)]),
            EqInt { dst, a, b } | LtInt { dst, a, b } | LeInt { dst, a, b } => {
                all(&[(dst, Ty::Bool), (a, Ty::Int), (b, Ty::Int)])
            }
            EqFloat { dst, a, b } | LtFloat { dst, a, b } | LeFloat { dst, a, b } => {
                all(&[(dst, Ty::Bool), (a, Ty::Float), (b, Ty::Float)])
            }
            EqBool { dst, a, b } => all(&[(dst, Ty::Bool), (a, Ty::Bool), (b, Ty::Bool)]),
            EqStr { dst, a, b } => all(&[(dst, Ty::Bool), (a, Ty::Str), (b, Ty::Str)]),
            Not { dst, src } => all(&[(dst, Ty::Bool), (src, Ty::Bool)]),
            IntToFloat { dst, src } => all(&[(dst, Ty::Float), (src, Ty::Int)]),
            FloatToInt { dst, src } => all(&[(dst, Ty::Int), (src, Ty::Float)]),
            Format { dst, args, count } => {
                self.expect(dst, Ty::Str)?;
                for &reg in self.arg_list(args, count.into())? {
                    self.printable(reg)?;
                }
                Ok(())
            }
            Jump { .. } => Ok(()),
            JumpIf { cond, .. } | JumpIfNot { cond, .. } => self.expect(cond, Ty::Bool),
            Call { dst, func, args } => {
                let callee = self
                    .module
                    .funcs
                    .get(func.idx())
                    .ok_or_else(|| format!("{func} does not exist"))?;
                self.expect(dst, callee.ret)?;
                let args = self.arg_list(args, callee.params.into())?;
                // Zipping is safe even if the callee is malformed: that is
                // reported when the callee itself is checked.
                for (&arg, &want) in args.iter().zip(&callee.regs) {
                    self.expect(arg, want)?;
                }
                Ok(())
            }
            Return { src } => self.expect(src, self.func.ret),
            ReturnUnit {} if self.func.ret == Ty::Unit => Ok(()),
            ReturnUnit {} => Err("returns nothing, but a value is promised".to_string()),
            Print { src } => self.printable(src),
        }
    }

    fn printable(&self, reg: Reg) -> Result<(), String> {
        match self.reg(reg)? {
            Ty::Unit => Err(format!("{reg} holds no value to show")),
            _ => Ok(()),
        }
    }

    /// The registers `instr` reads, and the one it writes.
    fn reads_and_write(&self, instr: Instr) -> (ReadSet<'m>, Option<Reg>) {
        use Instr::*;
        let list = |start: ArgsIdx, count: usize| {
            // Bounds were established by `check_types`.
            ReadSet::List(&self.func.args[start.idx()..start.idx() + count])
        };
        match instr {
            LoadConst { dst, .. } | LoadInt { dst, .. } | LoadBool { dst, .. } => {
                (ReadSet::None, Some(dst))
            }
            Copy { dst, src }
            | NegInt { dst, src }
            | NegFloat { dst, src }
            | Not { dst, src }
            | IntToFloat { dst, src }
            | FloatToInt { dst, src } => (ReadSet::One(src), Some(dst)),
            AddInt { dst, a, b }
            | SubInt { dst, a, b }
            | MulInt { dst, a, b }
            | DivInt { dst, a, b }
            | RemInt { dst, a, b }
            | AddFloat { dst, a, b }
            | SubFloat { dst, a, b }
            | MulFloat { dst, a, b }
            | DivFloat { dst, a, b }
            | RemFloat { dst, a, b }
            | EqInt { dst, a, b }
            | LtInt { dst, a, b }
            | LeInt { dst, a, b }
            | EqFloat { dst, a, b }
            | LtFloat { dst, a, b }
            | LeFloat { dst, a, b }
            | EqBool { dst, a, b }
            | EqStr { dst, a, b } => (ReadSet::Two(a, b), Some(dst)),
            Format { dst, args, count } => (list(args, count.into()), Some(dst)),
            Call { dst, func, args } => {
                let params = self.module.funcs[func.idx()].params;
                (list(args, params.into()), Some(dst))
            }
            JumpIf { cond, .. } | JumpIfNot { cond, .. } => (ReadSet::One(cond), None),
            Return { src } | Print { src } => (ReadSet::One(src), None),
            Jump { .. } | ReturnUnit {} => (ReadSet::None, None),
        }
    }

    /// Follows every path through the code, tracking which registers have
    /// definitely been written. Where paths meet, only registers written on
    /// all of them count.
    fn check_initialized(&self) -> Check {
        let code = &self.func.code;
        let mut is_target = vec![false; code.len()];
        for to in code.iter().filter_map(|instr| instr.target()) {
            is_target[to.idx()] = true;
        }

        let mut entry = RegSet::new(self.func.regs.len());
        for param in 0..self.func.params {
            entry.insert(Reg(param));
        }
        // What is known at each jump target. Sets only ever shrink, so this
        // reaches a fixed point.
        let mut known: Vec<Option<RegSet>> = vec![None; code.len()];
        let mut work = vec![(0, entry)];

        while let Some((start, mut set)) = work.pop() {
            let mut pc = start;
            loop {
                if is_target[pc] {
                    match &mut known[pc] {
                        Some(seen) => {
                            if !seen.intersect(&set) {
                                break;
                            }
                            set = seen.clone();
                        }
                        unseen => *unseen = Some(set.clone()),
                    }
                }
                let instr = code[pc];
                let (reads, write) = self.reads_and_write(instr);
                if let Some(reg) = reads.find(|reg| !set.contains(reg)) {
                    return Err((Some(pc), format!("{reg} is read before it is written")));
                }
                if let Some(reg) = write {
                    set.insert(reg);
                }
                if let Some(to) = instr.target() {
                    work.push((to.idx(), set.clone()));
                }
                if instr.ends_flow() {
                    break;
                }
                pc += 1;
            }
        }
        Ok(())
    }
}

enum ReadSet<'a> {
    None,
    One(Reg),
    Two(Reg, Reg),
    List(&'a [Reg]),
}

impl ReadSet<'_> {
    fn find(&self, pred: impl Fn(Reg) -> bool) -> Option<Reg> {
        let first = |regs: &[Reg]| regs.iter().copied().find(|&reg| pred(reg));
        match *self {
            ReadSet::None => None,
            ReadSet::One(a) => first(&[a]),
            ReadSet::Two(a, b) => first(&[a, b]),
            ReadSet::List(regs) => first(regs),
        }
    }
}

#[derive(Clone)]
struct RegSet(Vec<u64>);

impl RegSet {
    fn new(regs: usize) -> Self {
        RegSet(vec![0; regs.div_ceil(64)])
    }

    fn insert(&mut self, reg: Reg) {
        self.0[reg.idx() / 64] |= 1 << (reg.idx() % 64);
    }

    fn contains(&self, reg: Reg) -> bool {
        self.0[reg.idx() / 64] & (1 << (reg.idx() % 64)) != 0
    }

    /// Keeps what is in both sets. Returns true if that removed anything.
    fn intersect(&mut self, other: &RegSet) -> bool {
        let mut changed = false;
        for (mine, theirs) in self.0.iter_mut().zip(&other.0) {
            changed |= *mine & !theirs != 0;
            *mine &= theirs;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConstIdx, FuncIdx, Target, decode, encode};

    const R0: Reg = Reg(0);
    const R1: Reg = Reg(1);

    fn func(regs: Vec<Ty>, code: Vec<Instr>) -> Function {
        Function {
            name: "main".into(),
            params: 0,
            ret: Ty::Unit,
            regs,
            args: vec![],
            code,
            debug: vec![],
        }
    }

    fn module(funcs: Vec<Function>) -> Module {
        Module {
            source_name: "test".into(),
            consts: vec![Const::Str("hi".into())],
            funcs,
            entry: FuncIdx(0),
        }
    }

    #[track_caller]
    fn rejects(module: Module, message: &str) {
        let error = verify(module).expect_err("should be rejected");
        assert!(error.message.contains(message), "got: {error}");
    }

    #[track_caller]
    fn rejects_code(regs: Vec<Ty>, code: Vec<Instr>, message: &str) {
        rejects(module(vec![func(regs, code)]), message);
    }

    #[test]
    fn accepts_valid_code_and_round_trips() {
        let code = vec![
            Instr::LoadConst {
                dst: R0,
                value: ConstIdx(0),
            },
            Instr::Print { src: R0 },
            Instr::ReturnUnit {},
        ];
        let module = module(vec![func(vec![Ty::Str], code)]);
        assert_eq!(decode(&encode(&module)), Ok(module.clone()));
        assert!(verify(module).is_ok());
    }

    #[test]
    fn rejects_bad_indices() {
        let ret = Instr::ReturnUnit {};
        rejects_code(vec![], vec![Instr::Print { src: R0 }, ret], "r0 does not");
        let load = Instr::LoadConst {
            dst: R0,
            value: ConstIdx(9),
        };
        rejects_code(vec![Ty::Str], vec![load, ret], "k9 does not exist");
        rejects_code(vec![], vec![Instr::Jump { to: Target(5) }], "jump leaves");
        let call = Instr::Call {
            dst: R0,
            func: FuncIdx(7),
            args: ArgsIdx(0),
        };
        rejects_code(vec![Ty::Unit], vec![call, ret], "f7 does not exist");
        let format = Instr::Format {
            dst: R0,
            args: ArgsIdx(u16::MAX),
            count: u16::MAX,
        };
        rejects_code(vec![Ty::Str], vec![format, ret], "out of range");
    }

    #[test]
    fn rejects_type_confusion() {
        let code = vec![
            Instr::LoadInt { dst: R0, value: 1 },
            Instr::Copy { dst: R1, src: R0 },
            Instr::ReturnUnit {},
        ];
        rejects_code(vec![Ty::Int, Ty::Str], code, "r1 is Str, expected Int");
    }

    #[test]
    fn rejects_running_off_the_end() {
        rejects_code(vec![], vec![], "past the end");
        let load = Instr::LoadInt { dst: R0, value: 1 };
        rejects_code(vec![Ty::Int], vec![load], "past the end");
    }

    #[test]
    fn rejects_register_written_on_one_path_only() {
        let code = vec![
            Instr::LoadBool {
                dst: R0,
                value: true,
            },
            Instr::JumpIf {
                cond: R0,
                to: Target(3),
            },
            Instr::LoadInt { dst: R1, value: 1 },
            Instr::Print { src: R1 },
            Instr::ReturnUnit {},
        ];
        rejects_code(vec![Ty::Bool, Ty::Int], code, "r1 is read before");
    }

    #[test]
    fn rejects_calls_that_break_the_signature() {
        let mut callee = func(vec![Ty::Int], vec![Instr::ReturnUnit {}]);
        callee.params = 1;
        let mut caller = func(
            vec![Ty::Unit, Ty::Bool],
            vec![
                Instr::LoadBool {
                    dst: R1,
                    value: true,
                },
                Instr::Call {
                    dst: R0,
                    func: FuncIdx(1),
                    args: ArgsIdx(0),
                },
                Instr::ReturnUnit {},
            ],
        );
        rejects(module(vec![caller.clone(), callee.clone()]), "out of range");
        caller.args = vec![R1];
        rejects(module(vec![caller, callee]), "r1 is Bool, expected Int");
    }

    #[test]
    fn rejects_malformed_functions() {
        let mut bad = func(vec![], vec![Instr::ReturnUnit {}]);
        bad.params = 1;
        let main = func(vec![], vec![Instr::ReturnUnit {}]);
        rejects(module(vec![main.clone(), bad]), "more parameters");
        let mut bad = module(vec![main]);
        bad.entry = FuncIdx(3);
        rejects(bad, "entry function does not exist");
    }
}
