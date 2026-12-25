//! The wire contract: types generated from packages/protocol, the envelope, the handshake and version rules.
//!
//! Piece: SCHEMA. See rust/PORTING.md.
//!
//! The generated types are here under their TypeScript names. rust/schema-export/README.md has the rules.

#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation, clippy::doc_overindented_list_items)]
pub mod generated;

pub mod coordinator;
pub mod coordinator_relay;
pub mod operator_tools;
pub mod session_tools;

pub use coordinator_relay::*;
pub mod first_run_fence;

pub use generated::*;

pub mod admission_retry;
pub mod inputs;
pub mod maintenance;
pub mod request_submission;
pub mod revision_input;
pub use operator_tools::*;
pub use session_tools::*;

pub mod refinements;
