//! From checked program to bytecode, by way of MIR: a control-flow graph in
//! which every step and every temporary is explicit.

mod codegen;
mod lower;
pub mod mir;

use cns_bytecode::Module;
use cns_sema::hir;
use cns_syntax::Diagnostic;

/// Compiles a checked program. This can only fail if the program is too large
/// for the bytecode format.
pub fn compile(
    program: &hir::Program,
    source: &str,
    source_name: &str,
) -> Result<Module, Diagnostic> {
    let bodies: Vec<mir::Body> = program.funcs.iter().map(lower::lower).collect();
    codegen::generate(&bodies, program.main, source, source_name)
}
