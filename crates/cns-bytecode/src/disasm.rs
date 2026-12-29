use std::fmt::Write;

use crate::{Collection, Const, Files, FuncIdx, Module, Ty};

/// A readable listing of a module. Works on unverified bytecode too.
pub fn disassemble(module: &Module) -> String {
    let mut out = String::new();
    // Writing to a String cannot fail.
    let _ = write_module(&mut out, module);
    out
}

fn write_module(out: &mut String, module: &Module) -> std::fmt::Result {
    for (i, collection) in module.collections.iter().enumerate() {
        let parts = list(collection.parts());
        match collection {
            Collection::List(_) => writeln!(out, "c{i} = List {parts}")?,
            Collection::Map { key, .. } => writeln!(out, "c{i} = Map {} {parts}", list(key))?,
            Collection::Task(_) => writeln!(out, "c{i} = Task {parts}")?,
            Collection::Channel(_) => writeln!(out, "c{i} = Channel {parts}")?,
            Collection::Link => writeln!(out, "c{i} = Link")?,
        }
    }
    for (i, value) in module.consts.iter().enumerate() {
        match value {
            Const::Int(n) => writeln!(out, "k{i} = {n}")?,
            Const::Float(f) => writeln!(out, "k{i} = {f:?}")?,
            Const::Str(s) => writeln!(out, "k{i} = {s:?}")?,
            Const::List(table) => {
                let objects = table.objects.iter().map(|object| object.to_string());
                let objects: Vec<String> = objects.collect();
                let (of, size, words) = (table.of, table.size, &table.words);
                writeln!(out, "k{i} = {of} {size} {words:?} [{}]", objects.join(", "))?;
            }
        }
    }
    for (i, func) in module.funcs.iter().enumerate() {
        let entry = if module.entry == FuncIdx(i as u16) {
            " (entry)"
        } else {
            ""
        };
        writeln!(out, "\nf{i} {}{entry}", func.name)?;
        if let Some(source) = module.sources.get(func.source as usize) {
            writeln!(out, "  from   {source}")?;
        }
        let results = list(&func.results);
        let params = func.params;
        let params = format!("{} words, {} objects", params.words, params.objects);
        writeln!(out, "  params {params}, returns {results}")?;
        write!(out, "  regs  ")?;
        for (r, ty) in func.regs.words.iter().enumerate() {
            write!(out, " r{r}:{ty}")?;
        }
        for (o, ty) in func.regs.objects.iter().enumerate() {
            write!(out, " o{o}:{ty}")?;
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

fn list(types: &Files<Vec<Ty>>) -> String {
    let types: Vec<String> = types.iter().map(|ty| ty.to_string()).collect();
    format!("[{}]", types.join(", "))
}
