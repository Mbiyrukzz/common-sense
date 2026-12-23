//! Name resolution and type checking: syntax tree in, checked program out.

mod check;
pub mod hir;
mod names;
mod types;

pub use check::check;
