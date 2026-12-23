//! Name resolution and type checking: syntax tree in, checked program out.

mod check;
mod collections;
mod enums;
pub mod hir;
mod names;
mod types;

pub use check::check;
