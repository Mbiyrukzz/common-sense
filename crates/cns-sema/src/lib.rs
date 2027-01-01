//! Name resolution and type checking: syntax tree in, checked program out.

pub mod allow;
mod arrays;
mod channels;
mod check;
mod choices;
mod collections;
mod constants;
pub mod effects;
mod enums;
mod externals;
mod forms;
mod functions;
mod generics;
mod godot;
pub mod hir;
mod methods;
pub mod names;
mod natives;
mod numbers;
pub mod queries;
mod raw;
mod tasks;
mod types;
mod vectors;
mod ways;

pub use check::check;
