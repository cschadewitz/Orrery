//! The `address-feedback` workflow's trusted nodes (#1852, #453; experimental flag `feedback-triggers`).
//! Design: docs/feedback-triggers.md, "Execution".
//!
//! - `custom:feedback-load` reads the sealed batch the run was admitted for, and its items' text
//!   from protected storage, into the working var `feedback` for the agent's prompt. Every text is
//!   first made one of the run's protected values, so the public log, views and the daemon's log
//!   show `[REDACTED]` where it would be, while the run itself reads it exactly.
//! - `custom:feedback-report` checks the agent's answer against the same batch: one outcome for
//!   every item, nothing else. It joins the verify step's own receipts, one per verify vector of
//!   the binding, and writes the report artifact, which is what a later publisher reads. The
//!   agent's notes are untrusted output.
//!
//! Both nodes run only in a root run that a feedback trigger principal admitted: no parent, no
//! stated origin, an actor whose principal is the trigger principal of the binding the source
//! resolves, and launch vars (read as admitted, never the working vars) that name that binding's
//! repository. Anything else is refused, as the memory nodes refuse a run a client started.
//!
//! The batch is bound to what was sealed, not only to its ids: its binding revision and profile
//! digest must be the enabled binding's current ones, the profile must verify now, and every item's
//! canonical payload must have exactly the content digest the batch sealed for that event. Text
//! that changed after sealing is refused, never shown. This is experimental, not a certified guard.
//!
//! Unbound (no source), the nodes refuse to run, so the shipped workflow validates everywhere and
//! does nothing until a daemon with the flag on binds them ([`bind_address_feedback`]).

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_js::{json as js, regexp, string};
use orrery_model::{
    ArtifactRef, ArtifactSpec, FeedbackBatch, FeedbackBinding, FeedbackBindingState, OrreryEventPayload, StepResult,
    StepStatus, VarsSet,
};
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, RecordArtifact, StepContext, StepEffect, StepOutcome};
use orrery_schema::{Parse as _, ZodError};
use orrery_store::{EventRange, ExecutionInputs, document_version};
use serde::Serialize;

pub use crate::generated::triggers_address_feedback::{
    ADDRESS_FEEDBACK_LAUNCH_SCHEMA, AddressFeedbackItem, AddressFeedbackLaunch, AddressFeedbackPayload,
    FeedbackOutcome, FeedbackOutcomeItems, FeedbackOutcomeItemsStatus,
};
use crate::verify_inputs::FeedbackVerifyIsolation;

#[cfg(test)]
mod tests;

/// The working var `custom:feedback-load` publishes for the prompt.
pub const FEEDBACK_VAR: &str = "feedback";
/// The deliverable kind the agent writes: one outcome per item.
pub const FEEDBACK_OUTCOME_KIND: &str = "feedback-outcome";
/// The artifact kind of each verify command's result (`command.kind` of the verify steps).
pub const FEEDBACK_VERIFY_KIND: &str = "feedback-verify";
/// The artifact kind of each prepare command's result (never a verify receipt).
pub const FEEDBACK_PREPARE_KIND: &str = "feedback-prepare";
/// The workflow node that runs the binding's verify vectors; only its receipts count.
pub const FEEDBACK_VERIFY_NODE: &str = "verify";
/// The artifact kind of the report `custom:feedback-report` writes.
pub const FEEDBACK_REPORT_KIND: &str = "feedback-report";

/// The receipt name of the binding's verify vector at `index` (from 0), as the verify step records it.
pub fn feedback_verify_receipt_name(index: usize) -> String {
    format!("verify-{}", index + 1)
}

/// Bounds on what one batch may put in front of the agent.
pub const FEEDBACK_ITEM_CHARS: usize = 16_000;
pub const FEEDBACK_BATCH_CHARS: usize = 64_000;

/// The content digest of a canonical payload: what a sealed batch records for its event.
pub fn feedback_payload_digest(payload: &AddressFeedbackPayload) -> String {
    format!("sha256:{}", document_version(payload))
}

/// Who started a run, as its private creation event records them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackRunActor {
    pub principal_id: String,
    pub credential_id: Option<String>,
}

