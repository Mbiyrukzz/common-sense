use std::fmt::Write;

use crate::{Const, FuncIdx, Module};

/// A readable listing of a module. Works on unverified bytecode too.
pub fn disassemble(module: &Module) -> String {
    let mut out = String::new();
    // Writing to a String cannot fail.
    let _ = write_module(&mut out, module);
    out
}

fn write_module(out: &mut String, module: &Module) -> std::fmt::Result {
    writeln!(out, "; {}", module.source_name)?;
    for (i, value) in module.consts.iter().enumerate() {
        match value {
            Const::Int(n) => writeln!(out, "k{i} = {n}")?,
            Const::Float(f) => writeln!(out, "k{i} = {f:?}")?,
            Const::Str(s) => writeln!(out, "k{i} = {s:?}")?,
        }
    }
    for (i, func) in module.funcs.iter().enumerate() {
        let entry = if module.entry == FuncIdx(i as u16) {
            " (entry)"
        } else {
            ""
        };
        writeln!(out, "\nf{i} {}{entry}", func.name)?;
        writeln!(out, "  params {}, returns {:?}", func.params, func.results)?;
        write!(out, "  regs  ")?;
        for (r, ty) in func.regs.iter().enumerate() {
            write!(out, " r{r}:{ty:?}")?;
        }
        writeln!(out)?;
        if !func.args.is_empty() {
            write!(out, "  args  ")?;
            for (a, reg) in func.args.iter().enumerate() {
                write!(out, " a{a}:{reg}")?;
            }
            writeln!(out)?;
        }
        for (pc, instr) in func.code.iter().enumerate() {
            let text = instr.to_string();
            match func.debug.get(pc) {
                Some(pos) => writeln!(out, "  {pc:>4}  {text:<32} ; line {}", pos.line)?,
                None => writeln!(out, "  {pc:>4}  {text}")?,
            }
        }
    }
    Ok(())
}
