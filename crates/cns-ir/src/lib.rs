//! From checked program to bytecode, by way of MIR: a control-flow graph in
//! which every step and every temporary is explicit.

mod arrays;
mod channels;
mod codegen;
mod collections;
mod externals;
mod godot;
mod layout;
mod lower;
pub mod mir;
mod native;
mod ownership;
mod raw;
mod tasks;
mod transactions;

use cns_bytecode::Module;
use cns_sema::hir;
use cns_syntax::{Diagnostic, Sources, is_std};

pub use native::{CFile, CProgram, Function, Library, NativeLimits, is_in_javascript};

/// Compiles a checked program. This fails if a value is used after it was
/// moved, if a transaction is never committed, or if the program is too large for the bytecode
/// format.
pub fn compile(program: &hir::Program, sources: &Sources) -> Result<Module, Vec<Diagnostic>> {
    let layouts = layout::Layouts::new(program);
    let lower = |func| lower::lower(program, &layouts, func, false);
    let bodies: Vec<mir::Body> = program.funcs.iter().map(lower).collect();

    // A generic function is checked as written, for types of which nothing is
    // known. If that is right, so is each version of it.
    let written = program.funcs.iter().zip(&bodies);
    let written = written.filter(|(func, _)| !func.is_instance);
    let mut mistakes = Vec::new();
    for (func, body) in written {
        mistakes.extend(ownership::check(body));
        let file = &sources.files()[sources.index(func.name_span)].name;
        // `commit` itself has nobody to give the transaction to.
        if !is_std(file) {
            mistakes.extend(transactions::check(func, body, program, &layouts));
        }
    }
    let generic = program.generic.iter().map(lower);
    mistakes.extend(generic.flat_map(|body| ownership::check(&body)));
    if !mistakes.is_empty() {
        mistakes.sort_by_key(|mistake| mistake.span.start);
        return Err(mistakes);
    }
    let collections = layouts.collections();
    codegen::generate(&bodies, collections, program.main, sources).map_err(|diag| vec![diag])
}

/// Compiles more functions for a program that `compile` accepts. They come after its own, of which only
/// those that they need do something.
pub fn compile_more(
    program: &hir::Program,
    more: &[&hir::Func],
    sources: &Sources,
) -> Result<Module, Diagnostic> {
    let layouts = layout::Layouts::new(program);
    let needed = program.needed(more.iter().flat_map(|func| func.calls()));
    let own = program.funcs.iter().zip(needed).map(|(func, is_needed)| {
        if is_needed {
            return lower::lower(program, &layouts, func, false);
        }
        mir::Body {
            name: func.name.clone(),
            name_span: func.name_span,
            params: 0,
            results: Vec::new(),
            locals: Vec::new(),
            blocks: vec![mir::Block {
                stmts: Vec::new(),
                events: Vec::new(),
                end: mir::Terminator::Return(Vec::new()),
                end_span: func.name_span,
            }],
        }
    });
    let more = more
        .iter()
        .map(|func| lower::lower(program, &layouts, func, false));
    let bodies: Vec<mir::Body> = own.chain(more).collect();
    codegen::generate(&bodies, layouts.collections(), program.main, sources)
}

/// Turns a program into C, for a native one. It has to be one that `compile` accepts. This
/// fails if the program uses something that native programs do not have yet.
pub fn to_c(
    program: &hir::Program,
    sources: &Sources,
    limits: NativeLimits,
) -> Result<CProgram, Vec<Diagnostic>> {
    let layouts = layout::Layouts::new(program);
    let lower = |func| lower::lower(program, &layouts, func, true);
    let bodies: Vec<mir::Body> = program.funcs.iter().map(lower).collect();
    let collections = layouts.collections();
    let start = match program.is_for_godot {
        true => native::Start::Scripts(godot::scripts(program, &layouts)),
        false => native::Start::Main(program.main),
    };
    let made = layouts.made.take();
    native::generate(&bodies, &collections, &made, &start, sources, limits)
}
