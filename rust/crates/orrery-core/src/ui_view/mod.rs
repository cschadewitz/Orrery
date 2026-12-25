//! Agent-designed views (#1966, incubating flag `agent-ui`): the journal a view is folded from, and
//! the canonical form of the spec inside a revision.
//!
//! Piece: PEERS.

pub mod reduce;
pub mod spec;

pub use reduce::*;
pub use spec::*;
