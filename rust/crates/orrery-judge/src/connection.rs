//! What a judge connection, its credential service and its sender say to one another (#701).
//!
//! From packages/agents/src/review-judge/connection.ts, of which the daemon reaches only these
//! types: the connection itself is [`crate::plain_rule_connection`].

use async_trait::async_trait;
use orrery_base::{AbortSignal, LocalBoxFuture, Result};

use crate::secret_credentials::JudgeSecretCredential;

pub const JUDGE_DISCLOSURE_PURPOSE: &str = "review-judge";

/// An opaque reference. It carries no secret material and is not proof of authorization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpaqueCredentialRef {
    pub id: String,
}

/// Metadata about a reference. Never secret material.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JudgeCredentialBinding {
    pub ref_id: String,
    pub destination: String,
    pub available: bool,
}

/// The exact use a resolution is asked for, checked by the service against the binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JudgeCredentialUse {
    pub purpose: String,
    pub destination: String,
    pub grant_ref: String,
}

/// What is done with the credential. Its synchronous part runs in the turn it is called in.
pub type ConsumeCredential = Box<dyn FnOnce(JudgeSecretCredential) -> LocalBoxFuture<'static, Result<String>>>;

/// Resolution only at the execution boundary, scoped to `consume`.
#[async_trait(?Send)]
pub trait JudgeCredentialService {
    async fn describe(
        &self,
        reference: &OpaqueCredentialRef,
        signal: &AbortSignal,
    ) -> Result<Option<JudgeCredentialBinding>>;

    /// Resolves for this one use and ends the lease when `consume` settles. Must refuse a use outside
    /// the binding. `before_handoff` is the caller's last awaited check: a service awaits it after its
    /// own awaited checks and the read, then makes its synchronous checks and calls `consume` in the
    /// same turn, which must dispatch before it awaits anything.
    async fn with_credential(
        &self,
        reference: &OpaqueCredentialRef,
        usage: &JudgeCredentialUse,
        signal: &AbortSignal,
        consume: ConsumeCredential,
        before_handoff: Option<LocalBoxFuture<'static, Result<()>>>,
    ) -> Result<String>;
}

/// One delivery: the frame and the credential together.
pub struct JudgeDelivery {
    pub frame: String,
    pub credential: JudgeSecretCredential,
    pub signal: AbortSignal,
    pub max_response_bytes: i64,
}