/// A sealed batch and its items, in batch order. The items are as they were read: the nodes check
/// them against `AddressFeedbackItemSchema`, which refuses a field a payload does not have.
#[derive(Clone, Debug)]
pub struct SealedFeedback {
    pub batch: FeedbackBatch,
    pub items: Vec<Json>,
}

/// What the nodes read, bound by composition. `trigger_binding` is the one place that says whether
/// the run's actor is a feedback trigger principal, and of which binding: by the principal id and
/// credential id the daemon issued (the binding's recorded principal, re-checked with
/// `resolve_trigger_principal`, #449), never by a name pattern. A revoked principal resolves to nothing.
#[async_trait(?Send)]
pub trait AddressFeedbackSource {
    async fn trigger_binding(&self, actor: &FeedbackRunActor) -> Result<Option<FeedbackBinding>>;
    /// The sealed batch and its items; `None` when it is not (or no longer) there. Each item's
    /// payload is read from protected storage and verified there against the digest it is stored
    /// under; the nodes check it again against the digest the batch sealed.
    async fn batch(&self, binding_id: &str, batch_id: &str) -> Result<Option<SealedFeedback>>;
    /// The binding's execution profile digest as the daemon would run it now, recomputed from the
    /// current configuration (`check_feedback_profile`, #449); `None` when it cannot be verified.
    async fn current_profile_digest(&self, binding: &FeedbackBinding) -> Result<Option<String>>;
    /// What this host offers to bind verify inputs (`system_feedback_verify_isolation`, #2150). With
    /// it, verify runs on read-only bound inputs and its receipts say `input-bound`; without it they
    /// are `provisional`, as before.
    fn verify_isolation(&self) -> Option<Rc<FeedbackVerifyIsolation>> {
        None
    }
}

/// `None`: a daemon with no feedback triggers, where every node refuses.
pub type BoundSource = Option<Rc<dyn AddressFeedbackSource>>;

