//! Credentials, principals, authorization, the method table type and change sources.
//!
//! Piece: SERVER. See rust/PORTING.md.

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;
pub mod artifact_projection;
pub mod audit;
pub mod bootstrap;
pub mod changes;
pub mod credentials;
pub mod daemon_identity;
pub mod devices;
pub mod engine;
pub mod errors;
pub mod feedback_secret;
pub mod guard;
pub mod hook_credential;
pub mod judge_disclosure;
pub mod link_proof;
pub mod method;
pub mod notifications;
pub mod operations;
pub mod ownership;
mod parse;
pub mod peer_authority;
pub mod principal;
pub mod private_file;
pub mod resources;
pub mod secret_use;
pub mod session_tokens;
pub mod shared;
pub mod transport;

pub use changes::{Announce, ChangeFeed, PeersChange, PeersChangeSource, SubscriptionSource};
pub use engine::EngineSource;
pub use guard::{Authorizer, AuthorizerOptions, Binding, RequestMeta, bind_principal, principal_of};
pub use method::{Method, MethodContext, MethodTable, RunListScope};
pub use principal::{Permission, Principal, ResourceScope, holds, holds_mobile, holds_plan};
pub use shared::{COORDINATOR_ACTION_PERMISSIONS, DASHBOARD_FLAG};
pub use transport::{DaemonAuthOptions, IncomingRequest, TransportGate};

pub mod refinements;
