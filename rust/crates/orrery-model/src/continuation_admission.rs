//! Bounded durable continuation admission, from packages/core/src/model/continuation-admission.ts.
//! Receipts are not run statuses.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use serde::{Deserialize, Serialize};

use crate::admission_retry::{RetryAuthority, RetryOptions, RetryResult};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationCommand {
    pub run_id: String,
    pub expected_boundary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<ContinuationDecision>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationDecision {
    pub request_id: String,
    pub option_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContinuationState {
    Prepared,
    Accepted,
    Blocked,
    Settled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContinuationBlock {
    AuthorityUnavailable,
    Leased,
    UnsafeBoundary,
    GenerationUnavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationReceipt {
    pub operation_id: String,
    pub continuation_id: String,
    pub run_id: String,
    pub expected_boundary: String,
    pub state: ContinuationState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<ContinuationBlock>,
}

/// The authorities authorize a [`ContinuationCommand`] as JSON.
#[async_trait(?Send)]
pub trait ContinuationService {
    async fn admit(
        &self,
        command: ContinuationCommand,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<ContinuationReceipt>>;
    async fn inspect(&self, continuation_id: &str) -> Result<ContinuationReceipt>;
    async fn reconcile(&self, continuation_id: &str, authority: Rc<dyn RetryAuthority>) -> Result<ContinuationReceipt>;
}
