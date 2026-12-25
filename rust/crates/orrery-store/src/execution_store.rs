//! Private authoritative execution inputs, sensitivity overlays and payloads, separate from the
//! public event log.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, JsonObject, LocalBoxFuture, OrreryError, Result, Work};
use orrery_model::OrreryEventInput;

use crate::generated::{ExecutionInputs, ExecutionSensitivity};

#[async_trait(?Send)]
pub trait ExecutionStore {
    /// `observe?`
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        None
    }
    /// `removeRetrySnapshot?`
    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        None
    }

    /// The snapshot, or `None` when there is none.
    async fn get_generation(&self, id: &str) -> Result<Option<Json>>;
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()>;
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>>;
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()>;
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()>;
    /// The authoritative payload of one event: a JSON object.
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json>;
    /// Authenticate one replay batch with fresh inputs/sensitivity per run, never caller-supplied
    /// state. A store without a batch of its own reads the payloads one by one.
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>>;
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()>;
}

#[async_trait(?Send)]
pub trait ExecutionObserver {
    /// Observe the authenticated reads `work` makes, so the same inputs can later be verified
    /// without rehydrating plaintext. Use [`observe`] to get a value out of the work.
    async fn observe(&self, work: Work<'_>, limits: ExecutionObserveLimits) -> Result<ExecutionObservation>;
}

#[async_trait(?Send)]
pub trait RetrySnapshots {
    /// Remove one admission retry record snapshot, `admission-retry-<ref>` (#399). The only removal
    /// this store offers: key mappings, the lookup salt and every other generation stay write-once.
    /// The caller proves under the journal's locks that no pointer names it. True when it was
    /// removed, false when it was already gone.
    async fn remove_retry_snapshot(&self, r#ref: &str) -> Result<bool>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionObserveLimits {
    pub max_records: i64,
}

/// What [`ExecutionObserver::observe`] saw.
#[derive(Clone)]
pub struct ExecutionObservation {
    verify: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>,
    /// `assertUnchanged?`
    assert: Option<Rc<dyn Fn() -> Result<()>>>,
}

impl ExecutionObservation {
    pub fn new(
        verify: impl Fn() -> LocalBoxFuture<'static, Result<()>> + 'static,
        assert: Option<Rc<dyn Fn() -> Result<()>>>,
    ) -> Self {
        ExecutionObservation {
            verify: Rc::new(verify),
            assert,
        }
    }

    pub async fn verify_unchanged(&self) -> Result<()> {
        (self.verify)().await
    }

    /// `assertUnchanged`, for a store that can answer without waiting.
    pub fn assert_unchanged(&self) -> Option<Result<()>> {
        self.assert.as_ref().map(|assert| assert())
    }
}

/// `store.observe(work, limits)`: what `work` returned, and the observation of its reads.
pub async fn observe<T>(
    store: &dyn ExecutionObserver,
    work: impl AsyncFnOnce() -> Result<T>,
    limits: ExecutionObserveLimits,
) -> Result<(T, ExecutionObservation)> {
    let mut seen = None;
    let value = orrery_base::carry(work, async |work| {
        seen = Some(store.observe(work, limits).await?);
        Ok(())
    })
    .await?;
    let seen = seen.ok_or_else(|| OrreryError::plain("the work was reported as done but was never observed"))?;
    Ok((value, seen))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionPayloadReference {
    pub run_id: String,
    pub r#ref: String,
    pub r#type: String,
}

/// The run's variables as anyone may see them. Whole fields are hidden when any nested declaration
/// is sensitive; siblings are not a secret-value oracle.
pub fn public_input_vars(inputs: &ExecutionInputs) -> JsonObject {
    let _ = inputs;
    todo!("STORE: public_input_vars")
}

/// Every text redaction would replace for these protected values (#363): string leaves, the string
/// form of numbers and booleans, and object keys, longest first.
pub fn protected_needles(secrets: &[Json]) -> Vec<String> {
    let _ = secrets;
    todo!("STORE: protected_needles")
}

/// Defense in depth for known literals copied into messages, agent updates and nested diagnostics.
/// This is not general taint tracking: encoding, transformations and fragments are not detected.
/// `redact_keys` also redacts the names of an object's fields.
pub fn redact_execution_value(value: &Json, secrets: &[Json], redact_keys: bool) -> Json {
    let _ = (value, secrets, redact_keys);
    todo!("STORE: redact_execution_value")
}
