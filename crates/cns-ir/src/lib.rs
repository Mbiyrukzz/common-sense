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
    let bodies: Vec<mir::Body> = program
        .funcs
        .iter()
        .map(|func| lower::lower(program, &layouts, func))
        .collect();
    let mistakes: Vec<Diagnostic> = bodies.iter().flat_map(ownership::check).collect();
    if !mistakes.is_empty() {
        return Err(mistakes);
    }
    let collections = layouts.collections();
    codegen::generate(&bodies, collections, program.main, source, source_name)
        .map_err(|diag| vec![diag])
}
