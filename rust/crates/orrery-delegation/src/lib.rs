//! Daemon-to-daemon delegation: enrollment, links, receipts, remote sessions and capacity.
//!
//! Piece: HOSTS. See rust/PORTING.md.

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;

pub mod refinements;