/// The report artifact's data (`feedback-report`, JSON). Ids, statuses, exit codes and notes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackReport {
    /// 1.
    pub v: i64,
    pub batch_id: String,
    pub binding_id: String,
    pub repository_id: i64,
    pub pr_number: i64,
    pub head_sha: String,
    pub items: Vec<FeedbackReportItem>,
    /// The verify step's receipts, one per verify vector of the binding that ran, in vector order
    /// (`index` from 0). A vector with no receipt did not run.
    pub verify: Vec<FeedbackReportReceipt>,
    /// How many verify vectors the binding names: every one needs a receipt to pass.
    pub verify_expected: usize,
    /// Every verify vector of the binding has exactly one receipt from this run's verify step, exit 0.
    pub verify_passed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackReportItem {
    pub event_id: String,
    pub kind: String,
    pub native_id: i64,
    pub status: FeedbackOutcomeItemsStatus,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackReportReceipt {
    pub index: usize,
    pub artifact_id: String,
    pub name: String,
    pub exit_code: i64,
}

/// The binding and batch a run was admitted for.
#[derive(Clone, Debug)]
pub struct AdmittedFeedbackRun {
    pub binding: FeedbackBinding,
    pub batch: FeedbackBatch,
    pub items: Vec<AddressFeedbackItem>,
    pub launch: AddressFeedbackLaunch,
}

fn run_state(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

/// The binding and batch a run was admitted for, when the run may address feedback at all.
/// Re-read at every node: nothing is carried in working vars between them.
pub async fn admitted_feedback_run(ctx: &dyn StepContext, source: &BoundSource) -> Result<AdmittedFeedbackRun> {
    let unsupported = |message| OrreryError::new(ErrorCode::NotSupported, message);
    let not_a_trigger = || unsupported("only a feedback trigger starts address-feedback");
    let source = source
        .as_ref()
        .ok_or_else(|| unsupported("feedback triggers are off on this daemon"))?;
    // The creation event as admitted, from the private record: the public log keeps no credential.
    let events = &ctx.stores().events;
    let range = EventRange {
        limit: Some(1),
        ..EventRange::default()
    };
    let first = events.read_range(&ctx.run().id, range).await?.into_iter().next();
    let first = first.filter(|event| matches!(event.payload, OrreryEventPayload::RunCreated(_)));
    let (Some(first), Some(sync)) = (first, events.event_sync()) else {
        return Err(not_a_trigger());
    };
    let OrreryEventPayload::RunCreated(created) = sync.synchronize_event(&first).await?.payload else {
        return Err(not_a_trigger());
    };
    if created.parent_run_id.is_some() || created.origin.is_some() {
        return Err(not_a_trigger());
    }
    let actor = created.actor.ok_or_else(not_a_trigger)?;
    let actor = FeedbackRunActor {
        principal_id: actor.principal_id,
        credential_id: actor.credential_id,
    };
    let binding = source.trigger_binding(&actor).await?;
    let binding = binding
        .filter(|binding| binding.workflow_id == ctx.definition().id)
        .ok_or_else(not_a_trigger)?;
    if binding.state != FeedbackBindingState::Enabled {
        return Err(run_state("the run's binding is not enabled"));
    }
    // As admitted: the private launch record, never the working vars a step may change.
    let launch = ["batchId", "repositoryId", "prNumber"]
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), ctx.run().launch_var(name)?)));
    let launch = Json::Object(launch.collect());
    let launch = ADDRESS_FEEDBACK_LAUNCH_SCHEMA
        .read::<AddressFeedbackLaunch>(&launch)
        .ok()
        .filter(|launch| launch.repository_id == binding.repository_id)
        .ok_or_else(|| run_state("the run's launch does not name its binding's repository"))?;
    let loaded = source.batch(&binding.binding_id, &launch.batch_id).await?;
    let loaded = loaded.ok_or_else(|| run_state("the run's batch is not available"))?;
    let batch = FeedbackBatch::parse(&js::to_value(&loaded.batch))?;
    let items = loaded.items.iter().map(AddressFeedbackItem::parse);
    let items = items.collect::<std::result::Result<Vec<_>, ZodError>>()?;
    if batch.batch_id != launch.batch_id
        || batch.binding_id != binding.binding_id
        || batch.lane.workspace_id != binding.workspace_id
        || batch.lane.repository_id != binding.repository_id
        || batch.lane.pr_number != launch.pr_number
    {
        return Err(run_state("the batch is not the one the run was admitted for"));
    }
    // Sealed under the binding as it is now, and the profile it was sealed under still verifies.
    if batch.binding_revision != binding.revision || batch.profile_digest != binding.profile_digest {
        return Err(run_state(
            "the batch was sealed under another revision or profile of its binding",
        ));
    }
    if source.current_profile_digest(&binding).await?.as_ref() != Some(&binding.profile_digest) {
        return Err(run_state("the binding's execution profile does not verify"));
    }
    // The checkout is the head the batch was verified against (admitted with that expected object).
    let checkout = ctx.workspace().root_provisioning.as_ref();
    if checkout.map(|root| &root.base_commit) != Some(&batch.head_sha) {
        return Err(run_state("the run's checkout is not the batch's head"));
    }
    // The items are exactly the batch's events, in order, each with exactly the content it was
    // sealed with: the canonical payload's digest is the one the batch recorded.
    let sealed = items.len() == batch.events.len()
        && items.iter().zip(&batch.events).all(|(item, event)| {
            item.event_id == event.event_id
                && item.payload.kind() == event.kind.as_str()
                && item.payload.native_id() == event.native_id
                && feedback_payload_digest(&item.payload) == event.content_digest
        });
    if !sealed {
        return Err(run_state("the batch's items do not match what was sealed"));
    }
    let lengths = || items.iter().map(|item| string::len(item.payload.body()));
    if lengths().any(|length| length > FEEDBACK_ITEM_CHARS) || lengths().sum::<usize>() > FEEDBACK_BATCH_CHARS {
        return Err(run_state("the batch's text is over its bound"));
    }
    Ok(AdmittedFeedbackRun {
        binding,
        batch,
        items,
        launch,
    })
}

