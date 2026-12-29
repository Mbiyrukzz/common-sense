//! The verifier. It assumes nothing about where the bytecode came from: the
//! declared types are claims, and every instruction is checked against them.
//!
//! A module that passes has these properties, which the VM relies on:
//! - every index (register, constant, function, argument list, jump) is valid;
//! - every instruction gets operands of the types it works on;
//! - each list of types names only words or only objects, as it should;
//! - no register is read before it has been written, or after its value was
//!   moved out;
//! - execution cannot run past the end of a function;
//! - every call matches the signature of the function it calls;
//! - a task is only started in a scope, and a function closes the scopes that it
//!   opened before it returns;
//! - no Channel can get into itself, so counting references is enough to free it.

use std::fmt;

use crate::{
    ArgsIdx, Collection, Const, ConstIdx, Files, FuncIdx, Function, Instr, Kind, MAX_PARTS,
    MAX_REGS, Module, Reg, Table, Ty,
};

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
    let error = |at: &str, message: &str| VerifyError {
        func: at.to_string(),
        pc: None,
        message: message.to_string(),
    };
    let entry_error = |message| error("(entry)", message);
    check_collections(&module).map_err(|message| error("(types)", message))?;
    check_consts(&module).map_err(|message| error("(constants)", message))?;
    let entry = module
        .funcs
        .get(module.entry.idx())
        .ok_or_else(|| entry_error("entry function does not exist"))?;
    if entry.params != Files::default() || entry.results.count().total() != 0 {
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

fn type_exists(module: &Module, ty: Ty) -> bool {
    match ty {
        Ty::Collection(idx) => idx.idx() < module.collections.len(),
        _ => true,
    }
}

/// True if every type exists and is in the right file.
fn sorted(module: &Module, types: &Files<Vec<Ty>>) -> bool {
    let is = |ty: &Ty, object| type_exists(module, *ty) && ty.is_object() == object;
    types.words.iter().all(|ty| is(ty, false)) && types.objects.iter().all(|ty| is(ty, true))
}

fn check_collections(module: &Module) -> Result<(), &'static str> {
    for collection in &module.collections {
        let parts = collection.parts();
        let can_be_empty = matches!(collection, Collection::Task(_) | Collection::Link);
        let least = usize::from(!can_be_empty);
        if !(least..=MAX_PARTS).contains(&parts.count().total()) {
            return Err("collection has a wrong number of parts");
        }
        if !sorted(module, parts) {
            return Err("collection of a type that does not exist here");
        }
        if let Collection::Map { key, .. } = collection {
            if !(1..=MAX_PARTS).contains(&key.count().total()) {
                return Err("key with a wrong number of parts");
            }
            let is_key = |ty| matches!(ty, Ty::Int | Ty::Bool | Ty::Str | Ty::Bytes);
            if !key.iter().all(is_key) || !sorted(module, key) {
                return Err("this type cannot be the key of a map");
            }
        }
    }
    match carries_itself(&module.collections) {
        true => Err("a Channel can carry a Channel of the same type"),
        false => Ok(()),
    }
}

fn check_consts(module: &Module) -> Result<(), &'static str> {
    for (i, value) in module.consts.iter().enumerate() {
        let Const::List(table) = value else { continue };
        let Some(Collection::List(parts)) = module.collections.get(table.of.idx()) else {
            return Err("a constant List needs the type of one");
        };
        let (count, given) = (parts.count(), (table.words.len(), table.objects.len()));
        // A List has at least one part, so not both of these are always 0.
        let has = |size: usize| {
            let wanted = |count: usize| count.checked_mul(size);
            wanted(count.words) == Some(given.0) && wanted(count.objects) == Some(given.1)
        };
        if !has(table.size as usize) && !has(1) {
            return Err("a constant List has a wrong number of values");
        }
        let mut words = table.words.iter().zip(parts.words.iter().cycle());
        if words.any(|(word, ty)| *ty == Ty::Bool && !(0..=1).contains(word)) {
            return Err("a constant List has a Bool that is none");
        }
        // As each only has those before it, none is in itself.
        let fits = |object: &ConstIdx, ty: &Ty| {
            let found = module.consts[..i].get(object.idx());
            match (found, ty) {
                (Some(Const::Str(_)), Ty::Str) => true,
                (Some(Const::List(Table { of, .. })), Ty::Collection(ty)) => of == ty,
                _ => false,
            }
        };
        let mut objects = table.objects.iter().zip(parts.objects.iter().cycle());
        if !objects.all(|(object, ty)| fits(object, ty)) {
            return Err("a constant List has another constant that does not fit");
        }
    }
    Ok(())
}

