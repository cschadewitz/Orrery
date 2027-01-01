//! Coordinator threads: folding a journal into its thread, and purging a closed one.

mod purge;
mod reduce;

pub use purge::*;
pub use reduce::*;
