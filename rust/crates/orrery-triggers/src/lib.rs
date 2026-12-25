//! Feedback triggers: poll, batch, verify, publish and recover; the GitHub client and the Jev plugin.
//!
//! Piece: TRIGGERS. See rust/PORTING.md.

pub mod github;
pub mod publish;

#[cfg(test)]
mod testing;