/// True if the values of some Channel can have one of the same type in them. That
/// is fine for a List, which gets a copy when it is changed.
///
/// Types that contain each other form a group. This finds the groups with Tarjan's
/// algorithm, which looks at each type only once, however many there are.
fn carries_itself(collections: &[Collection]) -> bool {
    /// Comes after the numbers of all types whose group is not known yet.
    const DONE: usize = usize::MAX;
    // Types are numbered from 1 in the order in which they are found. `lowest` is
    // the lowest number that is known to be in the same group.
    let mut number = vec![0; collections.len()];
    let mut lowest = vec![0; collections.len()];
    let mut found = 0;
    let mut open = Vec::new();
    for start in 0..collections.len() {
        // Each type on the way from `start`, and which of its parts is next.
        let mut path = match number[start] {
            0 => vec![(start, 0)],
            _ => continue,
        };
        while let Some((ty, next)) = path.last_mut() {
            let ty = *ty;
            if *next == 0 {
                found += 1;
                (number[ty], lowest[ty]) = (found, found);
                open.push(ty);
            }
            let part = collections[ty].parts().objects.get(*next);
            *next += 1;
            match part {
                Some(&Ty::Collection(part)) => {
                    let part = part.idx();
                    if part == ty && matches!(collections[ty], Collection::Channel(_)) {
                        return true;
                    }
                    match number[part] {
                        0 => path.push((part, 0)),
                        DONE => {}
                        other => lowest[ty] = lowest[ty].min(other),
                    }
                }
                Some(_) => {}
                None => {
                    path.pop();
                    if let Some(&(before, _)) = path.last() {
                        lowest[before] = lowest[before].min(lowest[ty]);
                    }
                    if lowest[ty] < number[ty] {
                        continue;
                    }
                    let first = open.iter().rposition(|&other| other == ty);
                    let group = open.split_off(first.unwrap_or(0));
                    let is_channel =
                        |&ty: &usize| matches!(collections[ty], Collection::Channel(_));
                    if group.len() > 1 && group.iter().any(is_channel) {
                        return true;
                    }
                    group.into_iter().for_each(|ty| number[ty] = DONE);
                }
            }
        }
    }
    false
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
        if func.source as usize >= self.module.sources.len() {
            return whole("source file does not exist");
        }
        let count = func.regs.count();
        if count.total() > MAX_REGS {
            return whole("too many registers");
        }
        if ![&func.regs, &func.results]
            .iter()
            .all(|types| sorted(self.module, types))
        {
            return whole("uses a type that does not exist here");
        }
        let params = func.params;
        if usize::from(params.words) > count.words || usize::from(params.objects) > count.objects {
            return whole("more parameters than registers");
        }
        if !func.debug.is_empty() && func.debug.len() != func.code.len() {
            return whole("debug info does not match the code");
        }
        if func.args.iter().any(|&reg| func.ty(reg).is_none()) {
            return whole("argument list names a register that does not exist");
        }
        if !func.code.last().is_some_and(|last| last.ends_flow()) {
            return whole("code can run past the end");
        }
        for (pc, &instr) in func.code.iter().enumerate() {
            self.check_types(instr)
                .map_err(|message| (Some(pc), message))?;
        }
        self.check_paths()
    }

    fn reg(&self, reg: Reg) -> Result<Ty, String> {
        let ty = self.func.ty(reg);
        ty.ok_or_else(|| format!("{reg} does not exist"))
    }

    fn expect(&self, reg: Reg, want: Ty) -> Result<(), String> {
        let ty = self.reg(reg)?;
        if ty == want {
            Ok(())
        } else {
            Err(format!("{reg} is {ty}, expected {want}"))
        }
    }

    fn arg_list(&self, start: ArgsIdx, count: usize) -> Result<&'m [Reg], String> {
        self.func
            .args
            .get(start.idx()..start.idx() + count)
            .ok_or_else(|| "argument list is out of range".to_string())
    }

    /// The type of a List, Map, Task, Channel or Link.
    fn compound(&self, reg: Reg) -> Result<&'m Collection, String> {
        match self.reg(reg)? {
            // The index was checked together with the registers.
            Ty::Collection(idx) => Ok(&self.module.collections[idx.idx()]),
            ty => Err(format!("{reg} is {ty}, expected a collection")),
        }
    }

    /// The type of a List or Map.
    fn collection(&self, reg: Reg) -> Result<&'m Collection, String> {
        match self.compound(reg)? {
            other @ (Collection::List(_) | Collection::Map { .. }) => Ok(other),
            other => Err(format!(
                "{reg} is a {}, expected a List or Map",
                other.kind()
            )),
        }
    }

    fn expect_channel(&self, reg: Reg) -> Result<&'m Files<Vec<Ty>>, String> {
        match self.compound(reg)? {
            Collection::Channel(parts) => Ok(parts),
            other => Err(format!("{reg} is a {}, expected a Channel", other.kind())),
        }
    }

    fn expect_task(&self, reg: Reg) -> Result<&'m Files<Vec<Ty>>, String> {
        match self.compound(reg)? {
            Collection::Task(results) => Ok(results),
            other => Err(format!("{reg} is a {}, expected a Task", other.kind())),
        }
    }

    /// The types of a key and of a value.
    fn expect_map(&self, reg: Reg) -> Result<[&'m Files<Vec<Ty>>; 2], String> {
        match self.collection(reg)? {
            Collection::Map { key, value } => Ok([key, value]),
            other => Err(format!("{reg} is a {}, expected a Map", other.kind())),
        }
    }

    fn expect_list_type(&self, reg: Reg) -> Result<&'m Files<Vec<Ty>>, String> {
        match self.collection(reg)? {
            Collection::List(parts) => Ok(parts),
            other => Err(format!("{reg} is a {}, expected a List", other.kind())),
        }
    }

    /// Checks that `reg` has the type of one part of the elements in a
    /// collection.
    fn expect_part(&self, reg: Reg, from: Reg, at: Reg, part: u8) -> Result<(), String> {
        self.expect(at, Ty::Int)?;
        let parts = self.collection(from)?.parts();
        let (parts, kind) = match reg.is_object() {
            true => (&parts.objects, "object"),
            false => (&parts.words, "word"),
        };
        match parts.get(usize::from(part)) {
            Some(&ty) => self.expect(reg, ty),
            None => Err(format!("elements of {from} have no {kind} {part}")),
        }
    }

    fn expect_file(&self, reg: Reg, object: bool) -> Result<(), String> {
        match reg.is_object() == object {
            true => Ok(()),
            false => Err(format!("{reg} is in the wrong file")),
        }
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
            Copy { dst, src } => {
                self.expect_file(dst, false)?;
                self.expect(dst, self.reg(src)?)
            }
            Share { dst, src } | Move { dst, src } => {
                self.expect_file(dst, true)?;
                self.expect(dst, self.reg(src)?)
            }
            Clear { reg } => {
                self.expect_file(reg, true)?;
                self.reg(reg).map(|_| ())
            }
            LoadConst { dst, value } | LoadObject { dst, value } => {
                self.expect_file(dst, matches!(instr, LoadObject { .. }))?;
                match self.module.consts.get(value.idx()) {
                    Some(Const::Int(_)) => self.expect(dst, Ty::Int),
                    Some(Const::Float(_)) => self.expect(dst, Ty::Float),
                    Some(Const::Str(_)) => self.expect(dst, Ty::Str),
                    Some(Const::List(table)) => self.expect(dst, Ty::Collection(table.of)),
                    None => Err(format!("{value} does not exist")),
                }
            }
            LoadInt { dst, .. } => self.expect(dst, Ty::Int),
            LoadBool { dst, .. } => self.expect(dst, Ty::Bool),
            AddInt { dst, a, b }
            | SubInt { dst, a, b }
            | MulInt { dst, a, b }
            | DivInt { dst, a, b }
            | RemInt { dst, a, b } => all(&[(dst, Ty::Int), (a, Ty::Int), (b, Ty::Int)]),
            NegInt { dst, src } => all(&[(dst, Ty::Int), (src, Ty::Int)]),
            Calc { dst, a, b, op } => {
                let result = if op.compares() { Ty::Bool } else { Ty::Int };
                all(&[(dst, result), (a, Ty::Int), (b, Ty::Int)])
            }
            Convert { dst, src, op } => {
                let (from, to) = op.op().types();
                all(&[(dst, to), (src, from)])
            }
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
            EqStr { dst, a, b } if self.reg(a)? == Ty::Bytes => {
                all(&[(dst, Ty::Bool), (b, Ty::Bytes)])
            }
            EqStr { dst, a, b } | LtStr { dst, a, b } | LeStr { dst, a, b } => {
                all(&[(dst, Ty::Bool), (a, Ty::Str), (b, Ty::Str)])
            }
            Not { dst, src } => all(&[(dst, Ty::Bool), (src, Ty::Bool)]),
            IntToFloat { dst, src } => all(&[(dst, Ty::Float), (src, Ty::Int)]),
            FloatToInt { dst, src } => all(&[(dst, Ty::Int), (src, Ty::Float)]),
            Format { dst, args, count } => {
                self.expect(dst, Ty::Str)?;
                self.arg_list(args, count.into())?
                    .iter()
                    .try_for_each(|&arg| self.expect_text(arg))
            }
            Jump { .. } => Ok(()),
            JumpIf { cond, .. } | JumpIfNot { cond, .. } => self.expect(cond, Ty::Bool),
            Call {
                func,
                args,
                results,
            } => {
                let callee = self.expect_callee(func, args)?;
                self.expect_list(results, &callee.results)
            }
            Spawn { dst, func, args } => {
                let callee = self.expect_callee(func, args)?;
                match self.expect_task(dst)? == &callee.results {
                    true => Ok(()),
                    false => Err(format!("{dst} is a Task with other results")),
                }
            }
            Wait { task, results } => self.expect_list(results, self.expect_task(task)?),
            Fail { text } => self.expect_constant_text(text),
            Stop { text, why } => {
                self.expect_constant_text(text)?;
                self.expect(why, Ty::Str)
            }
            OpenScope {} | JoinScope {} | CancelScope {} => Ok(()),
            OpenLimited { limit } => self.expect(limit, Ty::Int),
            Cancel { task } => self.expect_task(task).map(|_| ()),
            WaitAtMost {
                done,
                task,
                duration,
            } => {
                self.expect(done, Ty::Bool)?;
                self.expect_task(task)?;
                self.expect(duration, Ty::Int)
            }
            Sleep { duration } => self.expect(duration, Ty::Int),
            NewChannel { dst, size } => {
                self.expect_channel(dst)?;
                self.expect(size, Ty::Int)
            }
            Send { channel, values } => self.expect_list(values, self.expect_channel(channel)?),
            Receive { channel, results } => {
                let mut wanted = self.expect_channel(channel)?.clone();
                wanted.words.insert(0, Ty::Int);
                self.expect_list(results, &wanted)
            }
            Close { channel } => self.expect_channel(channel).map(|_| ()),
            Return { values } => self.expect_list(values, &self.func.results),
            Print { src } => self.expect_text(src),
            Native {
                func,
                args,
                results,
            } => {
                self.expect_kinds(args, func.params())?;
                self.expect_kinds(results, func.results())
            }
            New { dst } => self.compound(dst).map(|_| ()),
            Len { dst, src } => {
                self.collection(src)?;
                self.expect(dst, Ty::Int)
            }
            Find { dst, from, key } => {
                self.expect(dst, Ty::Int)?;
                match self.collection(from)? {
                    Collection::Map { key: types, .. } => self.expect_list(key, types),
                    _ => self.expect(self.arg_list(key, 1)?[0], Ty::Int),
                }
            }
            Locate { dst, map, key } => {
                self.expect(dst, Ty::Int)?;
                self.expect_list(key, self.expect_map(map)?[0])
            }
            Get {
                dst,
                from,
                at,
                part,
            }
            | GetObject {
                dst,
                from,
                at,
                part,
            } => {
                self.expect_file(dst, matches!(instr, GetObject { .. }))?;
                self.expect_part(dst, from, at, part)
            }
            Take {
                dst,
                from,
                at,
                part,
            } => {
                self.compound(dst)?;
                self.expect_part(dst, from, at, part)
            }
            Set { to, at, part, src } | SetObject { to, at, part, src } => {
                self.expect_file(src, matches!(instr, SetObject { .. }))?;
                self.expect_part(src, to, at, part)
            }
            Push { list, values } => self.expect_list(values, self.expect_list_type(list)?),
            Insert { list, at, values } => {
                self.expect(at, Ty::Int)?;
                self.expect_list(values, self.expect_list_type(list)?)
            }
            Unpack {
                dst,
                from,
                at,
                form,
            } => all(&[(dst, form.ty()), (from, Ty::Bytes), (at, Ty::Int)]),
            Fill { dst, count, values } => {
                self.expect(count, Ty::Int)?;
                self.expect_list(values, self.expect_list_type(dst)?)
            }
            Put { map, key, values } => {
                let [types, value] = self.expect_map(map)?;
                self.expect_list(key, types)?;
                self.expect_list(values, value)
            }
            Remove { from, at } => {
                self.collection(from)?;
                self.expect(at, Ty::Int)
            }
            Keys { dst, map } => {
                let [key, _] = self.expect_map(map)?;
                self.expect_same(dst, self.expect_list_type(dst)?, key)
            }
            Values { dst, map } => {
                let [_, value] = self.expect_map(map)?;
                self.expect_same(dst, self.expect_list_type(dst)?, value)
            }
            Sort { list, unsigned } => {
                let parts = self.expect_list_type(list)?;
                match (&parts.words[..], &parts.objects[..]) {
                    ([Ty::Int], []) => Ok(()),
                    _ if unsigned => Err(format!("{list} is not a List of Ints")),
                    // Two Ints are a Decimal.
                    ([Ty::Float] | [Ty::Int, Ty::Int], []) => Ok(()),
                    ([], [Ty::Str]) => Ok(()),
                    _ => Err(format!("{list} is a List that has no order")),
                }
            }
        }
    }

    /// Checks that a function exists and gets the arguments it needs.
    fn expect_callee(&self, func: FuncIdx, args: ArgsIdx) -> Result<&'m Function, String> {
        let callee = self.module.funcs.get(func.idx());
        let callee = callee.ok_or_else(|| format!("{func} does not exist"))?;
        let words = usize::from(callee.params.words);
        let args = self.arg_list(args, words + usize::from(callee.params.objects))?;
        let (words, objects) = args.split_at(words);
        // Zipping is safe even if the callee is malformed: that is reported when
        // the callee itself is checked.
        let words = words.iter().zip(&callee.regs.words);
        let mut args = words.chain(objects.iter().zip(&callee.regs.objects));
        args.try_for_each(|(&arg, &want)| self.expect(arg, want))?;
        Ok(callee)
    }

    /// Collections and Bytes have no text form.
    fn expect_text(&self, reg: Reg) -> Result<(), String> {
        match self.reg(reg)? {
            Ty::Collection(_) => Err(format!("{reg} is a collection, expected a plain value")),
            Ty::Bytes => Err(format!("{reg} has no text form")),
            _ => Ok(()),
        }
    }

    fn expect_same(
        &self,
        reg: Reg,
        parts: &Files<Vec<Ty>>,
        want: &Files<Vec<Ty>>,
    ) -> Result<(), String> {
        if parts == want {
            Ok(())
        } else {
            Err(format!("{reg} is a List of the wrong type"))
        }
    }

    fn expect_list(&self, start: ArgsIdx, want: &Files<Vec<Ty>>) -> Result<(), String> {
        let regs = self.arg_list(start, want.count().total())?;
        regs.iter()
            .zip(want.iter())
            .try_for_each(|(&reg, ty)| self.expect(reg, ty))
    }

    /// Checks that a register has a type as a Json contains it.
    fn expect_json(&self, reg: Reg, kind: &Kind) -> Result<(), String> {
        let collection = |ty| match ty {
            Ty::Collection(idx) => Some(&self.module.collections[idx.idx()]),
            _ => None,
        };
        let own = self.func.ty(reg);
        let is_json = || {
            let parts = collection(own?)?.parts();
            let &[Ty::Str, list, map] = &parts.objects[..] else {
                return None;
            };
            let is_list = matches!(collection(list)?, Collection::List(of) if of == parts);
            let is_map = matches!(
                collection(map)?,
                Collection::Map { key, value } if key.iter().eq([Ty::Str]) && value == parts
            );
            let wanted = if *kind == Kind::JsonList { list } else { map };
            let words = parts.words == [Ty::Int, Ty::Bool, Ty::Int, Ty::Int];
            Some(words && is_list && is_map && own == Some(wanted))
        };
        match is_json() {
            Some(true) => Ok(()),
            _ => Err(format!("{reg} is no {kind:?}")),
        }
    }

    fn expect_constant_text(&self, text: ConstIdx) -> Result<(), String> {
        match self.module.consts.get(text.idx()) {
            Some(Const::Str(_)) => Ok(()),
            Some(_) => Err(format!("{text} is not a String")),
            None => Err(format!("{text} does not exist")),
        }
    }

    /// Checks registers against part of the signature of a native function.
    fn expect_kinds(&self, start: ArgsIdx, want: &[Kind]) -> Result<(), String> {
        let regs = self.arg_list(start, want.len())?;
        regs.iter().zip(want).try_for_each(|(&reg, kind)| {
            let ty = match kind {
                Kind::Int => Ty::Int,
                Kind::Float => Ty::Float,
                Kind::Bool => Ty::Bool,
                Kind::Str => Ty::Str,
                Kind::Bytes => Ty::Bytes,
                Kind::Ints => {
                    let parts = self.expect_list_type(reg)?;
                    return self.expect_same(reg, parts, &Files::sort([Ty::Int]));
                }
                Kind::Strs => {
                    let parts = self.expect_list_type(reg)?;
                    return self.expect_same(reg, parts, &Files::sort([Ty::Str]));
                }
                Kind::Pairs => {
                    let parts = self.expect_list_type(reg)?;
                    return self.expect_same(reg, parts, &Files::sort([Ty::Str, Ty::Str]));
                }
                Kind::JsonList | Kind::JsonMap => return self.expect_json(reg, kind),
                Kind::Link => {
                    return match self.compound(reg)? {
                        Collection::Link => Ok(()),
                        other => Err(format!("{reg} is a {}, expected a Link", other.kind())),
                    };
                }
                Kind::Cells => {
                    let parts = self.expect_list_type(reg)?;
                    let wanted = [Ty::Int, Ty::Int, Ty::Float, Ty::Str, Ty::Bytes];
                    let wanted = Files::sort(wanted);
                    return self.expect_same(reg, parts, &wanted);
                }
            };
            self.expect(reg, ty)
        })
    }

    /// What `instr` does with registers.
    fn access(&self, instr: Instr) -> Access<'m> {
        use Instr::*;
        let list = |start: ArgsIdx, count: usize| {
            // Bounds were established by `check_types`.
            Regs::List(&self.func.args[start.idx()..start.idx() + count])
        };
        // The values for one element of a collection, or what a Task or Channel gives.
        let element = |reg: Reg, start: ArgsIdx| match self.compound(reg) {
            Ok(collection) => list(start, collection.parts().count().total()),
            Err(_) => unreachable!("established by `check_types`"),
        };
        // What is searched, and the values of the key.
        let search = |from: Reg, key: ArgsIdx| {
            let count = match self.collection(from) {
                Ok(Collection::Map { key, .. }) => key.count().total(),
                _ => 1,
            };
            Regs::Key([from], &self.func.args[key.idx()..][..count])
        };
        // The arguments for a function.
        let given = |func: FuncIdx, args: ArgsIdx| {
            let params = self.module.funcs[func.idx()].params;
            list(
                args,
                usize::from(params.words) + usize::from(params.objects),
            )
        };
        let access = |reads, writes| Access {
            reads,
            moves: Regs::None,
            writes,
        };
        match instr {
            LoadConst { dst, .. }
            | LoadObject { dst, .. }
            | LoadInt { dst, .. }
            | LoadBool { dst, .. }
            | New { dst } => access(Regs::None, Regs::One([dst])),
            Copy { dst, src }
            | Share { dst, src }
            | NegInt { dst, src }
            | Convert { dst, src, .. }
            | NegFloat { dst, src }
            | Not { dst, src }
            | IntToFloat { dst, src }
            | FloatToInt { dst, src }
            | Len { dst, src }
            | Keys { dst, map: src }
            | Values { dst, map: src } => access(Regs::One([src]), Regs::One([dst])),
            AddInt { dst, a, b }
            | SubInt { dst, a, b }
            | MulInt { dst, a, b }
            | DivInt { dst, a, b }
            | RemInt { dst, a, b }
            | Calc { dst, a, b, .. }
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
            | EqStr { dst, a, b }
            | LtStr { dst, a, b }
            | LeStr { dst, a, b }
            | Unpack {
                dst,
                from: a,
                at: b,
                ..
            }
            | Get {
                dst,
                from: a,
                at: b,
                ..
            }
            | GetObject {
                dst,
                from: a,
                at: b,
                ..
            }
            | Take {
                dst,
                from: a,
                at: b,
                ..
            } => access(Regs::Two([a, b]), Regs::One([dst])),
            Find { dst, from, key }
            | Locate {
                dst,
                map: from,
                key,
            } => access(search(from, key), Regs::One([dst])),
            Format { dst, args, count } => access(list(args, count.into()), Regs::One([dst])),
            Call {
                func,
                args,
                results,
            } => {
                let callee = &self.module.funcs[func.idx()];
                Access {
                    reads: Regs::None,
                    moves: given(func, args),
                    writes: list(results, callee.results.count().total()),
                }
            }
            Spawn { dst, func, args } => Access {
                reads: Regs::None,
                moves: given(func, args),
                writes: Regs::One([dst]),
            },
            Wait { task, results } => Access {
                reads: Regs::None,
                moves: Regs::One([task]),
                writes: element(task, results),
            },
            Fail { .. } | OpenScope {} | JoinScope {} | CancelScope {} => {
                access(Regs::None, Regs::None)
            }
            Stop { why, .. } => access(Regs::One([why]), Regs::None),
            OpenLimited { limit } => access(Regs::One([limit]), Regs::None),
            Cancel { task } => Access {
                reads: Regs::None,
                moves: Regs::One([task]),
                writes: Regs::None,
            },
            WaitAtMost {
                done,
                task,
                duration,
            } => access(Regs::Two([task, duration]), Regs::One([done])),
            Sleep { duration } => access(Regs::One([duration]), Regs::None),
            NewChannel { dst, size } => access(Regs::One([size]), Regs::One([dst])),
            Send { channel, values } => Access {
                reads: Regs::One([channel]),
                moves: element(channel, values),
                writes: Regs::None,
            },
            Receive { channel, results } => match self.expect_channel(channel) {
                Ok(parts) => access(
                    Regs::One([channel]),
                    list(results, 1 + parts.count().total()),
                ),
                Err(_) => unreachable!("established by `check_types`"),
            },
            Close { channel } => access(Regs::One([channel]), Regs::None),
            JumpIf { cond, .. } | JumpIfNot { cond, .. } => access(Regs::One([cond]), Regs::None),
            Return { values } => {
                access(list(values, self.func.results.count().total()), Regs::None)
            }
            Print { src } | Sort { list: src, .. } => access(Regs::One([src]), Regs::None),
            Native {
                func,
                args,
                results,
            } => access(
                list(args, func.params().len()),
                list(results, func.results().len()),
            ),
            Jump { .. } | Clear { .. } => access(Regs::None, Regs::None),
            Move { dst, src } => Access {
                reads: Regs::None,
                moves: Regs::One([src]),
                writes: Regs::One([dst]),
            },
            Set { to, at, src, .. } | SetObject { to, at, src, .. } => Access {
                reads: Regs::Two([to, at]),
                moves: Regs::One([src]),
                writes: Regs::None,
            },
            Push { list, values } => Access {
                reads: Regs::One([list]),
                moves: element(list, values),
                writes: Regs::None,
            },
            Insert { list, at, values } => Access {
                reads: Regs::Two([list, at]),
                moves: element(list, values),
                writes: Regs::None,
            },
            Fill { dst, count, values } => Access {
                reads: Regs::One([count]),
                moves: element(dst, values),
                writes: Regs::One([dst]),
            },
            Put { map, key, values } => Access {
                reads: search(map, key),
                moves: element(map, values),
                writes: Regs::None,
            },
            Remove { from, at } => access(Regs::Two([from, at]), Regs::None),
        }
    }

    /// True if `instr` leaves nothing in a register that it moves from.
    fn empties(&self, instr: Instr, reg: Reg) -> bool {
        matches!(instr, Instr::Move { .. }) || matches!(self.func.ty(reg), Some(Ty::Collection(_)))
    }

    /// Which bit stands for a register in a `RegSet`.
    fn bit(&self, reg: Reg) -> usize {
        match reg.is_object() {
            true => self.func.regs.words.len() + reg.o(),
            false => reg.w(),
        }
    }

    /// Follows every path through the code, tracking which registers have
    /// definitely been written. Where paths meet, only registers written on
    /// all of them count. The number of open scopes has to be the same on all.
    fn check_paths(&self) -> Check {
        let code = &self.func.code;
        let mut is_target = vec![false; code.len()];
        for to in code.iter().filter_map(|instr| instr.target()) {
            is_target[to.idx()] = true;
        }

        let mut entry = RegSet::new(self.func.regs.count().total());
        for param in 0..self.func.params.words {
            entry.insert(self.bit(Reg::word(param)));
        }
        for param in 0..self.func.params.objects {
            entry.insert(self.bit(Reg::object(param)));
        }
        // What is known at each jump target. These sets only ever shrink, so
        // this reaches a fixed point.
        let mut known: Vec<Option<(RegSet, usize)>> = vec![None; code.len()];
        let mut work = vec![(0, entry, 0)];

        while let Some((start, mut set, mut scopes)) = work.pop() {
            let mut pc = start;
            loop {
                let wrong = |message: &str| Err((Some(pc), message.to_string()));
                if is_target[pc] {
                    match &mut known[pc] {
                        Some((_, open)) if *open != scopes => {
                            return wrong("different scopes are open on the way here");
                        }
                        Some((seen, _)) => {
                            if !seen.intersect(&set) {
                                break;
                            }
                            set = seen.clone();
                        }
                        unseen => *unseen = Some((set.clone(), scopes)),
                    }
                }
                let instr = code[pc];
                match instr {
                    Instr::OpenScope {} | Instr::OpenLimited { .. } => scopes += 1,
                    Instr::Spawn { .. } | Instr::JoinScope {} | Instr::CancelScope {}
                        if scopes == 0 =>
                    {
                        return wrong("no scope is open");
                    }
                    Instr::JoinScope {} | Instr::CancelScope {} => scopes -= 1,
                    Instr::Return { .. } if scopes > 0 => {
                        return wrong("returns with an open scope");
                    }
                    _ => {}
                }
                let access = self.access(instr);
                let unwritten = |reg| (Some(pc), format!("{reg} is read before it is written"));
                // Moves come first. That way an instruction cannot use the same
                // collection twice, not even to store it in itself.
                for &reg in access.moves.iter() {
                    if !set.contains(self.bit(reg)) {
                        return Err(unwritten(reg));
                    }
                    if self.empties(instr, reg) {
                        set.remove(self.bit(reg));
                    }
                }
                let mut reads = access.reads.iter();
                if let Some(&reg) = reads.find(|&&reg| !set.contains(self.bit(reg))) {
                    return Err(unwritten(reg));
                }
                if let Instr::Clear { reg } = instr {
                    set.remove(self.bit(reg));
                }
                for &reg in access.writes.iter() {
                    set.insert(self.bit(reg));
                }
                if let Some(to) = instr.target() {
                    work.push((to.idx(), set.clone(), scopes));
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

struct Access<'a> {
    reads: Regs<'a>,
    /// Read as well, and left unwritten if they hold a collection.
    moves: Regs<'a>,
    writes: Regs<'a>,
}

enum Regs<'a> {
    None,
    One([Reg; 1]),
    Two([Reg; 2]),
    List(&'a [Reg]),
    /// A collection and a key for it.
    Key([Reg; 1], &'a [Reg]),
}

impl Regs<'_> {
    fn iter(&self) -> impl Iterator<Item = &Reg> {
        let (first, rest): (&[Reg], &[Reg]) = match self {
            Regs::None => (&[], &[]),
            Regs::One(regs) => (regs, &[]),
            Regs::Two(regs) => (regs, &[]),
            Regs::List(regs) => (regs, &[]),
            Regs::Key(from, key) => (from, key),
        };
        first.iter().chain(rest)
    }
}

#[derive(Clone)]
struct RegSet(Vec<u64>);

impl RegSet {
    fn new(regs: usize) -> Self {
        RegSet(vec![0; regs.div_ceil(64)])
    }

    fn insert(&mut self, bit: usize) {
        self.0[bit / 64] |= 1 << (bit % 64);
    }

    fn remove(&mut self, bit: usize) {
        self.0[bit / 64] &= !(1 << (bit % 64));
    }

    fn contains(&self, bit: usize) -> bool {
        self.0[bit / 64] & (1 << (bit % 64)) != 0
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
    use crate::{CollectionIdx, ConstIdx, Native, Number, Target, decode, encode};

    const R0: Reg = Reg::word(0);
    const R1: Reg = Reg::word(1);
    const O0: Reg = Reg::object(0);
    const O1: Reg = Reg::object(1);

    fn func(regs: Vec<Ty>, code: Vec<Instr>) -> Function {
        Function {
            name: "main".into(),
            source: 0,
            params: Files::default(),
            results: Files::default(),
            regs: Files::sort(regs),
            args: vec![],
            code,
            debug: vec![],
        }
    }

    fn module(funcs: Vec<Function>) -> Module {
        Module {
            sources: vec!["test".into()],
            collections: vec![
                // A list whose elements can be lists of the same type.
                Collection::List(Files::sort([Ty::Collection(CollectionIdx(0))])),
                Collection::Map {
                    key: Files::sort([Ty::Str]),
                    value: Files::sort([Ty::Int, Ty::Bool]),
                },
            ],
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
            Instr::LoadObject {
                dst: O0,
                value: ConstIdx(0),
            },
            Instr::Print { src: O0 },
            Instr::Return { values: ArgsIdx(0) },
        ];
        let module = module(vec![func(vec![Ty::Str], code)]);
        assert_eq!(decode(&encode(&module)), Ok(module.clone()));
        assert!(verify(module).is_ok());
    }

    #[test]
    fn numbers_are_read_from_bytes() {
        let unpack = |dst, letter| Instr::Unpack {
            dst,
            from: O0,
            at: R0,
            form: Number::from_letter(letter).unwrap(),
        };
        let with = |code: Vec<Instr>| {
            let mut main = func(vec![Ty::Int, Ty::Float, Ty::Bytes, Ty::Str], code);
            main.args = vec![O1, O0];
            module(vec![main])
        };
        let text = Instr::LoadObject {
            dst: O1,
            value: ConstIdx(0),
        };
        let bytes = Instr::Native {
            func: Native::StringToBytes,
            args: ArgsIdx(0),
            results: ArgsIdx(1),
        };
        let at = Instr::LoadInt { dst: R0, value: 1 };
        let good = with(vec![
            text,
            bytes,
            at,
            unpack(R0, b'H'),
            unpack(R1, b'f'),
            RET,
        ]);
        assert_eq!(decode(&encode(&good)), Ok(good.clone()));
        assert!(verify(good).is_ok());
        let code = vec![text, bytes, at, unpack(R0, b'd'), RET];
        rejects(with(code), "r0 is Int, expected Float");
        let code = vec![text, bytes, at, unpack(R1, b'q'), RET];
        rejects(with(code), "r1 is Float, expected Int");
        rejects(
            with(vec![at, unpack(R0, b'q'), RET]),
            "o0 is read before it is written",
        );
        rejects(with(vec![text, bytes, unpack(R1, b'd'), RET]), "r0 is read");
        // There is no such letter.
        let mut code = encode(&with(vec![text, bytes, at, unpack(R0, b'H'), RET]));
        let letter = code.iter().rposition(|&byte| byte == b'H').unwrap();
        code[letter] = b'x';
        assert!(decode(&code).is_err());
    }

    #[test]
    fn checks_lists_that_are_constants() {
        let code = |value| {
            let load = Instr::LoadObject {
                dst: O0,
                value: ConstIdx(value),
            };
            vec![load, Instr::Return { values: ArgsIdx(0) }]
        };
        let with = |table: Table, more: Vec<Const>| {
            let numbers = Ty::Collection(CollectionIdx(2));
            let texts = Ty::Collection(CollectionIdx(3));
            let ty = Ty::Collection(table.of);
            let mut module = module(vec![func(vec![ty], code(more.len() as u32 + 1))]);
            let of = |parts: &[Ty]| Collection::List(Files::sort(parts.iter().copied()));
            module.collections.extend([
                of(&[Ty::Int, Ty::Bool]),
                of(&[Ty::Str]),
                of(&[numbers, texts]),
            ]);
            module.consts.extend(more);
            module.consts.push(Const::List(table));
            module
        };
        let table = |of: u16, size: u32, words: &[i64], objects: &[u32]| Table {
            of: CollectionIdx(of),
            size,
            words: words.to_vec(),
            objects: objects.iter().map(|&at| ConstIdx(at)).collect(),
        };
        let accepts = |module: Module| {
            assert_eq!(decode(&encode(&module)), Ok(module.clone()));
            verify(module).unwrap();
        };
        accepts(with(table(2, 2, &[5, 0, -7, 1], &[]), vec![]));
        accepts(with(table(2, 1000, &[5, 1], &[]), vec![]));
        accepts(with(table(2, 0, &[], &[]), vec![]));
        accepts(with(table(3, 2, &[], &[0, 0]), vec![]));
        accepts(with(table(3, 900, &[], &[0]), vec![]));
        let parts = || {
            [table(2, 1, &[5, 0], &[]), table(3, 1, &[], &[0])]
                .map(Const::List)
                .to_vec()
        };
        accepts(with(table(4, 1, &[], &[1, 2]), parts()));

        let wrong = "wrong number of values";
        rejects(with(table(2, 2, &[5, 0, 7], &[]), vec![]), wrong);
        rejects(with(table(2, 2, &[5, 0], &[0]), vec![]), wrong);
        rejects(with(table(2, 0, &[5], &[]), vec![]), wrong);
        rejects(with(table(2, 3, &[5, 0, 7, 1], &[]), vec![]), wrong);
        rejects(with(table(2, 1, &[5, 2], &[]), vec![]), "Bool");
        let other = "does not fit";
        rejects(with(table(3, 1, &[], &[9]), vec![]), other);
        // Itself, and one that comes after it.
        rejects(with(table(3, 1, &[], &[1]), vec![]), other);
        rejects(with(table(3, 1, &[], &[1]), vec![Const::Int(1)]), other);
        rejects(with(table(4, 1, &[], &[2, 1]), parts()), other);
        // A Map, and nothing.
        rejects(with(table(1, 1, &[1, 1], &[]), vec![]), "type of one");
        let mut unknown = with(table(3, 1, &[], &[0]), vec![]);
        unknown.consts[1] = Const::List(table(9, 1, &[], &[0]));
        rejects(unknown, "type of one");
        let mut confused = with(table(3, 1, &[], &[0]), vec![]);
        confused.funcs[0].regs.objects[0] = Ty::Collection(CollectionIdx(2));
        rejects(confused, "expected c3");
    }

    #[test]
    fn rejects_an_unknown_source_file() {
        let mut lost = func(vec![], vec![Instr::Return { values: ArgsIdx(0) }]);
        lost.source = 1;
        let error = verify(module(vec![lost])).unwrap_err();
        assert!(error.message.contains("source file"), "{}", error.message);
    }

    #[test]
    fn rejects_bad_indices() {
        let ret = Instr::Return { values: ArgsIdx(0) };
        rejects_code(vec![], vec![Instr::Print { src: R0 }, ret], "r0 does not");
        rejects_code(
            vec![Ty::Str],
            vec![Instr::Print { src: O1 }, ret],
            "o1 does not",
        );
        let load = Instr::LoadObject {
            dst: O0,
            value: ConstIdx(9),
        };
        rejects_code(vec![Ty::Str], vec![load, ret], "k9 does not exist");
        rejects_code(vec![], vec![Instr::Jump { to: Target(5) }], "jump leaves");
        let call = Instr::Call {
            func: FuncIdx(7),
            args: ArgsIdx(0),
            results: ArgsIdx(0),
        };
        rejects_code(vec![], vec![call, ret], "f7 does not exist");
        let format = Instr::Format {
            dst: O0,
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
            RET,
        ];
        rejects_code(vec![Ty::Int, Ty::Float], code, "r1 is Float, expected Int");
    }

    #[test]
    fn rejects_registers_in_the_wrong_file() {
        let map = Ty::Collection(CollectionIdx(1));
        let regs = vec![Ty::Int, Ty::Int, Ty::Str, Ty::Str, map];
        let map = Reg::object(2);
        let (at, part, value) = (R0, 0, ConstIdx(0));
        for instr in [
            Instr::Copy { dst: O0, src: O1 },
            Instr::Share { dst: R0, src: R1 },
            Instr::Move { dst: R0, src: R1 },
            Instr::Clear { reg: R0 },
            Instr::LoadConst { dst: O0, value },
            Instr::LoadObject { dst: R0, value },
            Instr::Get {
                dst: O0,
                from: map,
                at,
                part,
            },
            Instr::GetObject {
                dst: R0,
                from: map,
                at,
                part,
            },
            Instr::Set {
                to: map,
                at,
                part,
                src: O0,
            },
            Instr::SetObject {
                to: map,
                at,
                part,
                src: R0,
            },
        ] {
            rejects_code(regs.clone(), vec![instr, RET], "wrong file");
        }
        let mut mixed = func(vec![], vec![RET]);
        mixed.regs.words = vec![Ty::Str];
        rejects(module(vec![mixed.clone()]), "does not exist here");
        mixed.regs = Files::default();
        mixed.results.objects = vec![Ty::Int];
        let main = func(vec![], vec![RET]);
        rejects(module(vec![main, mixed]), "does not exist here");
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
            Instr::Return { values: ArgsIdx(0) },
        ];
        rejects_code(vec![Ty::Bool, Ty::Int], code, "r1 is read before");
    }

    #[test]
    fn rejects_calls_that_break_the_signature() {
        let mut callee = func(vec![Ty::Int], vec![Instr::Return { values: ArgsIdx(0) }]);
        callee.params.words = 1;
        let mut caller = func(
            vec![Ty::Int, Ty::Bool],
            vec![
                Instr::LoadBool {
                    dst: R1,
                    value: true,
                },
                Instr::Call {
                    func: FuncIdx(1),
                    args: ArgsIdx(0),
                    results: ArgsIdx(0),
                },
                Instr::Return { values: ArgsIdx(0) },
            ],
        );
        rejects(module(vec![caller.clone(), callee.clone()]), "out of range");
        caller.args = vec![R1];
        rejects(module(vec![caller, callee]), "r1 is Bool, expected Int");
    }

    #[test]
    fn checks_every_result_of_a_call() {
        let mut callee = func(
            vec![Ty::Int, Ty::Bool],
            vec![
                Instr::LoadInt { dst: R0, value: 1 },
                Instr::LoadBool {
                    dst: R1,
                    value: true,
                },
                Instr::Return { values: ArgsIdx(0) },
            ],
        );
        callee.results = Files::sort([Ty::Int, Ty::Bool]);
        callee.args = vec![R0, R1];
        let mut caller = func(
            vec![Ty::Int, Ty::Bool],
            vec![
                Instr::Call {
                    func: FuncIdx(1),
                    args: ArgsIdx(0),
                    results: ArgsIdx(0),
                },
                // Both were written by the call.
                Instr::Print { src: R0 },
                Instr::Print { src: R1 },
                Instr::Return { values: ArgsIdx(0) },
            ],
        );
        caller.args = vec![R0, R1];
        assert!(verify(module(vec![caller.clone(), callee.clone()])).is_ok());

        let mut wrong = caller.clone();
        wrong.args = vec![R1, R0];
        rejects(
            module(vec![wrong, callee.clone()]),
            "r1 is Bool, expected Int",
        );
        let mut short = caller;
        short.args = vec![R0];
        rejects(module(vec![short, callee.clone()]), "out of range");
        callee.args = vec![R0];
        let main = func(vec![], vec![Instr::Return { values: ArgsIdx(0) }]);
        rejects(module(vec![main, callee]), "out of range");
    }

    #[test]
    fn rejects_malformed_functions() {
        let mut bad = func(vec![], vec![Instr::Return { values: ArgsIdx(0) }]);
        bad.params.words = 1;
        let main = func(vec![], vec![Instr::Return { values: ArgsIdx(0) }]);
        rejects(module(vec![main.clone(), bad.clone()]), "more parameters");
        bad.params = Files {
            words: 0,
            objects: 1,
        };
        rejects(module(vec![main.clone(), bad]), "more parameters");
        let mut bad = module(vec![main]);
        bad.entry = FuncIdx(3);
        rejects(bad, "entry function does not exist");
    }

    const TREE: Ty = Ty::Collection(CollectionIdx(0));
    const RET: Instr = Instr::Return { values: ArgsIdx(0) };

    fn with_args(regs: Vec<Ty>, args: Vec<Reg>, code: Vec<Instr>) -> Module {
        let mut main = func(regs, code);
        main.args = args;
        module(vec![main])
    }

    #[test]
    fn collections_can_be_moved_only_once() {
        let new = |dst| Instr::New { dst };
        let push = Instr::Push {
            list: O0,
            values: ArgsIdx(0),
        };
        let code = vec![new(O0), new(O1), push, RET];
        let good = with_args(vec![TREE, TREE], vec![O1], code);
        assert_eq!(decode(&encode(&good)), Ok(good.clone()));
        assert!(verify(good).is_ok());

        // Those that are moved into a new one leave their register before it is written.
        let count = Instr::LoadInt { dst: R0, value: 3 };
        let fill = |dst| Instr::Fill {
            dst,
            count: R0,
            values: ArgsIdx(0),
        };
        for dst in [O0, O1] {
            let code = vec![count, new(O1), fill(dst), RET];
            let good = with_args(vec![Ty::Int, TREE, TREE], vec![O1], code);
            assert_eq!(decode(&encode(&good)), Ok(good.clone()));
            assert!(verify(good).is_ok());
        }
        let regs = || vec![Ty::Int, TREE, TREE];
        let code = vec![new(O1), fill(O0), RET];
        rejects(with_args(regs(), vec![O1], code), "r0 is read");
        let code = vec![count, new(O1), fill(O0), fill(O0), RET];
        rejects(with_args(regs(), vec![O1], code), "o1 is read");
        let code = vec![count, fill(O0), RET];
        rejects(with_args(regs(), vec![R0], code), "r0");

        let code = vec![new(O0), new(O1), push, push, RET];
        rejects(with_args(vec![TREE, TREE], vec![O1], code), "o1 is read");
        // A list inside itself would never be freed.
        let code = vec![new(O0), push, RET];
        rejects(with_args(vec![TREE], vec![O0], code), "o0 is read");
        let code = vec![
            new(O0),
            Instr::Clear { reg: O0 },
            Instr::Len { dst: R0, src: O0 },
            RET,
        ];
        rejects_code(vec![TREE, Ty::Int], code, "o0 is read");
    }

    #[test]
    fn a_call_cannot_be_given_the_same_collection_twice() {
        let mut callee = func(vec![TREE, TREE], vec![RET]);
        callee.params.objects = 2;
        let call = Instr::Call {
            func: FuncIdx(1),
            args: ArgsIdx(0),
            results: ArgsIdx(0),
        };
        let mut main = func(vec![TREE], vec![Instr::New { dst: O0 }, call, RET]);
        main.args = vec![O0, O0];
        rejects(module(vec![main, callee]), "o0 is read");
    }

    #[test]
    fn rejects_wrong_use_of_collections() {
        let map = Ty::Collection(CollectionIdx(1));
        let get = |part| Instr::Get {
            dst: R0,
            from: O0,
            at: R0,
            part,
        };
        rejects_code(vec![map, Ty::Int], vec![get(1), RET], "r0 is Int, expected");
        rejects_code(vec![map, Ty::Int], vec![get(2), RET], "have no word 2");
        let get = |dst, from, part| Instr::GetObject {
            dst,
            from,
            at: R0,
            part,
        };
        let regs = vec![map, Ty::Str, Ty::Int];
        rejects_code(regs.clone(), vec![get(O1, O0, 0), RET], "have no object 0");
        rejects_code(regs.clone(), vec![get(O0, O1, 0), RET], "a collection");
        rejects_code(regs, vec![get(O0, R0, 0), RET], "a collection");
        let take = Instr::Take {
            dst: O1,
            from: O0,
            at: R0,
            part: 0,
        };
        let regs = vec![map, Ty::Str, Ty::Int];
        rejects_code(regs, vec![take, RET], "a collection");
        let print = Instr::Print { src: O0 };
        rejects_code(vec![map], vec![print, RET], "a plain value");
        let keys = Instr::Keys { dst: O0, map: O1 };
        rejects_code(vec![TREE, map], vec![keys, RET], "of the wrong type");
        let unknown = Ty::Collection(CollectionIdx(9));
        rejects_code(vec![unknown], vec![RET], "type that does not exist");
    }

    #[test]
    fn rejects_malformed_collection_types() {
        let with = |collection| {
            let mut module = module(vec![func(vec![], vec![RET])]);
            module.collections.push(collection);
            module
        };
        rejects(
            with(Collection::List(Files::default())),
            "wrong number of parts",
        );
        let unknown = Ty::Collection(CollectionIdx(9));
        rejects(
            with(Collection::List(Files::sort([unknown]))),
            "does not exist",
        );
        let map = |key: &[Ty]| Collection::Map {
            key: Files::sort(key.iter().copied()),
            value: Files::sort([Ty::Int]),
        };
        assert!(verify(with(map(&[Ty::Int, Ty::Str, Ty::Int, Ty::Bool]))).is_ok());
        rejects(with(map(&[Ty::Float])), "cannot be the key");
        rejects(with(map(&[Ty::Int, Ty::Float])), "cannot be the key");
        rejects(with(map(&[])), "wrong number of parts");
        rejects(
            with(map(&[Ty::Int; MAX_PARTS + 1])),
            "wrong number of parts",
        );
        // A word among the objects.
        let mixed = Collection::Map {
            key: Files {
                words: vec![],
                objects: vec![Ty::Int],
            },
            value: Files::sort([Ty::Int]),
        };
        rejects(with(mixed), "cannot be the key");
    }

    #[test]
    fn checks_the_signature_of_native_functions() {
        let load = |dst| Instr::LoadObject {
            dst,
            value: ConstIdx(0),
        };
        let native = |func| Instr::Native {
            func,
            args: ArgsIdx(0),
            results: ArgsIdx(2),
        };
        let with = |types: &[Ty], args: &[Reg], func| {
            let code = vec![load(O0), load(O1), native(func), RET];
            let types = [&[Ty::Str, Ty::Str], types].concat();
            with_args(types, args.to_vec(), code)
        };
        let good = with(&[Ty::Bool], &[O0, O1, R0], Native::Contains);
        assert_eq!(decode(&encode(&good)), Ok(good.clone()));
        assert!(verify(good).is_ok());

        let found = [O0, O1, R0, R1];
        assert!(verify(with(&[Ty::Int, Ty::Int], &found, Native::Find)).is_ok());
        let wrong = with(&[Ty::Int, Ty::Float], &found, Native::Find);
        rejects(wrong, "r1 is Float, expected Int");
        let wrong = with(&[Ty::Int], &found[..3], Native::Find);
        rejects(wrong, "out of range");
        let wrong = with(&[Ty::Int], &[O0, R0, R0], Native::Contains);
        rejects(wrong, "r0 is Int, expected Str");
        // A list, but not of strings.
        let wrong = with(&[TREE], &[O0, O1, Reg::object(2)], Native::Split);
        rejects(wrong, "of the wrong type");
        let code = vec![load(O0), native(Native::Contains), RET];
        let unwritten = with_args(vec![Ty::Str, Ty::Str, Ty::Bool], vec![O0, O1, R0], code);
        rejects(unwritten, "o1 is read");
    }

    /// The parts of a Json, with a List of them as type 2 and a Map as type 3.
    #[test]
    fn json_functions_need_exactly_the_types_of_a_json() {
        let ty = |n| Ty::Collection(CollectionIdx(n));
        let words = [Ty::Int, Ty::Bool, Ty::Int, Ty::Int];
        let parts = |list, map| Files {
            words: words.to_vec(),
            objects: vec![Ty::Str, list, map],
        };
        let of_text = |value| Collection::Map {
            key: Files::sort([Ty::Str]),
            value,
        };
        let build = |list: Collection, map: Collection, result: Ty| {
            let load = Instr::LoadObject {
                dst: O0,
                value: ConstIdx(0),
            };
            let parse = Instr::Native {
                func: Native::ParseJson,
                args: ArgsIdx(0),
                results: ArgsIdx(1),
            };
            let own = [&[Ty::Int], &words[..], &[Ty::Str, Ty::Str, result, ty(3)]].concat();
            let results = (0..5).map(Reg::word).chain((1..4).map(Reg::object));
            let args = std::iter::once(O0).chain(results).collect();
            let mut module = with_args(own, args, vec![load, parse, RET]);
            module.collections.extend([list, map]);
            module
        };
        let good = parts(ty(2), ty(3));
        let list = || Collection::List(good.clone());
        let map = || of_text(good.clone());
        assert!(verify(build(list(), map(), ty(2))).is_ok());

        let numbers = Collection::Map {
            key: Files::sort([Ty::Int]),
            value: good.clone(),
        };
        let floats = Files {
            words: vec![Ty::Int, Ty::Bool, Ty::Float, Ty::Int],
            ..good.clone()
        };
        for (list, map, result) in [
            // The list and the map swapped, or one of them twice.
            (list(), map(), ty(3)),
            (map(), list(), ty(2)),
            (Collection::List(parts(ty(2), ty(2))), map(), ty(2)),
            (Collection::List(parts(ty(3), ty(3))), map(), ty(2)),
            // Lists of something else.
            (Collection::List(parts(ty(0), ty(3))), map(), ty(2)),
            (Collection::List(floats.clone()), of_text(floats), ty(2)),
            (Collection::List(Files::sort([Ty::Str])), map(), ty(2)),
            (list(), numbers, ty(2)),
            (list(), of_text(Files::sort([Ty::Str])), ty(2)),
            (list(), map(), TREE),
            (list(), map(), Ty::Str),
        ] {
            rejects(build(list, map, result), " is no Json");
        }
    }

    #[test]
    fn only_lists_of_plain_values_can_be_sorted() {
        let sort = |parts: &[Ty]| {
            let code = vec![
                Instr::New { dst: O0 },
                Instr::Sort {
                    list: O0,
                    unsigned: false,
                },
                RET,
            ];
            let mut module = module(vec![func(vec![Ty::Collection(CollectionIdx(2))], code)]);
            let parts = Files::sort(parts.iter().copied());
            module.collections.push(Collection::List(parts));
            module
        };
        for parts in [
            &[Ty::Int][..],
            &[Ty::Float],
            &[Ty::Str],
            &[Ty::Int, Ty::Int],
        ] {
            assert!(verify(sort(parts)).is_ok());
        }
        for parts in [&[Ty::Bool][..], &[TREE], &[Ty::Int, Ty::Float]] {
            rejects(sort(parts), "has no order");
        }
        let map = Ty::Collection(CollectionIdx(1));
        let code = vec![
            Instr::New { dst: O0 },
            Instr::Sort {
                list: O0,
                unsigned: false,
            },
            RET,
        ];
        rejects_code(vec![map], code, "expected a List");
    }

    /// A function that starts tasks. `Task` is a Task that gives an Int, and
    /// `Other` one that gives nothing. The function `f1` gives an Int.
    fn with_tasks(code: Vec<Instr>) -> Module {
        let list = Ty::Collection(CollectionIdx(0));
        let regs = vec![TASK, OTHER, list, Ty::Int, Ty::Bool];
        let mut main = func([regs, vec![Ty::Str]].concat(), code);
        main.args = vec![R0, Reg::object(3)];
        let one = vec![Instr::LoadInt { dst: R0, value: 1 }, RET];
        let mut one = func(vec![Ty::Int], one);
        one.results = Files::sort([Ty::Int]);
        one.args = vec![R0];
        let mut module = module(vec![main, one]);
        let results = [Files::sort([Ty::Int]), Files::default()];
        module.collections.extend(results.map(Collection::Task));
        module
    }

    const TASK: Ty = Ty::Collection(CollectionIdx(2));
    const OTHER: Ty = Ty::Collection(CollectionIdx(3));
    const LOAD: Instr = Instr::LoadInt { dst: R0, value: 1 };
    const OPEN: Instr = Instr::OpenScope {};
    const JOIN: Instr = Instr::JoinScope {};
    const CANCEL: Instr = Instr::CancelScope {};

    fn spawn(dst: Reg) -> Instr {
        Instr::Spawn {
            dst,
            func: FuncIdx(1),
            args: ArgsIdx(0),
        }
    }

    fn limited(limit: Reg) -> Instr {
        Instr::OpenLimited { limit }
    }

    fn wait(task: Reg, results: u16) -> Instr {
        Instr::Wait {
            task,
            results: ArgsIdx(results),
        }
    }

    fn cancel(task: Reg) -> Instr {
        Instr::Cancel { task }
    }

    fn at_most(done: Reg, task: Reg, duration: Reg) -> Instr {
        Instr::WaitAtMost {
            done,
            task,
            duration,
        }
    }

    #[test]
    fn accepts_tasks_and_round_trips() {
        for code in [
            vec![
                OPEN,
                spawn(O0),
                wait(O0, 0),
                Instr::Print { src: R0 },
                JOIN,
                RET,
            ],
            vec![OPEN, OPEN, spawn(O0), CANCEL, JOIN, RET],
            vec![LOAD, limited(R0), OPEN, spawn(O0), JOIN, JOIN, RET],
            // The task stays where it is until it is taken or stopped.
            vec![
                LOAD,
                OPEN,
                spawn(O0),
                at_most(R1, O0, R0),
                at_most(R1, O0, R0),
                cancel(O0),
                JOIN,
                RET,
            ],
            // Something for a variable without a task.
            vec![Instr::New { dst: O1 }, Instr::Clear { reg: O1 }, RET],
        ] {
            let module = with_tasks(code);
            assert_eq!(decode(&encode(&module)), Ok(module.clone()));
            verify(module).unwrap();
        }
    }

    #[test]
    fn rejects_scopes_that_do_not_match() {
        let jump = |to| Instr::Jump { to: Target(to) };
        let load = Instr::LoadBool {
            dst: R0,
            value: true,
        };
        let skip = |to| Instr::JumpIf {
            cond: R0,
            to: Target(to),
        };
        for (code, message) in [
            (vec![spawn(O0), RET], "no scope is open"),
            (vec![JOIN, RET], "no scope is open"),
            (vec![CANCEL, RET], "no scope is open"),
            (vec![OPEN, JOIN, JOIN, RET], "no scope is open"),
            (vec![OPEN, RET], "returns with an open scope"),
            (vec![OPEN, OPEN, CANCEL, RET], "returns with an open scope"),
            (vec![LOAD, limited(R0), RET], "returns with an open scope"),
            (
                vec![limited(R0), JOIN, RET],
                "r0 is read before it is written",
            ),
            // One more in each turn of a loop.
            (vec![OPEN, jump(0)], "different scopes are open"),
        ] {
            rejects(with_tasks(code), message);
        }
        // Open only if the jump is not taken.
        let code = vec![load, skip(3), OPEN, JOIN, RET];
        rejects_code(vec![Ty::Bool], code, "different scopes are open");
        let code = vec![load, OPEN, skip(5), JOIN, RET, CANCEL, RET];
        let module = module(vec![func(vec![Ty::Bool], code)]);
        verify(module).unwrap();
    }

    #[test]
    fn checks_what_failing_says() {
        let fail = |text| Instr::Fail {
            text: ConstIdx(text),
        };
        let with = |code| {
            let mut module = module(vec![func(vec![Ty::Str], code)]);
            module.consts = vec![Const::Int(1), Const::Str("n > 0".into())];
            module
        };
        // Nothing comes after it, so open scopes do not matter.
        let good = with(vec![OPEN, fail(1)]);
        assert_eq!(decode(&encode(&good)), Ok(good.clone()));
        verify(good).unwrap();
        rejects(with(vec![fail(0)]), "is not a String");
        rejects(with(vec![fail(2)]), "does not exist");

        let stop = |text, why| Instr::Stop {
            text: ConstIdx(text),
            why,
        };
        let load = Instr::LoadObject {
            dst: O0,
            value: ConstIdx(1),
        };
        let good = with(vec![OPEN, load, stop(1, O0)]);
        assert_eq!(decode(&encode(&good)), Ok(good.clone()));
        verify(good).unwrap();
        rejects(with(vec![load, stop(0, O0)]), "is not a String");
        rejects(with(vec![load, stop(2, O0)]), "does not exist");
        let mut number = with(vec![load, stop(1, R0)]);
        number.funcs[0].regs = Files::sort(vec![Ty::Int, Ty::Str]);
        rejects(number, "r0 is Int, expected Str");
        rejects(with(vec![stop(1, O0)]), "o0 is read before it is written");
    }

    #[test]
    fn rejects_tasks_of_the_wrong_type() {
        let list = Reg::object(2);
        let part = Instr::GetObject {
            dst: O0,
            from: O0,
            at: R0,
            part: 0,
        };
        for (instr, message) in [
            (spawn(O1), "o1 is a Task with other results"),
            (spawn(list), "o2 is a List, expected a Task"),
            (spawn(R0), "expected"),
            (wait(list, 0), "o2 is a List, expected a Task"),
            (wait(Reg::object(3), 0), "expected"),
            // The result is an Int, and not a String.
            (wait(O0, 1), "expected"),
            (wait(O0, 2), "out of range"),
            (cancel(list), "o2 is a List, expected a Task"),
            (cancel(R0), "expected"),
            (at_most(R0, O0, R0), "r0 is Int, expected Bool"),
            (at_most(R1, list, R0), "o2 is a List, expected a Task"),
            (at_most(R1, O0, R1), "r1 is Bool, expected Int"),
            (at_most(R1, O0, O0), "expected Int"),
            (Instr::Sleep { duration: R1 }, "r1 is Bool, expected Int"),
            (limited(R1), "r1 is Bool, expected Int"),
            (limited(O0), "expected Int"),
            (part, "o0 is a Task, expected a List or Map"),
            (Instr::Len { dst: R0, src: O0 }, "o0 is a Task"),
            (
                Instr::Sort {
                    list: O0,
                    unsigned: false,
                },
                "o0 is a Task",
            ),
            (Instr::Print { src: O0 }, "expected"),
        ] {
            rejects(with_tasks(vec![OPEN, instr, JOIN, RET]), message);
        }
        let mut module = with_tasks(vec![RET]);
        module.collections[2] = Collection::Task(Files::sort([Ty::Int; MAX_PARTS + 1]));
        rejects(module, "wrong number of parts");
    }

    /// A function with a Channel in `o0` that carries an Int and a String, and with
    /// one in `o1` that carries the first kind.
    fn with_channels(code: Vec<Instr>) -> Module {
        let (first, second) = (CollectionIdx(0), CollectionIdx(1));
        let regs = vec![
            Ty::Collection(first),
            Ty::Collection(second),
            Ty::Str,
            Ty::Int,
            Ty::Bool,
            Ty::Int,
        ];
        let mut main = func(regs, code);
        let text = Reg::object(2);
        // What to send or receive, first for `o0` and then for `o1`.
        main.args = vec![R0, Reg::word(2), text, R0, O0, R1, R0, text];
        let mut module = module(vec![main]);
        let parts = [
            Files::sort([Ty::Int, Ty::Str]),
            Files::sort([Ty::Collection(first)]),
        ];
        module.collections = parts.map(Collection::Channel).to_vec();
        module
    }

    fn new(dst: Reg) -> Instr {
        Instr::NewChannel { dst, size: R0 }
    }

    fn send(channel: Reg, values: u16) -> Instr {
        Instr::Send {
            channel,
            values: ArgsIdx(values),
        }
    }

    fn receive(channel: Reg, results: u16) -> Instr {
        Instr::Receive {
            channel,
            results: ArgsIdx(results),
        }
    }

    #[test]
    fn accepts_channels_and_round_trips() {
        let (close, clear) = (Instr::Close { channel: O0 }, Instr::Clear { reg: O0 });
        for code in [
            // What was received can be sent on.
            vec![
                LOAD,
                new(O0),
                receive(O0, 0),
                send(O0, 1),
                close,
                close,
                RET,
            ],
            // Sending a Channel moves it, and receiving one writes it again.
            vec![
                LOAD,
                new(O0),
                new(O1),
                send(O1, 4),
                receive(O1, 3),
                close,
                RET,
            ],
            vec![Instr::New { dst: O0 }, clear, RET],
        ] {
            let module = with_channels(code);
            assert_eq!(decode(&encode(&module)), Ok(module.clone()));
            verify(module).unwrap();
        }
    }

    #[test]
    fn rejects_channels_that_are_used_wrongly() {
        let close = |channel| Instr::Close { channel };
        for (instr, message) in [
            (new(Reg::object(2)), "o2 is Str, expected a collection"),
            (Instr::NewChannel { dst: O0, size: R1 }, "expected Int"),
            (send(O0, 3), "o0 is c0, expected Str"),
            (send(O0, 7), "out of range"),
            (send(O1, 1), "expected"),
            (receive(O0, 5), "r1 is Bool, expected Int"),
            (receive(O0, 6), "out of range"),
            (receive(R0, 0), "expected a collection"),
            (close(Reg::object(2)), "expected a collection"),
            (Instr::Len { dst: R0, src: O0 }, "o0 is a Channel"),
            (Instr::Cancel { task: O0 }, "o0 is a Channel"),
            (send(O0, 1), "is read before it is written"),
            (close(O0), "o0 is read before it is written"),
        ] {
            rejects(with_channels(vec![instr, RET]), message);
        }
        let code = vec![LOAD, new(O0), new(O1), send(O1, 4), close(O0), RET];
        rejects(with_channels(code), "o0 is read before it is written");
        for collection in [Collection::List, Collection::Task] {
            let mut module = with_channels(vec![LOAD, new(O0), RET]);
            module.collections[0] = collection(Files::sort([Ty::Int]));
            rejects(module, "expected a Channel");
        }
        let mut module = with_channels(vec![RET]);
        module.collections[0] = Collection::Channel(Files::default());
        rejects(module, "wrong number of parts");
    }

    #[test]
    fn no_channel_can_carry_itself() {
        let ty = |index: usize| Ty::Collection(CollectionIdx(index as u16));
        let list = |parts: &[usize]| Collection::List(Files::sort(parts.iter().map(|&i| ty(i))));
        let channel =
            |parts: &[usize]| Collection::Channel(Files::sort(parts.iter().map(|&i| ty(i))));
        let last = || Collection::List(Files::sort([Ty::Int]));
        let check = |collections: Vec<Collection>| {
            let mut module = module(vec![func(vec![], vec![RET])]);
            module.collections = collections;
            verify(module).is_ok()
        };
        // Lists can contain themselves, also with a Channel next to that.
        assert!(check(vec![list(&[0])]));
        assert!(check(vec![list(&[0, 1]), channel(&[2]), last()]));
        assert!(check(vec![
            list(&[1]),
            list(&[0, 2]),
            channel(&[3]),
            last()
        ]));
        // As can what is in a Channel.
        assert!(check(vec![channel(&[1]), list(&[1, 2]), last()]));
        assert!(check(vec![channel(&[1, 2]), channel(&[2]), last()]));

        assert!(!check(vec![channel(&[0])]));
        assert!(!check(vec![channel(&[1]), channel(&[0])]));
        assert!(!check(vec![list(&[1]), channel(&[0])]));
        assert!(!check(vec![
            last(),
            channel(&[0, 2]),
            list(&[0, 3]),
            list(&[2, 1])
        ]));
        // The way back from 2 leads to 1, which was looked at before.
        assert!(!check(vec![list(&[1, 2]), list(&[0]), channel(&[1])]));

        // Compared with trying every way for random types.
        let mut state = 1_u64;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let mut bad = 0;
        for _ in 0..5_000 {
            let count = 2 + below(6);
            let mut all = vec![last()];
            for _ in 1..count {
                let parts: Vec<usize> = (0..1 + below(2)).map(|_| below(count)).collect();
                all.push([list(&parts), channel(&parts)][below(2)].clone());
            }
            let leads_back = |start: usize| {
                let (mut seen, mut left) = (vec![false; count], vec![start]);
                while let Some(at) = left.pop() {
                    for part in &all[at].parts().objects {
                        let Ty::Collection(part) = part else { continue };
                        if !std::mem::replace(&mut seen[part.idx()], true) {
                            left.push(part.idx());
                        }
                    }
                }
                seen[start]
            };
            let is_bad = |i: usize| matches!(all[i], Collection::Channel(_)) && leads_back(i);
            let is_bad = (0..count).any(is_bad);
            assert_eq!(check(all.clone()), !is_bad, "{all:?}");
            bad += usize::from(is_bad);
        }
        assert!((1_000..4_000).contains(&bad), "{bad}");
    }

    #[test]
    fn long_chains_of_types_are_no_problem() {
        let chain = |last: Ty| {
            let mut module = module(vec![func(vec![], vec![RET])]);
            let next = (1..60_000).map(|i| Ty::Collection(CollectionIdx(i)));
            let types = next.chain([last]);
            module.collections = types
                .map(|ty| Collection::Channel(Files::sort([ty])))
                .collect();
            module
        };
        verify(chain(Ty::Int)).unwrap();
        let first = Ty::Collection(CollectionIdx(0));
        rejects(chain(first), "can carry a Channel of the same type");
    }

    #[test]
    fn a_task_gives_its_results_once() {
        let code = vec![OPEN, spawn(O0), wait(O0, 0), wait(O0, 0), JOIN, RET];
        rejects(with_tasks(code), "o0 is read before it is written");
        let code = vec![OPEN, wait(O0, 0), JOIN, RET];
        rejects(with_tasks(code), "o0 is read before it is written");
        for (last, message) in [
            (wait(O0, 0), "o0 is read before"),
            (cancel(O0), "o0 is read before"),
            (at_most(R1, O0, R0), "o0 is read before"),
        ] {
            let code = vec![OPEN, spawn(O0), cancel(O0), last, JOIN, RET];
            rejects(with_tasks(code), message);
        }
        let code = vec![Instr::Sleep { duration: R0 }, RET];
        rejects_code(vec![Ty::Int], code, "r0 is read before it is written");
        let mut module = with_tasks(vec![OPEN, spawn(O0), JOIN, RET]);
        module.funcs[1].params.words = 1;
        rejects(module, "r0 is read before it is written");
    }
}
