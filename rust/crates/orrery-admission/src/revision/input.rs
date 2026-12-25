//! Fenced revision service, from packages/engine/src/revision-input.ts. The daemon supplies the
//! shared retry claims and the protected run journal; there is no fallback store.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AsyncLocal, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result};
use orrery_js::{date, json, string};
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaims, RetryContext, RetryOperation, RetryOperationKind, RetryOptions, RetryResult,
};
use orrery_model::pending::{MutationActor, RevisionCapability, RevisionCapabilityPayload};
use orrery_model::revision_input::{
    PendingRevisionTarget, PendingRevisionView, ReplacePendingRevisionCommand, RevisionBoundaryView, RevisionCommand,
    RevisionPayload, RevisionProvenance, RevisionReceipt, RevisionSource, RevisionState, RevisionTarget,
    RevisionUnavailable,
};
use orrery_sys::crypto::random_uuid;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::admission_retry::{RegisteredRetryClaims, RetryClaimChecks};
use crate::pending::{redact_workflow_input_schema, validate_workflow_inputs};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RevisionHandoffState {
    Unclaimed,
    Claimed,
    Confirmed,
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionRecord {
    pub receipt: RevisionReceipt,
    pub payload: RevisionPayload,
    pub capability: RevisionCapability,
    pub delivery: RevisionHandoffState,
    pub provenance: RevisionProvenance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_revision_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoundaryStatus {
    Waiting,
    Answered,
    Cancelled,
    Moved,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionBoundary {
    pub target: RevisionTarget,
    pub capability: RevisionCapability,
    pub destination_description: String,
    pub attempt_id: String,
    pub generation_id: String,
    pub workflow_revision: String,
    pub status: BoundaryStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_revision_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionDecision {
    pub request_id: String,
    pub step_run_id: String,
    pub answer: String,
    pub actor: MutationActor,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionCommit {
    pub operation_id: String,
    pub record: RevisionRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_revision_id: Option<String>,
    /// One journal append must project BOTH the correction and this exact gate answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<RevisionDecision>,
}

#[async_trait(?Send)]
pub trait RevisionTransaction {
    async fn boundary(&self, destination_id: &str) -> Result<Option<RevisionBoundary>>;
    async fn record(&self, revision_id: &str) -> Result<Option<RevisionRecord>>;
    async fn committed(&self, operation_id: &str) -> Result<Option<RevisionReceipt>>;
    /// Atomic durable append: protected payload first, then a single authoritative commit marker.
    async fn commit(&self, change: RevisionCommit) -> Result<()>;
    /// Atomic CAS advance, retaining the immutable payload/provenance and every transition.
    async fn transition(&self, record: RevisionRecord, expected_revision: &str) -> Result<()>;
}

pub type RevisionWork<'a> = Box<dyn FnOnce(Rc<dyn RevisionTransaction>) -> LocalBoxFuture<'a, Result<()>> + 'a>;

/// Callers use [`with_run`], which returns what the work returned.
#[async_trait(?Send)]
pub trait RevisionJournal {
    /// Same run ownership fence as ordinary answers, cancellation, dispatch and delivery; no
    /// process-local mutex.
    async fn with_run(&self, run_id: &str, work: RevisionWork<'_>) -> Result<()>;
}

pub async fn with_run<T>(
    journal: &dyn RevisionJournal,
    run_id: &str,
    work: impl AsyncFnOnce(Rc<dyn RevisionTransaction>) -> Result<T>,
) -> Result<T> {
    let mut value = None;
    let slot = &mut value;
    journal
        .with_run(
            run_id,
            Box::new(move |tx| {
                Box::pin(async move {
                    *slot = Some(work(tx).await?);
                    Ok(())
                })
            }),
        )
        .await?;
    value.ok_or_else(|| OrreryError::plain("the revision journal never ran its work"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevisionGrants {
    pub content: bool,
    pub mutate: bool,
}

#[async_trait(?Send)]
pub trait RevisionAccess {
    fn principal_id(&self) -> &str;
    fn workspace_id(&self) -> &str;
    /// Live actor lookup; returning payload requires both revision mutation grants as well as
    /// `runs.read`.
    async fn actor(&self) -> Result<MutationActor>;
    async fn read(&self, run_id: &str) -> Result<RevisionGrants>;
    async fn mutate(&self, run_id: &str) -> Result<()>;
}

type Access = Rc<dyn RevisionAccess>;

/// Whose access the service checks: one caller's, or that of the request it is called in.
#[derive(Clone)]
pub enum RevisionAccessSource {
    Fixed(Rc<dyn RevisionAccess>),
    Scoped(Rc<AsyncLocal<Access>>),
}

impl RevisionAccessSource {
    fn current(&self) -> Result<Rc<dyn RevisionAccess>> {
        match self {
            RevisionAccessSource::Fixed(access) => Ok(access.clone()),
            RevisionAccessSource::Scoped(scope) => scope
                .get()
                .map(|access| (*access).clone())
                .ok_or_else(|| run_state("Revision operation has no authenticated scope")),
        }
    }
}

/// `stale: () => OrreryError`.
pub type Stale = Rc<dyn Fn() -> OrreryError>;

#[derive(Clone)]
pub struct RevisionServiceOptions {
    pub journal: Rc<dyn RevisionJournal>,
    /// Optional observational projection. It must not acquire execution ownership or publish.
    pub read_journal: Option<Rc<dyn RevisionJournal>>,
    /// Trusted composition asserts an already-held runtime fence; it must never acquire one here.
    pub assert_retry_fence: Option<Rc<dyn Fn(&str) -> Result<()>>>,
    pub stale: Stale,
    pub now: Option<Rc<dyn Fn() -> String>>,
}

fn run_state(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

fn invalid() -> OrreryError {
    OrreryError::new(ErrorCode::WorkflowInputInvalid, "Invalid or oversized revision input")
}

/// Validated JSON only; deterministic map order, exact strings/arrays, bounded depth and bytes.
pub fn revision_canonical(value: &Json) -> Result<Json> {
    fn visit(item: &Json, depth: usize) -> Result<Json> {
        if depth > 32 {
            return Err(invalid());
        }
        Ok(match item {
            Json::Null | Json::Bool(_) | Json::Number(_) | Json::String(_) => item.clone(),
            Json::Array(items) => Json::Array(
                items
                    .iter()
                    .map(|child| visit(child, depth + 1))
                    .collect::<Result<_>>()?,
            ),
            Json::Object(fields) => {
                let mut fields: Vec<_> = fields.iter().collect();
                fields.sort_by(|(a, _), (b, _)| string::compare(a, b));
                Json::Object(
                    fields
                        .into_iter()
                        .map(|(key, child)| Ok((key.clone(), visit(child, depth + 1)?)))
                        .collect::<Result<_>>()?,
                )
            }
        })
    }
    let canonical = visit(value, 0)?;
    if json::stringify(&canonical).len() > 256 * 1024 {
        return Err(invalid());
    }
    Ok(canonical)
}

/// The object `value` is, when it has every required field and no field outside both lists.
fn keys<'a>(value: Option<&'a Json>, required: &[&str], optional: &[&str]) -> Result<&'a JsonObject> {
    let fields = value.and_then(Json::as_object).ok_or_else(invalid)?;
    let known = |key: &String| required.contains(&key.as_str()) || optional.contains(&key.as_str());
    if required.iter().any(|key| !fields.contains_key(*key)) || !fields.keys().all(known) {
        return Err(invalid());
    }
    Ok(fields)
}

fn strings(value: &JsonObject, names: &[&str]) -> Result<()> {
    for name in names {
        if value.get(*name).and_then(Json::as_str).is_none_or(str::is_empty) {
            return Err(invalid());
        }
    }
    Ok(())
}

pub fn validate_revision_command(command: &Json, replace: bool) -> Result<Json> {
    let canonical = revision_canonical(command)?;
    let (own, target): (&[&str], &[&str]) = if replace {
        (
            &["target", "payload", "expectedRevision"],
            &["runId", "revisionId", "destinationId", "attemptId"],
        )
    } else {
        (
            &["target", "payload", "actionId"],
            &["runId", "stepRunId", "requestId", "destinationId", "expectedRevision"],
        )
    };
    let optional: &[&str] = if replace { &[] } else { &["supersedesRevisionId"] };
    let fields = keys(Some(command), own, optional)?;
    strings(keys(fields.get("target"), target, &[])?, target)?;
    strings(fields, &own[2..])?;
    if fields.contains_key("supersedesRevisionId") {
        strings(fields, &["supersedesRevisionId"])?;
    }
    validate_payload(fields.get("payload"))?;
    Ok(canonical)
}

fn validate_payload(payload: Option<&Json>) -> Result<()> {
    let payload = payload.ok_or_else(invalid)?;
    let bytes = match payload.get("kind").and_then(Json::as_str) {
        Some("text") => {
            let fields = keys(Some(payload), &["kind", "text"], &[])?;
            strings(fields, &["text"])?;
            string::byte_len(fields["text"].as_str().unwrap_or_default())
        }
        Some("values") => {
            let fields = keys(Some(payload), &["kind", "values"], &[])?;
            if !fields["values"].is_object() {
                return Err(invalid());
            }
            json::stringify(&fields["values"]).len()
        }
        _ => return Err(invalid()),
    };
    revision_canonical(payload)?;
    if bytes > 65536 {
        return Err(invalid());
    }
    Ok(())
}

fn payload_bytes(payload: &RevisionPayload) -> usize {
    match payload {
        RevisionPayload::Text { text } => string::byte_len(text),
        RevisionPayload::Values { values } => json::stringify(values).len(),
    }
}

fn apply_schema(payload: &RevisionPayload, capability: &RevisionCapability) -> Result<RevisionPayload> {
    let fits = |payload: &RevisionPayload, max_bytes: i64| {
        if i64::try_from(payload_bytes(payload)).is_ok_and(|bytes| bytes <= max_bytes) {
            Ok(())
        } else {
            Err(invalid())
        }
    };
    match (payload, &capability.payload) {
        (RevisionPayload::Text { .. }, RevisionCapabilityPayload::Text { max_bytes }) => {
            fits(payload, *max_bytes)?;
            Ok(payload.clone())
        }
        (
            RevisionPayload::Values { values },
            RevisionCapabilityPayload::Values {
                input_schema,
                max_bytes,
            },
        ) => {
            fits(payload, *max_bytes)?;
            let values = validate_workflow_inputs(input_schema, values).ok_or_else(invalid)?;
            let resolved = RevisionPayload::Values { values };
            validate_payload(Some(&json::to_value(&resolved)))?;
            fits(&resolved, *max_bytes)?;
            Ok(resolved)
        }
        _ => Err(invalid()),
    }
}

fn read_as<T: DeserializeOwned>(value: Json) -> Result<T> {
    json::from_value(value).map_err(|_| invalid())
}

enum Command {
    Submit(RevisionCommand),
    Replace(ReplacePendingRevisionCommand),
}

impl Command {
    fn read(command: Json, replace: bool) -> Result<Command> {
        Ok(if replace {
            Command::Replace(read_as(command)?)
        } else {
            Command::Submit(read_as(command)?)
        })
    }

    fn run_id(&self) -> &str {
        match self {
            Command::Submit(command) => &command.target.run_id,
            Command::Replace(command) => &command.target.run_id,
        }
    }

    fn destination_id(&self) -> &str {
        match self {
            Command::Submit(command) => &command.target.destination_id,
            Command::Replace(command) => &command.target.destination_id,
        }
    }

    fn expected_revision(&self) -> &str {
        match self {
            Command::Submit(command) => &command.target.expected_revision,
            Command::Replace(command) => &command.expected_revision,
        }
    }

    fn payload(&self) -> &RevisionPayload {
        match self {
            Command::Submit(command) => &command.payload,
            Command::Replace(command) => &command.payload,
        }
    }
}

/// What a revision commits over.
struct Current {
    boundary: RevisionBoundary,
    old: Option<RevisionRecord>,
    payload: RevisionPayload,
}

/// What both operations and the service work with. The operations hold it, not the service, which
/// holds the claims they are registered with.
struct Core {
    opts: RevisionServiceOptions,
    access: RevisionAccessSource,
}

impl Core {
    fn stale(&self) -> OrreryError {
        (self.opts.stale)()
    }

    /// Pure authoritative validation shared by fresh-claim preflight and the commit.
    async fn validate_current(&self, command: &Command, tx: &dyn RevisionTransaction) -> Result<Current> {
        let Some(boundary) = tx.boundary(command.destination_id()).await? else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "This input has no revision destination",
            ));
        };
        let old = match &boundary.current_revision_id {
            Some(id) => tx.record(id).await?,
            None => None,
        };
        if boundary.target.run_id != command.run_id()
            || boundary.target.expected_revision != command.expected_revision()
            || matches!(boundary.status, BoundaryStatus::Cancelled | BoundaryStatus::Moved)
        {
            return Err(self.stale());
        }
        let current = match command {
            Command::Replace(command) => {
                old.as_ref()
                    .is_some_and(|old| old.receipt.revision_id == command.target.revision_id)
                    && boundary.attempt_id == command.target.attempt_id
            }
            Command::Submit(command) => {
                command.target.step_run_id == boundary.target.step_run_id
                    && command.target.request_id == boundary.target.request_id
                    && command.action_id == boundary.capability.action_id
                    && command.supersedes_revision_id == boundary.current_revision_id
                    && (old.is_some() || boundary.status == BoundaryStatus::Waiting)
            }
        };
        if !current {
            return Err(self.stale());
        }
        if old.as_ref().is_some_and(|old| {
            old.delivery != RevisionHandoffState::Unclaimed || old.receipt.state != RevisionState::Pending
        }) {
            return Err(self.stale());
        }
        let payload = apply_schema(command.payload(), &boundary.capability)?;
        Ok(Current { boundary, old, payload })
    }

    async fn commit(&self, command: Command, context: &dyn RetryContext) -> Result<RevisionReceipt> {
        let run_id = command.run_id();
        with_run(&*self.opts.journal, run_id, async |tx| {
            context.reauthorize().await?;
            self.access.current()?.mutate(run_id).await?;
            if let Some(previous) = tx.committed(context.operation_id()).await? {
                return Ok(previous);
            }
            let Current { boundary, old, payload } = self.validate_current(&command, &*tx).await?;
            let binding = match context.read_binding().await? {
                Some(binding) => binding,
                None => {
                    let fields = [
                        ("revisionId", random_uuid()),
                        ("expectedRevision", random_uuid()),
                        ("attemptId", boundary.attempt_id.clone()),
                        ("destinationId", command.destination_id().to_owned()),
                    ];
                    let binding: JsonObject = fields
                        .into_iter()
                        .map(|(name, value)| (name.to_owned(), value.into()))
                        .collect();
                    context.bind(binding.clone()).await?;
                    binding
                }
            };
            let bound = |name: &str| binding.get(name).and_then(Json::as_str);
            let (Some(revision_id), Some(expected_revision)) = (bound("revisionId"), bound("expectedRevision")) else {
                return Err(self.stale());
            };
            if bound("attemptId") != Some(&boundary.attempt_id)
                || bound("destinationId") != Some(command.destination_id())
            {
                return Err(self.stale());
            }
            let access = self.access.current()?;
            let actor = access.actor().await?;
            if actor.principal_id != access.principal_id() {
                return Err(self.stale());
            }
            let receipt = RevisionReceipt {
                revision_id: revision_id.to_owned(),
                target: boundary.target.clone(),
                state: RevisionState::Pending,
                attempt_id: boundary.attempt_id.clone(),
                current_revision_id: revision_id.to_owned(),
                expected_revision: expected_revision.to_owned(),
            };
            let supersedes = old.map(|old| old.receipt.revision_id);
            let record = RevisionRecord {
                receipt: receipt.clone(),
                payload,
                capability: boundary.capability.clone(),
                delivery: RevisionHandoffState::Unclaimed,
                provenance: RevisionProvenance {
                    actor: actor.clone(),
                    workspace_id: access.workspace_id().to_owned(),
                    operation_id: context.operation_id().to_owned(),
                    source: RevisionSource::HumanRevision,
                    recorded_at: self.opts.now.as_ref().map_or_else(date::now_iso, |now| now()),
                },
                supersedes_revision_id: supersedes.clone(),
                prompt: None,
                handoff_id: None,
            };
            context.reauthorize().await?;
            self.access.current()?.mutate(run_id).await?;
            let decision = supersedes.is_none().then(|| RevisionDecision {
                request_id: boundary.target.request_id,
                step_run_id: boundary.target.step_run_id,
                answer: boundary.capability.action_id,
                actor,
            });
            tx.commit(RevisionCommit {
                operation_id: context.operation_id().to_owned(),
                record,
                supersedes_revision_id: supersedes,
                decision,
            })
            .await?;
            Ok(receipt)
        })
        .await
    }
}

struct Operation {
    core: Rc<Core>,
    replace: bool,
}

impl Operation {
    async fn commit(&self, command: Json, context: &dyn RetryContext) -> Result<Json> {
        let command = Command::read(command, self.replace)?;
        Ok(json::to_value(&self.core.commit(command, context).await?))
    }
}

#[async_trait(?Send)]
impl RetryOperation for Operation {
    fn kind(&self) -> RetryOperationKind {
        if self.replace {
            RetryOperationKind::RevisionReplace
        } else {
            RetryOperationKind::RevisionSubmit
        }
    }

    fn canonicalize(&self, command: &Json) -> Result<Json> {
        validate_revision_command(command, self.replace)
    }

    fn validates_fresh(&self) -> bool {
        self.core.opts.assert_retry_fence.is_some()
    }

    async fn validate_fresh(&self, command: Json) -> Result<()> {
        let Some(assert_fence) = &self.core.opts.assert_retry_fence else {
            return Ok(());
        };
        let core = &self.core;
        let command = Command::read(command, self.replace)?;
        // The shared claim store calls this only after a key lookup misses, while holding its
        // catalog mutex. Never acquire a run fence in that lock order.
        assert_fence(command.run_id())?;
        core.access.current()?.mutate(command.run_id()).await?;
        with_run(&*core.opts.journal, command.run_id(), async |tx| {
            core.validate_current(&command, &*tx).await?;
            core.access.current()?.mutate(command.run_id()).await?;
            assert_fence(command.run_id())
        })
        .await
    }

    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        self.commit(command, &*context).await
    }

    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        self.commit(command, &*context).await
    }
}

pub struct RevisionInputService {
    core: Rc<Core>,
    retries: Rc<dyn RetryClaims>,
    /// Register these two stable instances with the claims (#331) once, at startup.
    pub submit_operation: Rc<dyn RetryOperation>,
    pub replace_operation: Rc<dyn RetryOperation>,
}

impl RevisionInputService {
    pub fn new(opts: RevisionServiceOptions, retries: Rc<dyn RetryClaims>, access: RevisionAccessSource) -> Self {
        let core = Rc::new(Core { opts, access });
        let operation = |replace| {
            let core = core.clone();
            Rc::new(Operation { core, replace })
        };
        RevisionInputService {
            submit_operation: operation(false),
            replace_operation: operation(true),
            core,
            retries,
        }
    }

    pub async fn submit(
        &self,
        command: &RevisionCommand,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<RevisionReceipt>> {
        let run_id = &command.target.run_id;
        self.execute(
            &self.submit_operation,
            run_id,
            json::to_value(command),
            retry,
            authority,
        )
        .await
    }

    pub async fn replace_pending(
        &self,
        command: &ReplacePendingRevisionCommand,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<RevisionReceipt>> {
        let run_id = &command.target.run_id;
        self.execute(
            &self.replace_operation,
            run_id,
            json::to_value(command),
            retry,
            authority,
        )
        .await
    }

    async fn execute(
        &self,
        operation: &Rc<dyn RetryOperation>,
        run_id: &str,
        command: Json,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<RevisionReceipt>> {
        let access = self.core.access.current()?;
        if authority.principal_id() != access.principal_id() || authority.workspace_id() != access.workspace_id() {
            return Err(run_state("Revision authority does not match the authenticated service"));
        }
        authority.authorize(&command).await?;
        self.core.access.current()?.mutate(run_id).await?;
        operation.canonicalize(&command)?;
        let result = self
            .retries
            .execute(operation.clone(), command, retry, authority)
            .await?;
        result.try_map(|receipt| json::from_value(receipt).map_err(OrreryError::foreign))
    }

    pub async fn read_pending(&self, target: &PendingRevisionTarget) -> Result<PendingRevisionView> {
        let core = &self.core;
        let access = core.access.current()?;
        access.read(&target.run_id).await?;
        let journal = core.opts.read_journal.as_ref().unwrap_or(&core.opts.journal);
        let mut view = with_run(&**journal, &target.run_id, async |tx| {
            let granted = access.read(&target.run_id).await?;
            let record = exact_revision(&*tx, target, &core.opts.stale).await?;
            let boundary = tx.boundary(&target.destination_id).await?;
            // A prior content grant does not survive an asynchronous journal/status read.
            // Intersect both checks so a viewer cannot gain protected data mid-request either.
            let current = access.read(&target.run_id).await?;
            let grants = RevisionGrants {
                content: granted.content && current.content,
                mutate: granted.mutate && current.mutate,
            };
            Ok(project_pending(target, record, boundary, grants))
        })
        .await?;
        // Observational consistency verification also awaits storage after projecting.
        // Recheck access after that final await before returning protected text or a guard.
        let last = access.read(&target.run_id).await?;
        if !last.content {
            view.payload = None;
        }
        if !(last.content && last.mutate) {
            view.boundary = None;
            view.replacement_allowed = false;
        }
        Ok(view)
    }
}

fn project_pending(
    target: &PendingRevisionTarget,
    record: RevisionRecord,
    boundary: Option<RevisionBoundary>,
    grants: RevisionGrants,
) -> PendingRevisionView {
    let receipt = &record.receipt;
    let status = boundary.as_ref().map(|boundary| boundary.status);
    let matching = boundary.filter(|boundary| {
        boundary.current_revision_id.as_ref() == Some(&target.revision_id)
            && boundary.attempt_id == target.attempt_id
            && boundary.target.run_id == target.run_id
            && boundary.target.destination_id == target.destination_id
            && boundary.target.step_run_id == receipt.target.step_run_id
            && boundary.target.request_id == receipt.target.request_id
            && boundary.target.expected_revision == receipt.expected_revision
            && boundary.capability == record.capability
    });
    let unavailable_reason = if receipt.state == RevisionState::Delivered {
        Some(RevisionUnavailable::Delivered)
    } else if receipt.state == RevisionState::Rejected {
        Some(RevisionUnavailable::Cancelled)
    } else if record.delivery != RevisionHandoffState::Unclaimed {
        Some(RevisionUnavailable::DeliveryUncertain)
    } else if matching.is_none() || status == Some(BoundaryStatus::Moved) || receipt.state == RevisionState::Superseded
    {
        Some(RevisionUnavailable::TargetChanged)
    } else if status == Some(BoundaryStatus::Cancelled) {
        Some(RevisionUnavailable::Cancelled)
    } else {
        None
    };
    let replacement_allowed = grants.content && grants.mutate && unavailable_reason.is_none();
    // Explicit projection only. The pinned declaration supplies every destination and
    // constraint; journal provenance and private generation identifiers stay internal.
    let view = matching
        .filter(|_| replacement_allowed)
        .map(|boundary| RevisionBoundaryView {
            target: boundary.target,
            capability: RevisionCapability {
                payload: match boundary.capability.payload {
                    RevisionCapabilityPayload::Values {
                        input_schema,
                        max_bytes,
                    } => RevisionCapabilityPayload::Values {
                        input_schema: redact_workflow_input_schema(&input_schema),
                        max_bytes,
                    },
                    text @ RevisionCapabilityPayload::Text { .. } => text,
                },
                ..boundary.capability
            },
            destination_description: boundary.destination_description,
        });
    let rejected = status == Some(BoundaryStatus::Cancelled)
        && record.delivery == RevisionHandoffState::Unclaimed
        && receipt.state == RevisionState::Pending;
    PendingRevisionView {
        target: target.clone(),
        expected_revision: receipt.expected_revision.clone(),
        state: if rejected {
            RevisionState::Rejected
        } else {
            receipt.state
        },
        payload: grants.content.then_some(record.payload),
        boundary: view,
        replacement_allowed,
        unavailable_reason,
    }
}

pub async fn exact_revision(
    tx: &dyn RevisionTransaction,
    target: &PendingRevisionTarget,
    stale: &Stale,
) -> Result<RevisionRecord> {
    tx.record(&target.revision_id)
        .await?
        .filter(|record| {
            record.receipt.target.run_id == target.run_id
                && record.receipt.target.destination_id == target.destination_id
                && record.receipt.attempt_id == target.attempt_id
        })
        .ok_or_else(|| stale())
}

/// `authorize` of [`register_revision_input_operation`], given the command's run.
pub type AuthorizeRun = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<()>>>;

struct AuthoritativeReceipt {
    journal: Rc<dyn RevisionJournal>,
    authorize: Option<AuthorizeRun>,
}

impl AuthoritativeReceipt {
    async fn authorize(&self, command: &Json) -> Result<String> {
        let run_id = command["target"]["runId"].as_str().ok_or_else(invalid)?.to_owned();
        if let Some(authorize) = &self.authorize {
            authorize(run_id.clone()).await?;
        }
        Ok(run_id)
    }
}

#[async_trait(?Send)]
impl RetryClaimChecks for AuthoritativeReceipt {
    async fn authorize_claim(&self, command: Json, _: Option<JsonObject>, _: bool) -> Result<()> {
        self.authorize(&command).await.map(drop)
    }

    async fn verify_accepted(
        &self,
        command: Json,
        binding: Option<JsonObject>,
        result: Json,
        operation_id: &str,
    ) -> Result<()> {
        let run_id = command["target"]["runId"].as_str().ok_or_else(invalid)?;
        with_run(&*self.journal, run_id, async |tx| {
            // The journal acquires run ownership and synchronizes its public markers before
            // exposing committed receipts. Recheck live grants after waiting for that fence.
            self.authorize(&command).await?;
            let receipt = tx.committed(operation_id).await?;
            let certain = receipt.is_some_and(|receipt| {
                let bound = orrery_base::json!({
                    "revisionId": receipt.revision_id,
                    "expectedRevision": receipt.expected_revision,
                    "attemptId": receipt.attempt_id,
                    "destinationId": receipt.target.destination_id,
                });
                let target = &command["target"];
                let same_target = if command.get("actionId").is_some() {
                    json::to_value(&receipt.target) == *target
                } else {
                    command["expectedRevision"] == receipt.target.expected_revision
                        && target["attemptId"] == receipt.attempt_id
                };
                json::to_value(&receipt) == result
                    && binding.clone().map(Json::Object) == Some(bound)
                    && receipt.state == RevisionState::Pending
                    && receipt.current_revision_id == receipt.revision_id
                    && receipt.target.run_id == run_id
                    && target["destinationId"] == receipt.target.destination_id
                    && same_target
            });
            if certain {
                return Ok(());
            }
            let message = "Revision receipt is uncertain; its authoritative marker is unavailable or inconsistent";
            Err(run_state(message).with_details(orrery_base::json!({
                "reason": "revision-publication-uncertain",
                "operationId": operation_id,
            })))
        })
        .await
    }
}

/// Internal composition seam: cached claims never substitute for the authoritative revision
/// commit.
pub fn register_revision_input_operation(
    claims: &RegisteredRetryClaims,
    operation: &Rc<dyn RetryOperation>,
    journal: Rc<dyn RevisionJournal>,
    authorize: Option<AuthorizeRun>,
) -> Result<()> {
    let checks = AuthoritativeReceipt { journal, authorize };
    claims.register(operation.clone(), Some(Rc::new(checks))).map(drop)
}

/// One trusted registration per operation kind, with request-scoped live authority. Background
/// recovery must enter `for_access` too.
pub struct RevisionInputServices {
    service: Rc<RevisionInputService>,
    scope: Rc<AsyncLocal<Access>>,
}

impl RevisionInputServices {
    pub fn new(opts: RevisionServiceOptions, retries: Rc<dyn RetryClaims>) -> Self {
        let scope = Rc::new(AsyncLocal::new());
        let access = RevisionAccessSource::Scoped(scope.clone());
        RevisionInputServices {
            service: Rc::new(RevisionInputService::new(opts, retries, access)),
            scope,
        }
    }

    pub fn operations(&self) -> [&Rc<dyn RetryOperation>; 2] {
        [&self.service.submit_operation, &self.service.replace_operation]
    }

    pub fn register(&self, claims: &RegisteredRetryClaims) -> Result<()> {
        for operation in self.operations() {
            let access = self.service.core.access.clone();
            let authorize: AuthorizeRun = Rc::new(move |run_id| {
                let access = access.current();
                Box::pin(async move { access?.mutate(&run_id).await })
            });
            let journal = self.service.core.opts.journal.clone();
            register_revision_input_operation(claims, operation, journal, Some(authorize))?;
        }
        Ok(())
    }

    pub fn for_access(&self, access: Rc<dyn RevisionAccess>) -> ScopedRevisions {
        ScopedRevisions {
            service: self.service.clone(),
            scope: self.scope.clone(),
            access: Rc::new(access),
        }
    }
}

/// The revision service for one authenticated caller.
#[derive(Clone)]
pub struct ScopedRevisions {
    service: Rc<RevisionInputService>,
    scope: Rc<AsyncLocal<Access>>,
    access: Rc<Access>,
}

impl ScopedRevisions {
    pub async fn submit(
        &self,
        command: &RevisionCommand,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<RevisionReceipt>> {
        let work = self.service.submit(command, retry, authority);
        self.scope.run(self.access.clone(), work).await
    }

    pub async fn replace_pending(
        &self,
        command: &ReplacePendingRevisionCommand,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<RevisionReceipt>> {
        let work = self.service.replace_pending(command, retry, authority);
        self.scope.run(self.access.clone(), work).await
    }

    pub async fn read_pending(&self, target: &PendingRevisionTarget) -> Result<PendingRevisionView> {
        self.scope
            .run(self.access.clone(), self.service.read_pending(target))
            .await
    }
}
