//! The daemon dashboard, host resources, mobile companion and push.
//!
//! Piece: DASHBOARD. See rust/PORTING.md.

pub mod dashboard;
pub mod host_resources;
pub mod http_client;
pub mod operator_host_resources;
pub mod push;
#[allow(
    dead_code,
    reason = "stand-ins, until orrery-protocol and orrery-auth have these names"
)]
mod wire;

#[cfg(test)]
mod testing;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;