/// The items as the prompt shows them: one block each, its id to answer by, its text quoted.
pub fn render_feedback(items: &[AddressFeedbackItem]) -> String {
    let block = |item: &AddressFeedbackItem| {
        let AddressFeedbackItem {
            event_id,
            reviewer_login,
            payload,
        } = item;
        let place = match payload {
            AddressFeedbackPayload::ReviewComment(comment) => {
                let line = comment.line.map(|line| format!(":{line}")).unwrap_or_default();
                format!(" · {}{line}", comment.path)
            }
            AddressFeedbackPayload::Review(_) | AddressFeedbackPayload::IssueComment(_) => String::new(),
        };
        let quoted = if payload.body().is_empty() {
            "> (no text; the review's state only)".to_owned()
        } else {
            regexp!("^", "gm").replace(payload.body(), "> ")
        };
        format!(
            "### {event_id} · {} by {reviewer_login}{place}\n\n{quoted}",
            payload.kind()
        )
    };
    items.iter().map(block).collect::<Vec<_>>().join("\n\n")
}

/// The verify step's receipts (#1852): only what this run's one completed `verify` step recorded
/// (its result's artifacts), each a `feedback-verify` artifact it recorded itself, named for the
/// vector it ran (`verify-1`, `verify-2`, ... in the binding's order) and holding that command's exit
/// code. Vectors run in order and stop at the first that fails, so the receipts are a prefix of the
/// binding's vectors, ending early only at a failure; with no completed verify step, none ran. Another
/// artifact of the same kind (another step's, another attempt's, an agent's) is never one. Anything
/// inconsistent refuses the report.
fn verify_receipts(ctx: &dyn StepContext, binding: &FeedbackBinding) -> Result<Vec<FeedbackReportReceipt>> {
    let invalid = || {
        OrreryError::new(
            ErrorCode::ArtifactInvalid,
            "the verify step's receipts are not one per vector it ran",
        )
    };
    let run = ctx.run();
    let state = run.state.borrow();
    let mut steps = state
        .steps
        .values()
        .filter(|step| step.node_id == FEEDBACK_VERIFY_NODE && step.status == StepStatus::Completed);
    let Some(step) = steps.next() else {
        return Ok(Vec::new());
    };
    if steps.next().is_some() || step.reused_from.is_some() {
        return Err(invalid());
    }
    // Its receipts are its `feedback-verify` artifacts; the step also records the setup it ran
    // (prepare, in its verify checkout), which is never a receipt.
    let ids = step.result.iter().flat_map(|result| &result.artifact_ids);
    let is_prepare = |id: &String| {
        let artifact = state.artifacts.get(id);
        artifact.is_some_and(|artifact| artifact.kind == FEEDBACK_PREPARE_KIND)
    };
    let ids: Vec<&String> = ids.filter(|id| !is_prepare(id)).collect();
    let mut receipts: Vec<FeedbackReportReceipt> = Vec::new();
    for (index, id) in ids.into_iter().enumerate() {
        let artifact = state.artifacts.get(id).ok_or_else(invalid)?;
        let exit_code = artifact.data.get("exitCode").and_then(Json::as_i64);
        let is_own = artifact.kind == FEEDBACK_VERIFY_KIND
            && artifact.name == feedback_verify_receipt_name(index)
            && artifact.produced_by.run_id == run.id
            && artifact.produced_by.step_run_id.as_ref() == Some(&step.id)
            && receipts.iter().all(|receipt| receipt.artifact_id != artifact.id);
        let exit_code = exit_code.filter(|_| is_own).ok_or_else(invalid)?;
        receipts.push(FeedbackReportReceipt {
            index,
            artifact_id: artifact.id.clone(),
            name: artifact.name.clone(),
            exit_code,
        });
    }
    // A completed verify step ran at least the first vector, and at most every one, once each.
    let (Some((last, earlier)), true) = (receipts.split_last(), receipts.len() <= binding.verify.len()) else {
        return Err(invalid());
    };
    // Only the last receipt may be a failure, and only it may end the list early.
    let ended_early = receipts.len() < binding.verify.len();
    if earlier.iter().any(|receipt| receipt.exit_code != 0) || (ended_early && last.exit_code == 0) {
        return Err(invalid());
    }
    Ok(receipts)
}

