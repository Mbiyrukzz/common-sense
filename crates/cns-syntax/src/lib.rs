//! Source text to syntax tree: lexer, parser, AST and the diagnostic type
//! shared by every compiler stage.

pub mod ast;
pub mod diag;
mod lexer;
mod parser;

pub use diag::{Diagnostic, Span};

/// Parses a source file. The tree is only meaningful if no diagnostics are
/// returned alongside it.
pub fn parse(source: &str) -> (ast::Program, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let tokens = lexer::lex(source, &mut diags);
    let program = parser::parse(&tokens, &mut diags);
    diags.sort_by_key(|d| d.span.start);
    (program, diags)
}
