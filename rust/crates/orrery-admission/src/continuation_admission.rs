//! Registered continuation admission, from packages/engine/src/continuation-admission.ts. Durability
//! and execution fences are injected, never emulated.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AsyncLocal, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result};
use orrery_core::canonical_json;
use orrery_js::json as js;
use orrery_model::MutationActor;
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaims, RetryContext, RetryOperation, RetryOperationKind, RetryOptions, RetryResult,
};
use orrery_model::continuation_admission::{
    ContinuationCommand, ContinuationReceipt, ContinuationService, ContinuationState,
};
use orrery_sys::crypto::random_uuid;
use serde::{Deserialize, Serialize};

use crate::admission_retry::RegisteredRetryClaims;
use crate::strict;

/// Whether the wire's command is one, and nothing more: no callback, grant or other extra field.
fn is_continuation_command(command: &Json) -> bool {
    let Some(fields) = strict::object(Some(command), &["runId", "expectedBoundary"], &["decision"]) else {
        return false;
    };
    strict::texts(fields, &["runId", "expectedBoundary"])
        && fields.get("decision").is_none_or(|decision| {
            strict::object(Some(decision), &["requestId", "optionId"], &["note"]).is_some_and(|decision| {
                strict::texts(decision, &["requestId", "optionId"]) && decision.get("note").is_none_or(Json::is_string)
            })
        })
}

