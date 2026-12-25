//! Feedback triggers: poll, batch, verify, publish and recover; the GitHub client and the Jev plugin.
//!
//! Piece: TRIGGERS. See rust/PORTING.md.

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;

pub mod github;
pub mod publish;
pub mod refinements;

#[cfg(test)]
mod testing;
