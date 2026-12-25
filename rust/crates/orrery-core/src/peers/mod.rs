//! Peer collaboration (ADR 0013): the rules of the mailbox journal, and the contract of the
//! service over it.
//!
//! Piece: PEERS.

pub mod address;
pub mod apply;
pub mod collaboration;
pub mod delivery;
pub mod envelope;
pub mod errors;
pub mod limits;
pub mod participant;
pub mod queries;
pub mod reducer;
pub mod scope;
pub mod service;
mod stand_in;
#[cfg(test)]
mod tests;
pub mod time;
pub mod token;
pub mod tools;

pub use address::*;
pub use apply::*;
pub use collaboration::*;
pub use delivery::*;
pub use envelope::*;
pub use errors::*;
pub use limits::*;
pub use participant::*;
pub use queries::*;
pub use reducer::*;
pub use scope::*;
pub use service::*;
pub use stand_in::*;
pub use token::*;
pub use tools::*;
