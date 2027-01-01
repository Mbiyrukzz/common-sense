//! Source text to syntax tree: lexer, parser, AST, the files of a program, and
//! the diagnostic type shared by every compiler stage.

pub mod ast;
mod derive;
pub mod diag;
pub mod format;
mod lexer;
mod modules;
mod parser;
mod source;
mod sql;

pub use derive::{
    FROM_CELL, FROM_JSON, HIDDEN, PROGRAM, ROWS, SQL, START, TO_JSON, TO_SQL, VECTORS,
};
pub use diag::{Diagnostic, Span};
pub use lexer::query_at;
pub use modules::{
    ENTRY, GODOT, Missing, Module, Package, Program, Purpose, STD, STD_BARE, STD_JSON, STD_LISTS,
    STD_RAW, STD_SQL, STD_VECTORS, Tests, Text, Wanted, is_std, is_std_path, load, load_with,
};
pub use parser::{is_c_file, only_the_variant, tests_in};
pub use source::{MAX_SOURCE, Source, Sources};
pub use sql::Piece;

/// Parses a program that is a single piece of text. The program is only
/// meaningful if no diagnostics are returned alongside it.
pub fn parse(source: &str) -> (Program, Vec<Diagnostic>) {
    let text = ("main.cns".to_string(), source.to_string());
    load("main", text, Vec::new(), &[], &mut |_| {
        Err(Missing {
            label: "there are no other files".to_string(),
            help: None,
        })
    })
}