/// The outcome of a node that refused before it changed anything.
pub fn refused_feedback_step(error: &OrreryError) -> StepOutcome {
    let refused = if error.downcast_ref::<ZodError>().is_some() {
        StepOutcome::failed(ErrorCode::RunState, "a feedback record is malformed")
    } else {
        StepOutcome::failed(error.code().clone(), error.message())
    };
    refused.with_details(json!({})).with_effect(StepEffect::None)
}

fn invalid_answer(message: &str, details: Json) -> StepOutcome {
    StepOutcome::failed(ErrorCode::ArtifactInvalid, message)
        .with_details(details)
        .with_effect(StepEffect::None)
}

/// The spec of a JSON artifact a trusted node writes from its own record.
pub(crate) fn record_spec(kind: &str, name: &str) -> ArtifactSpec {
    ArtifactSpec {
        kind: kind.to_owned(),
        name: Some(name.to_owned()),
        path: String::new(),
        media_type: Some("application/json".to_owned()),
        required: true,
        validate: None,
    }
}

/// `completed({ artifactIds, data })`.
pub(crate) fn completed(artifact_ids: Vec<String>, data: Json) -> StepOutcome {
    let Json::Object(data) = data else {
        unreachable!("a step's data is an object");
    };
    StepOutcome::completed(StepResult {
        artifact_ids,
        data: data.into_iter().collect(),
        ..StepResult::default()
    })
}

/// `custom:feedback-load`: publish the batch's items, protected, for the agent's prompt.
pub struct FeedbackLoadExecutor {
    pub source: BoundSource,
}

impl FeedbackLoadExecutor {
    async fn load(&self, ctx: &dyn StepContext) -> Result<StepOutcome> {
        let AdmittedFeedbackRun { batch, items, .. } = admitted_feedback_run(ctx, &self.source).await?;
        // Protect every text before anything that carries it is written: the public log and
        // views redact it, the run reads it exactly.
        let texts = items.iter().map(|item| item.payload.body());
        let texts: Vec<Json> = texts.filter(|body| !body.is_empty()).map(Json::from).collect();
        if !texts.is_empty() {
            let definition = ctx.definition();
            let protected = ExecutionInputs::new(
                Vec::new(),
                texts,
                ctx.run().id.clone(),
                definition.id.clone(),
                definition.version.clone(),
                IndexMap::new(),
            );
            ctx.run().inherit_sensitivity(&protected).await?;
        }
        let ids: Vec<&String> = items.iter().map(|item| &item.event_id).collect();
        let feedback = json!({
            "batchId": batch.batch_id,
            "headSha": batch.head_sha,
            "count": items.len(),
            "ids": ids,
            "text": render_feedback(&items),
        });
        let vars = VarsSet {
            vars: IndexMap::from([(FEEDBACK_VAR.to_owned(), feedback)]),
        };
        ctx.emit(vars.into()).await?;
        Ok(completed(Vec::new(), json!({ "items": items.len() })))
    }
}

#[async_trait(?Send)]
impl NodeExecutor for FeedbackLoadExecutor {
    fn node_type(&self) -> &str {
        "custom:feedback-load"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let loaded = self.load(&*ctx).await;
        Ok(loaded.unwrap_or_else(|error| refused_feedback_step(&error)))
    }
}

/// `custom:feedback-report`: check the agent's answer against the batch and write the report.
pub struct FeedbackReportExecutor {
    pub source: BoundSource,
}

