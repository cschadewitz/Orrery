//! Daemon-to-daemon delegation: enrollment, links, receipts, remote sessions and capacity.
//!
//! Piece: HOSTS. See rust/PORTING.md.

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;

pub mod capacity;
pub mod cleanup;
pub mod daemon_session;
pub mod enrollment;
pub mod factory;
pub mod links;
pub mod peer_bridge;
pub mod peer_bridge_remote;
pub mod purposes;
pub mod receipts;
pub mod refinements;
pub mod remote;
pub mod remote_client;
pub mod remotes_model;