/// The canonical command, or the refusal of what is not one.
fn canonicalize(command: &Json) -> Result<Json> {
    if !is_continuation_command(command) {
        return Err(OrreryError::new(
            ErrorCode::WorkflowInputInvalid,
            "Invalid continuation command",
        ));
    }
    js::parse(&canonical_json(command)?).map_err(OrreryError::foreign)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContinuationDispatch {
    Needed,
    Attached,
    Settled,
    Ambiguous,
}

/// The exact place in a run that a continuation was accepted at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinuationBoundary {
    pub event_id: String,
    pub event_seq: i64,
    pub workflow_id: String,
    pub workflow_version: String,
    pub workflow_revision: String,
    pub config_generation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContinuationKind {
    #[default]
    Continuation,
}

/// Protected material. Never project the command, actor or boundary as an unfiltered receipt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationEntry {
    pub schema_version: i64,
    pub kind: ContinuationKind,
    pub revision: i64,
    pub receipt: ContinuationReceipt,
    pub command: ContinuationCommand,
    pub principal_id: String,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<MutationActor>,
    pub boundary: ContinuationBoundary,
    pub dispatch: ContinuationDispatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinuationCommit {
    pub operation_id: String,
    pub continuation_id: String,
    pub command: ContinuationCommand,
    /// Verified authority identity, never values deserialized from the wire command.
    pub principal_id: String,
    pub workspace_id: String,
}

/// Work that may run more than once.
pub type Repeatable<'a> = &'a (dyn Fn() -> LocalBoxFuture<'a, Result<()>> + 'a);

#[async_trait(?Send)]
pub trait ContinuationJournal {
    async fn read(&self, continuation_id: &str) -> Result<Option<ContinuationEntry>>;
    /// Resolve existing retry claims without acquiring run ownership. On a lookup miss, rerun under
    /// the run writer fence, acquired outside the retry catalog and operation locks. Keep that
    /// ownership through validation, binding and acceptance publication. `work` may run twice and
    /// seals the same canonical command both times.
    async fn with_admission(&self, run_id: &str, work: Repeatable<'_>) -> Result<()>;
    /// Effect-free fresh-intent validation; assert an already-held run fence before reading the
    /// boundary.
    async fn validate_fresh(&self, command: ContinuationCommand) -> Result<()>;
    /// Under the run writer fence: first recover an identical committed correlation; otherwise
    /// validate the exact issued boundary (workflow/generation/step/attempt, request and revision),
    /// validate any durable decision and reauthorize immediately before append. Commit ONE protected
    /// continuation.recorded event containing both answer and accepted dispatch-needed intent. A stale
    /// boundary has no effects. Fresh claims were validated under the same fence before publication
    /// and binding. The retry claim is already bound; this adapter must not allocate another identity.
    /// A crash after append is recovered by correlation, never by answering again.
    async fn commit(&self, input: ContinuationCommit, context: Rc<dyn RetryContext>) -> Result<ContinuationEntry>;
}

#[async_trait(?Send)]
pub trait ContinuationRuntime {
    /// Live runs.read check for this server-created service's authenticated context.
    async fn authorize_read(&self, entry: &ContinuationEntry) -> Result<()>;
    /// Bounded attachment only, never wait for execution settlement. Reauthorize the original command
    /// under the run fence, restore the recorded generation and acquire the run lease before
    /// attaching. Persist every transition. An already attached, ambiguous or terminal intent must not
    /// blindly replay execution. Missing authority or generation, a competing lease or an unsafe
    /// boundary produces the corresponding blocked receipt. No process-owner fallback is permitted.
    /// Startup discovery uses the same path with a currently verified authority, or leaves the durable
    /// dispatch blocked.
    async fn reconcile(
        &self,
        entry: ContinuationEntry,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<ContinuationReceipt>;
}

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "Continuation is unavailable")
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Binding {
    continuation_id: String,
    principal_id: String,
    workspace_id: String,
}

impl Binding {
    fn read(binding: Option<JsonObject>) -> Result<Binding> {
        let names = ["continuationId", "principalId", "workspaceId"];
        let binding = binding.map(Json::Object);
        strict::object(binding.as_ref(), &names, &[])
            .filter(|fields| strict::texts(fields, &names))
            .ok_or_else(unavailable)?;
        js::from_value(binding.unwrap_or_default()).map_err(|_| unavailable())
    }
}

fn assert_owner(principal_id: &str, workspace_id: &str, authority: &dyn RetryAuthority) -> Result<()> {
    if principal_id == authority.principal_id() && workspace_id == authority.workspace_id() {
        Ok(())
    } else {
        Err(unavailable())
    }
}

fn assert_receipt(receipt: &ContinuationReceipt, expected: &ContinuationReceipt) -> Result<()> {
    if receipt.operation_id == expected.operation_id
        && receipt.continuation_id == expected.continuation_id
        && receipt.run_id == expected.run_id
        && receipt.expected_boundary == expected.expected_boundary
    {
        Ok(())
    } else {
        Err(unavailable())
    }
}

/// The registered `run.continue`. The retry claims hold it, so it does not hold them.
struct ContinueRun {
    journal: Rc<dyn ContinuationJournal>,
    authorities: AsyncLocal<Rc<dyn RetryAuthority>>,
}

impl ContinueRun {
    async fn commit(&self, command: Json, context: Rc<dyn RetryContext>, fresh: bool) -> Result<Json> {
        // Generic admission reconciliation must not borrow ambient process credentials.
        let authority = self.authorities.get().ok_or_else(unavailable)?;
        let authority: &dyn RetryAuthority = &**authority;
        if fresh {
            let id = format!("ct_{}", random_uuid());
            let binding = [
                ("continuationId", id.as_str()),
                ("principalId", authority.principal_id()),
                ("workspaceId", authority.workspace_id()),
            ];
            let binding = binding.map(|(name, value)| (name.to_owned(), Json::from(value)));
            context.bind(JsonObject::from_iter(binding)).await?;
        }
        let binding = Binding::read(context.read_binding().await?)?;
        assert_owner(&binding.principal_id, &binding.workspace_id, authority)?;
        context.reauthorize().await?;
        let canonical = canonical_json(&command)?;
        let command: ContinuationCommand = js::from_value(command).map_err(|_| unavailable())?;
        let input = ContinuationCommit {
            operation_id: context.operation_id().to_owned(),
            continuation_id: binding.continuation_id,
            command,
            principal_id: binding.principal_id,
            workspace_id: binding.workspace_id,
        };
        let entry = self.journal.commit(input.clone(), context).await?;
        assert_owner(&entry.principal_id, &entry.workspace_id, authority)?;
        assert_receipt(
            &entry.receipt,
            &ContinuationReceipt {
                operation_id: input.operation_id,
                continuation_id: input.continuation_id,
                run_id: input.command.run_id,
                expected_boundary: input.command.expected_boundary,
                ..entry.receipt.clone()
            },
        )?;
        if canonical_json(&js::to_value(&entry.command))? != canonical {
            return Err(unavailable());
        }
        // The durable dispatch is discoverable before acknowledgement. No detached work.
        Ok(js::to_value(&entry.receipt))
    }
}

#[async_trait(?Send)]
impl RetryOperation for ContinueRun {
    fn kind(&self) -> RetryOperationKind {
        RetryOperationKind::RunContinue
    }

    fn canonicalize(&self, command: &Json) -> Result<Json> {
        canonicalize(command)
    }

    fn validates_fresh(&self) -> bool {
        true
    }

    async fn validate_fresh(&self, command: Json) -> Result<()> {
        let command = js::from_value(command).map_err(|_| unavailable())?;
        self.journal.validate_fresh(command).await
    }

    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        self.commit(command, context, true).await
    }

    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        self.commit(command, context, false).await
    }
}