impl FeedbackReportExecutor {
    async fn report(&self, ctx: &dyn StepContext) -> Result<StepOutcome> {
        let admitted = admitted_feedback_run(ctx, &self.source).await?;
        let AdmittedFeedbackRun {
            binding,
            batch,
            items,
            launch,
        } = admitted;
        let answer = required_input(ctx, FEEDBACK_OUTCOME_KIND).await?;
        if answer.produced_by.run_id != ctx.run().id {
            return Ok(invalid_answer("the outcome was not written by this run", json!({})));
        }
        // Untrusted output: the run's protected values are redacted before anything is kept.
        let answered = answer.data.get("items");
        let answered: JsonObject = answered
            .map(|items| ("items".to_owned(), items.clone()))
            .into_iter()
            .collect();
        let answered = ctx.run().redact_secrets(Json::Object(answered));
        let Ok(outcome) = FeedbackOutcome::parse(&answered) else {
            return Ok(invalid_answer("the outcome is not one status per item", json!({})));
        };
        let mut by_id: IndexMap<String, FeedbackOutcomeItems> = IndexMap::new();
        for item in outcome.items {
            if by_id.contains_key(&item.id) {
                return Ok(invalid_answer("the outcome answers an item twice", json!({})));
            }
            by_id.insert(item.id.clone(), item);
        }
        let mut accounted = Vec::new();
        for item in &items {
            let Some(outcome) = by_id.shift_remove(&item.event_id) else {
                continue;
            };
            accounted.push(FeedbackReportItem {
                event_id: item.event_id.clone(),
                kind: item.payload.kind().to_owned(),
                native_id: item.payload.native_id(),
                status: outcome.status,
                note: outcome.note,
            });
        }
        let (missing, unknown) = (items.len() - accounted.len(), by_id.len());
        if missing > 0 || unknown > 0 {
            return Ok(invalid_answer(
                "the outcome does not account for exactly the batch's items",
                json!({ "missing": missing, "unknown": unknown }),
            ));
        }
        let verify = verify_receipts(ctx, &binding)?;
        let receipts = verify.iter().map(|receipt| receipt.artifact_id.clone());
        let parents = std::iter::once(answer.id.clone()).chain(receipts).collect();
        let report = FeedbackReport {
            v: 1,
            batch_id: batch.batch_id,
            binding_id: binding.binding_id,
            repository_id: launch.repository_id,
            pr_number: launch.pr_number,
            head_sha: batch.head_sha,
            items: accounted,
            verify_expected: binding.verify.len(),
            // Every vector the binding names has its receipt here and passed; none is not a pass.
            verify_passed: verify.len() == binding.verify.len() && verify.iter().all(|receipt| receipt.exit_code == 0),
            verify,
        };
        let artifact = record_json(ctx, &record_spec(FEEDBACK_REPORT_KIND, "report"), &report, parents).await?;
        Ok(completed(
            vec![artifact.id],
            json!({ "items": report.items.len(), "verifyPassed": report.verify_passed }),
        ))
    }
}

/// The run's artifact of `kind`, which the node needs.
pub(crate) async fn required_input(ctx: &dyn StepContext, kind: &str) -> Result<orrery_model::Artifact> {
    let wanted = ArtifactRef {
        kind: Some(kind.to_owned()),
        required: true,
        ..ArtifactRef::default()
    };
    let resolved = ctx.resolve_inputs(&[wanted]).await?.into_iter().next().flatten();
    // `resolve_inputs` fails for a required artifact that is not there.
    let resolved = resolved.ok_or_else(|| run_state(&format!("the run has no {kind} artifact")))?;
    Ok(resolved.artifact)
}

/// Record a trusted node's own JSON.
pub(crate) async fn record_json(
    ctx: &dyn StepContext,
    spec: &ArtifactSpec,
    data: &impl Serialize,
    parents: Vec<String>,
) -> Result<orrery_model::Artifact> {
    let extra = RecordArtifact {
        parents: Some(parents),
        json: Some(js::to_value(data)),
        ..RecordArtifact::default()
    };
    ctx.record_artifact(spec, &js::stringify(data), extra).await
}

#[async_trait(?Send)]
impl NodeExecutor for FeedbackReportExecutor {
    fn node_type(&self) -> &str {
        "custom:feedback-report"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let reported = self.report(&*ctx).await;
        Ok(reported.unwrap_or_else(|error| refused_feedback_step(&error)))
    }
}

/// Bind the address-feedback nodes in `registry` to `source`; unbound (`None`), they refuse to run.
pub fn bind_address_feedback(registry: &NodeExecutorRegistry, source: BoundSource) {
    registry
        .register(Rc::new(FeedbackLoadExecutor { source: source.clone() }))
        .register(Rc::new(FeedbackReportExecutor { source }));
}
