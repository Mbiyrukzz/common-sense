//! From checked program to bytecode, by way of MIR: a control-flow graph in
//! which every step and every temporary is explicit.

mod codegen;
mod collections;
mod layout;
mod lower;
pub mod mir;
mod ownership;

use cns_bytecode::Module;
use cns_sema::hir;
use cns_syntax::Diagnostic;

/// Compiles a checked program. This fails if a value is used after it was
/// moved, or if the program is too large for the bytecode format.
pub fn compile(
    program: &hir::Program,
    source: &str,
    source_name: &str,
) -> Result<Module, Vec<Diagnostic>> {
    let layouts = layout::Layouts::new(program);
    let lower = |func| lower::lower(program, &layouts, func);
    let bodies: Vec<mir::Body> = program.funcs.iter().map(lower).collect();

    // A generic function is checked as written, for types of which nothing is
    // known. If that is right, so is each version of it.
    let written = program.funcs.iter().zip(&bodies);
    let written = written.filter(|(func, _)| !func.is_instance);
    let mut mistakes: Vec<Diagnostic> = written
        .flat_map(|(_, body)| ownership::check(body))
        .collect();
    let generic = program.generic.iter().map(lower);
    mistakes.extend(generic.flat_map(|body| ownership::check(&body)));
    if !mistakes.is_empty() {
        mistakes.sort_by_key(|mistake| mistake.span.start);
        return Err(mistakes);
    }
    let collections = layouts.collections();
    codegen::generate(&bodies, collections, program.main, source, source_name)
        .map_err(|diag| vec![diag])
}