/// Construct once per registered retry facility; authenticate reads in the injected runtime.
/// Transport composition must require an authenticated context before entry lookup. Missing ids and
/// owner mismatches intentionally share a generic unavailable refusal.
pub struct ContinuationAdmissionService {
    retries: Rc<RegisteredRetryClaims>,
    runtime: Rc<dyn ContinuationRuntime>,
    operation: Rc<ContinueRun>,
}

impl ContinuationAdmissionService {
    pub fn new(
        retries: Rc<RegisteredRetryClaims>,
        journal: Rc<dyn ContinuationJournal>,
        runtime: Rc<dyn ContinuationRuntime>,
    ) -> Result<Self> {
        let operation = Rc::new(ContinueRun {
            journal,
            authorities: AsyncLocal::new(),
        });
        retries.register(operation.clone(), None)?;
        Ok(ContinuationAdmissionService {
            retries,
            runtime,
            operation,
        })
    }

    async fn read(&self, continuation_id: &str) -> Result<ContinuationEntry> {
        self.operation
            .journal
            .read(continuation_id)
            .await?
            .filter(|entry| entry.receipt.continuation_id == continuation_id)
            .ok_or_else(unavailable)
    }

    /// `admit` for a command that comes from the wire as it is.
    pub async fn admit_json(
        &self,
        command: &Json,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<ContinuationReceipt>> {
        // Snapshot the canonical intent before asynchronous authorization or lookup. The retry ledger
        // is an intent/result index, never evidence that its run journal still contains the
        // authoritative acceptance after a restore or rewind.
        let snapshot = canonicalize(command)?;
        let work = self.admit_snapshot(&snapshot, retry, authority.clone());
        self.operation.authorities.run(Rc::new(authority), work).await
    }

    async fn admit_snapshot(
        &self,
        snapshot: &Json,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<ContinuationReceipt>> {
        let canonical = canonical_json(snapshot)?;
        let command: ContinuationCommand = js::from_value(snapshot.clone()).map_err(|_| unavailable())?;
        let response = RefCell::new(None);
        let execute = || -> LocalBoxFuture<'_, Result<()>> {
            Box::pin(async {
                let claims = self.retries.execute(
                    self.operation.clone(),
                    snapshot.clone(),
                    retry.clone(),
                    authority.clone(),
                );
                let answer = claims.await?;
                *response.borrow_mut() = Some(answer);
                Ok(())
            })
        };
        self.operation.journal.with_admission(&command.run_id, &execute).await?;
        let response = response
            .take()
            .ok_or_else(|| OrreryError::plain("the continuation journal never ran its work"))?
            .try_map(|receipt| js::from_value::<ContinuationReceipt>(receipt).map_err(|_| unavailable()))?;
        let RetryResult::Resolved {
            operation_id, result, ..
        } = &response
        else {
            return Ok(response);
        };
        let entry = self.read(&result.continuation_id).await?;
        assert_owner(&entry.principal_id, &entry.workspace_id, &*authority)?;
        assert_receipt(&entry.receipt, result)?;
        if *operation_id != entry.receipt.operation_id
            || entry.receipt.run_id != command.run_id
            || entry.receipt.expected_boundary != command.expected_boundary
            || canonical_json(&js::to_value(&entry.command))? != canonical
        {
            return Err(unavailable());
        }
        authority.authorize(snapshot).await?;
        // Preserve original receipt/replayed semantics. A missing or mismatched marker fails closed;
        // replay must never recreate it or record a second decision.
        Ok(response)
    }
}

#[async_trait(?Send)]
impl ContinuationService for ContinuationAdmissionService {
    async fn admit(
        &self,
        command: ContinuationCommand,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<ContinuationReceipt>> {
        self.admit_json(&js::to_value(&command), retry, authority).await
    }

    async fn inspect(&self, continuation_id: &str) -> Result<ContinuationReceipt> {
        let entry = self.read(continuation_id).await?;
        self.runtime.authorize_read(&entry).await?;
        Ok(entry.receipt)
    }

    async fn reconcile(&self, continuation_id: &str, authority: Rc<dyn RetryAuthority>) -> Result<ContinuationReceipt> {
        let entry = self.read(continuation_id).await?;
        assert_owner(&entry.principal_id, &entry.workspace_id, &*authority)?;
        authority.authorize(&js::to_value(&entry.command)).await?;
        // Even terminal inspection here requires original decision/control authority.
        if entry.receipt.state == ContinuationState::Settled {
            return Ok(entry.receipt);
        }
        let expected = entry.receipt.clone();
        let receipt = self.runtime.reconcile(entry, authority).await?;
        assert_receipt(&receipt, &expected)?;
        Ok(receipt)
    }
}
