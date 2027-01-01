//! Generated from packages/core/src/events/events.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::events_hook_ran::{HookRanPayload, HookStricterEntry};
use super::model_actor_via::ActorVia;
use super::model_agent_media::{AgentMedia, AgentMediaOmitted};
use super::model_agent_own_memory::AgentOwnMemoryRecord;
use super::model_artifact::Artifact;
use super::model_one_off::{RunOneOff, RunTurnLimit};
use super::model_run::{
    BranchSkipReason, DryRun, EffectReviewDecision, ErrorInfo, EvalTrial, FileCheckpoint, FileRestoreFile, GateOption,
    HumanInputLiveIdentity, NotRestoredCall, RunActor, RunCheckpoint, RunCollaboration, RunCoordinator, RunOrigin,
    RunOutcome, RunOverrides, RunStatus, StepResult, Workspace,
};
use super::model_run_provenance::RunProvenance;

/// The longest mark label and line an agent may leave (#1401).
pub const MEMORY_MARK_LABEL_CHARS: i64 = 80;

pub const MEMORY_MARK_LINE_CHARS: i64 = 300;

pub const TOOL_BODY_MAX_CHARS: i64 = 2_000;

/// Safe stable correlation for atomic journal publication; never a client retry key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventJournalCorrelation {
    pub kind: EventJournalCorrelationKind,
    pub id: String,
    pub revision: i64,
}

/// Verified server-side actor; never accepted from workflow vars or caller-supplied RPC fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutationActor {
    pub principal_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    /// Set only by the daemon itself: its coordinator execution path (#1885: the thread and action it ran
    /// for), or an `orrery` hook's call (#1943: the hook and delivery; `ActorViaSchema`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<ActorVia>,
}

impl MutationActor {
    /// The fields without a default. The others have theirs.
    pub fn new(principal_id: String) -> Self {
        Self {
            principal_id,
            credential_id: None,
            via: None,
        }
    }
}

/// One side of a tool call as stored: the args the agent sent, or the result it
/// got back, JSON-encoded and capped at `TOOL_BODY_MAX_CHARS`.
///
/// `length` is the length the body had *before* the cap, so a reader can say
/// "this was 48,000 characters, you are seeing 2,000" without guessing and
/// without the answer drifting if the cap is ever changed. When nothing was
/// dropped, `length === text.length`; `toolBodyTruncated` is that comparison.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallBody {
    pub text: String,
    pub length: i64,
}

/// The model tokens an agent says its session has used so far (#345): running totals, by kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTokens {
    /// Every input token, those read from and written to a cache included.
    pub input: i64,
    /// The part of `input` read from the provider's cache.
    pub cached_input: i64,
    /// The part of `input` written to it. Absent from an agent that does not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<i64>,
    pub output: i64,
    /// The session did work these totals leave out, so they are a lower bound.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

impl AgentTokens {
    /// The fields without a default. The others have theirs.
    pub fn new(input: i64, cached_input: i64, output: i64) -> Self {
        Self {
            input,
            cached_input,
            cache_write: None,
            output,
            partial: false,
        }
    }
}

/// Compact, storage-friendly form of an ACP session update.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUpdateSummary {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locations: Option<Vec<String>>,
    /// What the tool was called with. Absent on updates that are not tool calls, and on logs written before v0.4.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<ToolCallBody>,
    /// What the tool came back with. Absent until the call reports a result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<ToolCallBody>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_entries: Option<Vec<AgentUpdateSummaryPlanEntries>>,
    /// A `usage_update`'s cost (#1402): what the agent says its session has spent so far, an
    /// estimate. Absent on other updates, from an agent that reports none, and on logs written
    /// before v0.9.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<AgentUpdateSummaryCost>,
    /// A `usage_update`'s token totals (#345). Absent as `cost` is, and on logs written before v0.12.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<AgentTokens>,
    /// The pictures and recordings this update returned (#2536, protocol 2.194; incubating flag
    /// `remote-files`), each kept in the store before this event was appended. Never their bytes.
    /// Absent when there were none, with the flag off, and on logs written before it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<Vec<AgentMedia>>,
    /// The ones that were not kept, and why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_omitted: Option<Vec<AgentMediaOmitted>>,
}

impl AgentUpdateSummary {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: String) -> Self {
        Self {
            kind,
            text: None,
            tool_call_id: None,
            title: None,
            tool_kind: None,
            status: None,
            locations: None,
            args: None,
            result: None,
            plan_entries: None,
            cost: None,
            tokens: None,
            media: None,
            media_omitted: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum OrreryEventType {
        RunCreated = "run.created",
        RunStarted = "run.started",
        RunPaused = "run.paused",
        RunResumed = "run.resumed",
        RunCompleted = "run.completed",
        RunFailed = "run.failed",
        RunCancelled = "run.cancelled",
        VarsSet = "vars.set",
        StepScheduled = "step.scheduled",
        StepStarted = "step.started",
        StepInputs = "step.inputs",
        StepWaiting = "step.waiting",
        StepCompleted = "step.completed",
        StepFailed = "step.failed",
        StepCancelled = "step.cancelled",
        StepSkipped = "step.skipped",
        StepFilesRestoreStarted = "step.files.restore.started",
        StepFilesRestored = "step.files.restored",
        StepEffectReviewed = "step.effect.reviewed",
        AgentSessionOpened = "agent.session.opened",
        AgentTurnStarted = "agent.turn.started",
        AgentUpdate = "agent.update",
        AgentFileObserved = "agent.file.observed",
        AgentSessionControlled = "agent.session.controlled",
        AgentMemoryMarked = "agent.memory.marked",
        AgentPeerDelivered = "agent.peer.delivered",
        AgentPermission = "agent.permission",
        AgentFsAuthorized = "agent.fs.authorized",
        AgentFsCompleted = "agent.fs.completed",
        AgentTurnCompleted = "agent.turn.completed",
        AgentSessionClosed = "agent.session.closed",
        HookRan = "hook.ran",
        ArtifactRecorded = "artifact.recorded",
        ArtifactRejected = "artifact.rejected",
        PlanSignalsRejected = "plan.signals.rejected",
        DecisionResolved = "decision.resolved",
        LoopIteration = "loop.iteration",
        ChildSpawned = "child.spawned",
        ChildFinished = "child.finished",
        BranchSkipped = "branch.skipped",
        HumanRequested = "human.requested",
        ContinuationRecorded = "continuation.recorded",
        RevisionRecorded = "revision.recorded",
        HumanAnswered = "human.answered",
    }
}

/// What one kind of [`OrreryEvent`] holds.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum OrreryEventPayload {
    RunCreated(RunCreated),
    RunStarted(RunStarted),
    RunPaused(RunPaused),
    RunResumed(RunResumed),
    RunCompleted(RunCompleted),
    RunFailed(RunFailed),
    RunCancelled(RunCancelled),
    VarsSet(VarsSet),
    StepScheduled(StepScheduled),
    StepStarted(StepStarted),
    StepInputs(StepInputs),
    StepWaiting(StepWaiting),
    StepCompleted(StepCompleted),
    StepFailed(StepFailed),
    StepCancelled(StepCancelled),
    StepSkipped(StepSkipped),
    StepFilesRestoreStarted(StepFilesRestoreStarted),
    StepFilesRestored(StepFilesRestored),
    StepEffectReviewed(StepEffectReviewed),
    AgentSessionOpened(AgentSessionOpened),
    AgentTurnStarted(AgentTurnStarted),
    AgentUpdate(AgentUpdate),
    AgentFileObserved(AgentFileObserved),
    AgentSessionControlled(AgentSessionControlled),
    AgentMemoryMarked(AgentMemoryMarked),
    AgentPeerDelivered(AgentPeerDelivered),
    AgentPermission(AgentPermission),
    AgentFsAuthorized(AgentFsAuthorized),
    AgentFsCompleted(AgentFsCompleted),
    AgentTurnCompleted(AgentTurnCompleted),
    AgentSessionClosed(AgentSessionClosed),
    HookRan(HookRanPayload),
    ArtifactRecorded(ArtifactRecorded),
    ArtifactRejected(ArtifactRejected),
    PlanSignalsRejected(PlanSignalsRejected),
    DecisionResolved(DecisionResolved),
    LoopIteration(LoopIteration),
    ChildSpawned(ChildSpawned),
    ChildFinished(ChildFinished),
    BranchSkipped(BranchSkipped),
    HumanRequested(HumanRequested),
    ContinuationRecorded(ContinuationRecorded),
    RevisionRecorded(RevisionRecorded),
    HumanAnswered(HumanAnswered),
}

impl OrreryEventPayload {
    pub fn event_type(&self) -> OrreryEventType {
        match self {
            Self::RunCreated(_) => OrreryEventType::RunCreated,
            Self::RunStarted(_) => OrreryEventType::RunStarted,
            Self::RunPaused(_) => OrreryEventType::RunPaused,
            Self::RunResumed(_) => OrreryEventType::RunResumed,
            Self::RunCompleted(_) => OrreryEventType::RunCompleted,
            Self::RunFailed(_) => OrreryEventType::RunFailed,
            Self::RunCancelled(_) => OrreryEventType::RunCancelled,
            Self::VarsSet(_) => OrreryEventType::VarsSet,
            Self::StepScheduled(_) => OrreryEventType::StepScheduled,
            Self::StepStarted(_) => OrreryEventType::StepStarted,
            Self::StepInputs(_) => OrreryEventType::StepInputs,
            Self::StepWaiting(_) => OrreryEventType::StepWaiting,
            Self::StepCompleted(_) => OrreryEventType::StepCompleted,
            Self::StepFailed(_) => OrreryEventType::StepFailed,
            Self::StepCancelled(_) => OrreryEventType::StepCancelled,
            Self::StepSkipped(_) => OrreryEventType::StepSkipped,
            Self::StepFilesRestoreStarted(_) => OrreryEventType::StepFilesRestoreStarted,
            Self::StepFilesRestored(_) => OrreryEventType::StepFilesRestored,
            Self::StepEffectReviewed(_) => OrreryEventType::StepEffectReviewed,
            Self::AgentSessionOpened(_) => OrreryEventType::AgentSessionOpened,
            Self::AgentTurnStarted(_) => OrreryEventType::AgentTurnStarted,
            Self::AgentUpdate(_) => OrreryEventType::AgentUpdate,
            Self::AgentFileObserved(_) => OrreryEventType::AgentFileObserved,
            Self::AgentSessionControlled(_) => OrreryEventType::AgentSessionControlled,
            Self::AgentMemoryMarked(_) => OrreryEventType::AgentMemoryMarked,
            Self::AgentPeerDelivered(_) => OrreryEventType::AgentPeerDelivered,
            Self::AgentPermission(_) => OrreryEventType::AgentPermission,
            Self::AgentFsAuthorized(_) => OrreryEventType::AgentFsAuthorized,
            Self::AgentFsCompleted(_) => OrreryEventType::AgentFsCompleted,
            Self::AgentTurnCompleted(_) => OrreryEventType::AgentTurnCompleted,
            Self::AgentSessionClosed(_) => OrreryEventType::AgentSessionClosed,
            Self::HookRan(_) => OrreryEventType::HookRan,
            Self::ArtifactRecorded(_) => OrreryEventType::ArtifactRecorded,
            Self::ArtifactRejected(_) => OrreryEventType::ArtifactRejected,
            Self::PlanSignalsRejected(_) => OrreryEventType::PlanSignalsRejected,
            Self::DecisionResolved(_) => OrreryEventType::DecisionResolved,
            Self::LoopIteration(_) => OrreryEventType::LoopIteration,
            Self::ChildSpawned(_) => OrreryEventType::ChildSpawned,
            Self::ChildFinished(_) => OrreryEventType::ChildFinished,
            Self::BranchSkipped(_) => OrreryEventType::BranchSkipped,
            Self::HumanRequested(_) => OrreryEventType::HumanRequested,
            Self::ContinuationRecorded(_) => OrreryEventType::ContinuationRecorded,
            Self::RevisionRecorded(_) => OrreryEventType::RevisionRecorded,
            Self::HumanAnswered(_) => OrreryEventType::HumanAnswered,
        }
    }

    /// The payload of an event of this type.
    pub fn read(event_type: OrreryEventType, value: Value) -> Result<Self, serde_json::Error> {
        match event_type {
            OrreryEventType::RunCreated => types::read(value).map(Self::RunCreated),
            OrreryEventType::RunStarted => types::read(value).map(Self::RunStarted),
            OrreryEventType::RunPaused => types::read(value).map(Self::RunPaused),
            OrreryEventType::RunResumed => types::read(value).map(Self::RunResumed),
            OrreryEventType::RunCompleted => types::read(value).map(Self::RunCompleted),
            OrreryEventType::RunFailed => types::read(value).map(Self::RunFailed),
            OrreryEventType::RunCancelled => types::read(value).map(Self::RunCancelled),
            OrreryEventType::VarsSet => types::read(value).map(Self::VarsSet),
            OrreryEventType::StepScheduled => types::read(value).map(Self::StepScheduled),
            OrreryEventType::StepStarted => types::read(value).map(Self::StepStarted),
            OrreryEventType::StepInputs => types::read(value).map(Self::StepInputs),
            OrreryEventType::StepWaiting => types::read(value).map(Self::StepWaiting),
            OrreryEventType::StepCompleted => types::read(value).map(Self::StepCompleted),
            OrreryEventType::StepFailed => types::read(value).map(Self::StepFailed),
            OrreryEventType::StepCancelled => types::read(value).map(Self::StepCancelled),
            OrreryEventType::StepSkipped => types::read(value).map(Self::StepSkipped),
            OrreryEventType::StepFilesRestoreStarted => types::read(value).map(Self::StepFilesRestoreStarted),
            OrreryEventType::StepFilesRestored => types::read(value).map(Self::StepFilesRestored),
            OrreryEventType::StepEffectReviewed => types::read(value).map(Self::StepEffectReviewed),
            OrreryEventType::AgentSessionOpened => types::read(value).map(Self::AgentSessionOpened),
            OrreryEventType::AgentTurnStarted => types::read(value).map(Self::AgentTurnStarted),
            OrreryEventType::AgentUpdate => types::read(value).map(Self::AgentUpdate),
            OrreryEventType::AgentFileObserved => types::read(value).map(Self::AgentFileObserved),
            OrreryEventType::AgentSessionControlled => types::read(value).map(Self::AgentSessionControlled),
            OrreryEventType::AgentMemoryMarked => types::read(value).map(Self::AgentMemoryMarked),
            OrreryEventType::AgentPeerDelivered => types::read(value).map(Self::AgentPeerDelivered),
            OrreryEventType::AgentPermission => types::read(value).map(Self::AgentPermission),
            OrreryEventType::AgentFsAuthorized => types::read(value).map(Self::AgentFsAuthorized),
            OrreryEventType::AgentFsCompleted => types::read(value).map(Self::AgentFsCompleted),
            OrreryEventType::AgentTurnCompleted => types::read(value).map(Self::AgentTurnCompleted),
            OrreryEventType::AgentSessionClosed => types::read(value).map(Self::AgentSessionClosed),
            OrreryEventType::HookRan => types::read(value).map(Self::HookRan),
            OrreryEventType::ArtifactRecorded => types::read(value).map(Self::ArtifactRecorded),
            OrreryEventType::ArtifactRejected => types::read(value).map(Self::ArtifactRejected),
            OrreryEventType::PlanSignalsRejected => types::read(value).map(Self::PlanSignalsRejected),
            OrreryEventType::DecisionResolved => types::read(value).map(Self::DecisionResolved),
            OrreryEventType::LoopIteration => types::read(value).map(Self::LoopIteration),
            OrreryEventType::ChildSpawned => types::read(value).map(Self::ChildSpawned),
            OrreryEventType::ChildFinished => types::read(value).map(Self::ChildFinished),
            OrreryEventType::BranchSkipped => types::read(value).map(Self::BranchSkipped),
            OrreryEventType::HumanRequested => types::read(value).map(Self::HumanRequested),
            OrreryEventType::ContinuationRecorded => types::read(value).map(Self::ContinuationRecorded),
            OrreryEventType::RevisionRecorded => types::read(value).map(Self::RevisionRecorded),
            OrreryEventType::HumanAnswered => types::read(value).map(Self::HumanAnswered),
        }
    }
}

impl From<RunCreated> for OrreryEventPayload {
    fn from(value: RunCreated) -> Self {
        Self::RunCreated(value)
    }
}

impl From<RunStarted> for OrreryEventPayload {
    fn from(value: RunStarted) -> Self {
        Self::RunStarted(value)
    }
}

impl From<RunPaused> for OrreryEventPayload {
    fn from(value: RunPaused) -> Self {
        Self::RunPaused(value)
    }
}

impl From<RunResumed> for OrreryEventPayload {
    fn from(value: RunResumed) -> Self {
        Self::RunResumed(value)
    }
}

impl From<RunCompleted> for OrreryEventPayload {
    fn from(value: RunCompleted) -> Self {
        Self::RunCompleted(value)
    }
}

impl From<RunFailed> for OrreryEventPayload {
    fn from(value: RunFailed) -> Self {
        Self::RunFailed(value)
    }
}

impl From<RunCancelled> for OrreryEventPayload {
    fn from(value: RunCancelled) -> Self {
        Self::RunCancelled(value)
    }
}

impl From<VarsSet> for OrreryEventPayload {
    fn from(value: VarsSet) -> Self {
        Self::VarsSet(value)
    }
}

impl From<StepScheduled> for OrreryEventPayload {
    fn from(value: StepScheduled) -> Self {
        Self::StepScheduled(value)
    }
}

impl From<StepStarted> for OrreryEventPayload {
    fn from(value: StepStarted) -> Self {
        Self::StepStarted(value)
    }
}

impl From<StepInputs> for OrreryEventPayload {
    fn from(value: StepInputs) -> Self {
        Self::StepInputs(value)
    }
}

impl From<StepWaiting> for OrreryEventPayload {
    fn from(value: StepWaiting) -> Self {
        Self::StepWaiting(value)
    }
}

impl From<StepCompleted> for OrreryEventPayload {
    fn from(value: StepCompleted) -> Self {
        Self::StepCompleted(value)
    }
}

impl From<StepFailed> for OrreryEventPayload {
    fn from(value: StepFailed) -> Self {
        Self::StepFailed(value)
    }
}

impl From<StepCancelled> for OrreryEventPayload {
    fn from(value: StepCancelled) -> Self {
        Self::StepCancelled(value)
    }
}

impl From<StepSkipped> for OrreryEventPayload {
    fn from(value: StepSkipped) -> Self {
        Self::StepSkipped(value)
    }
}

impl From<StepFilesRestoreStarted> for OrreryEventPayload {
    fn from(value: StepFilesRestoreStarted) -> Self {
        Self::StepFilesRestoreStarted(value)
    }
}

impl From<StepFilesRestored> for OrreryEventPayload {
    fn from(value: StepFilesRestored) -> Self {
        Self::StepFilesRestored(value)
    }
}

impl From<StepEffectReviewed> for OrreryEventPayload {
    fn from(value: StepEffectReviewed) -> Self {
        Self::StepEffectReviewed(value)
    }
}

impl From<AgentSessionOpened> for OrreryEventPayload {
    fn from(value: AgentSessionOpened) -> Self {
        Self::AgentSessionOpened(value)
    }
}

impl From<AgentTurnStarted> for OrreryEventPayload {
    fn from(value: AgentTurnStarted) -> Self {
        Self::AgentTurnStarted(value)
    }
}

impl From<AgentUpdate> for OrreryEventPayload {
    fn from(value: AgentUpdate) -> Self {
        Self::AgentUpdate(value)
    }
}

impl From<AgentFileObserved> for OrreryEventPayload {
    fn from(value: AgentFileObserved) -> Self {
        Self::AgentFileObserved(value)
    }
}

impl From<AgentSessionControlled> for OrreryEventPayload {
    fn from(value: AgentSessionControlled) -> Self {
        Self::AgentSessionControlled(value)
    }
}

impl From<AgentMemoryMarked> for OrreryEventPayload {
    fn from(value: AgentMemoryMarked) -> Self {
        Self::AgentMemoryMarked(value)
    }
}

impl From<AgentPeerDelivered> for OrreryEventPayload {
    fn from(value: AgentPeerDelivered) -> Self {
        Self::AgentPeerDelivered(value)
    }
}

impl From<AgentPermission> for OrreryEventPayload {
    fn from(value: AgentPermission) -> Self {
        Self::AgentPermission(value)
    }
}

impl From<AgentFsAuthorized> for OrreryEventPayload {
    fn from(value: AgentFsAuthorized) -> Self {
        Self::AgentFsAuthorized(value)
    }
}

impl From<AgentFsCompleted> for OrreryEventPayload {
    fn from(value: AgentFsCompleted) -> Self {
        Self::AgentFsCompleted(value)
    }
}

impl From<AgentTurnCompleted> for OrreryEventPayload {
    fn from(value: AgentTurnCompleted) -> Self {
        Self::AgentTurnCompleted(value)
    }
}

impl From<AgentSessionClosed> for OrreryEventPayload {
    fn from(value: AgentSessionClosed) -> Self {
        Self::AgentSessionClosed(value)
    }
}

impl From<HookRanPayload> for OrreryEventPayload {
    fn from(value: HookRanPayload) -> Self {
        Self::HookRan(value)
    }
}

impl From<ArtifactRecorded> for OrreryEventPayload {
    fn from(value: ArtifactRecorded) -> Self {
        Self::ArtifactRecorded(value)
    }
}

impl From<ArtifactRejected> for OrreryEventPayload {
    fn from(value: ArtifactRejected) -> Self {
        Self::ArtifactRejected(value)
    }
}

impl From<PlanSignalsRejected> for OrreryEventPayload {
    fn from(value: PlanSignalsRejected) -> Self {
        Self::PlanSignalsRejected(value)
    }
}

impl From<DecisionResolved> for OrreryEventPayload {
    fn from(value: DecisionResolved) -> Self {
        Self::DecisionResolved(value)
    }
}

impl From<LoopIteration> for OrreryEventPayload {
    fn from(value: LoopIteration) -> Self {
        Self::LoopIteration(value)
    }
}

impl From<ChildSpawned> for OrreryEventPayload {
    fn from(value: ChildSpawned) -> Self {
        Self::ChildSpawned(value)
    }
}

impl From<ChildFinished> for OrreryEventPayload {
    fn from(value: ChildFinished) -> Self {
        Self::ChildFinished(value)
    }
}

impl From<BranchSkipped> for OrreryEventPayload {
    fn from(value: BranchSkipped) -> Self {
        Self::BranchSkipped(value)
    }
}

impl From<HumanRequested> for OrreryEventPayload {
    fn from(value: HumanRequested) -> Self {
        Self::HumanRequested(value)
    }
}

impl From<ContinuationRecorded> for OrreryEventPayload {
    fn from(value: ContinuationRecorded) -> Self {
        Self::ContinuationRecorded(value)
    }
}

impl From<RevisionRecorded> for OrreryEventPayload {
    fn from(value: RevisionRecorded) -> Self {
        Self::RevisionRecorded(value)
    }
}

impl From<HumanAnswered> for OrreryEventPayload {
    fn from(value: HumanAnswered) -> Self {
        Self::HumanAnswered(value)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OrreryEvent {
    pub id: String,
    /// Per-run monotonic sequence number, assigned by the event store.
    pub seq: i64,
    pub run_id: String,
    pub at: String,
    pub payload: OrreryEventPayload,
    /// Opaque reference to a private authoritative payload; never a public retrieval capability.
    pub execution_payload_ref: Option<String>,
    pub journal: Option<EventJournalCorrelation>,
}

impl Serialize for OrreryEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", self.payload.event_type().as_str())?;
        map.serialize_entry("payload", &self.payload)?;
        if let Some(value) = &self.execution_payload_ref {
            map.serialize_entry("executionPayloadRef", value)?;
        }
        if let Some(value) = &self.journal {
            map.serialize_entry("journal", value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for OrreryEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut parts = types::Parts::new("OrreryEvent", deserializer)?;
        Ok(Self {
            id: parts.required("id")?,
            seq: parts.required("seq")?,
            run_id: parts.required("runId")?,
            at: parts.required("at")?,
            payload: OrreryEventPayload::read(parts.required("type")?, parts.value("payload"))
                .map_err(serde::de::Error::custom)?,
            execution_payload_ref: parts.optional("executionPayloadRef")?,
            journal: parts.optional("journal")?,
        })
    }
}

impl OrreryEvent {
    pub fn event_type(&self) -> OrreryEventType {
        self.payload.event_type()
    }
}

/// A [`OrreryEvent`] before the store gives it `id`, `seq` and `at`.
#[derive(Clone, Debug, PartialEq)]
pub struct OrreryEventInput {
    pub run_id: String,
    pub payload: OrreryEventPayload,
    /// Opaque reference to a private authoritative payload; never a public retrieval capability.
    pub execution_payload_ref: Option<String>,
    pub journal: Option<EventJournalCorrelation>,
}

impl Serialize for OrreryEventInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("type", self.payload.event_type().as_str())?;
        map.serialize_entry("payload", &self.payload)?;
        if let Some(value) = &self.execution_payload_ref {
            map.serialize_entry("executionPayloadRef", value)?;
        }
        if let Some(value) = &self.journal {
            map.serialize_entry("journal", value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for OrreryEventInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut parts = types::Parts::new("OrreryEventInput", deserializer)?;
        Ok(Self {
            run_id: parts.required("runId")?,
            payload: OrreryEventPayload::read(parts.required("type")?, parts.value("payload"))
                .map_err(serde::de::Error::custom)?,
            execution_payload_ref: parts.optional("executionPayloadRef")?,
            journal: parts.optional("journal")?,
        })
    }
}

impl OrreryEventInput {
    pub fn event_type(&self) -> OrreryEventType {
        self.payload.event_type()
    }
}

impl OrreryEventInput {
    pub fn into_event(self, id: impl Into<String>, seq: i64, at: impl Into<String>) -> OrreryEvent {
        OrreryEvent {
            id: id.into(),
            seq,
            at: at.into(),
            run_id: self.run_id,
            payload: self.payload,
            execution_payload_ref: self.execution_payload_ref,
            journal: self.journal,
        }
    }
}

impl OrreryEventInput {
    pub fn new(run_id: impl Into<String>, payload: impl Into<OrreryEventPayload>) -> Self {
        Self {
            run_id: run_id.into(),
            payload: payload.into(),
            execution_payload_ref: None,
            journal: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum EventJournalCorrelationKind {
        Continuation = "continuation",
        Revision = "revision",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUpdateSummaryPlanEntries {
    pub content: String,
    pub status: String,
    pub priority: String,
}

/// A `usage_update`'s cost (#1402): what the agent says its session has spent so far, an
/// estimate. Absent on other updates, from an agent that reports none, and on logs written
/// before v0.9.0.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentUpdateSummaryCost {
    pub amount: f64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCreated {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<MutationActor>,
    pub workflow_id: String,
    pub workflow_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Server-owned recovery correlation, authenticated in the private creation payload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_admission_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct_admission_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_step_run_id: Option<String>,
    pub workspace: Workspace,
    pub vars: IndexMap<String, Value>,
    /// Selection overrides (#186). Absent in logs written before v0.6.0: no overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrides: Option<RunOverrides>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<RunProvenance>,
    /// The definition the run started on is in the workflow-version store under
    /// `(workflowId's root, workflowVersion)` (#179), so a resume runs that and never the file
    /// on disk. Absent on runs that predate versioning, which run on whatever file is current.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workflow_stored: bool,
    /// Exact launch values require the private execution store; missing records fail closed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub execution_inputs_stored: bool,
    /// A checkpoint attempt (#357): the source, and the steps, artifacts and vars it reuses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<RunCheckpoint>,
    /// A delegated run's parent workspace, run and step (#883, `runs.admit` `origin`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunOrigin>,
    /// The coordinator thread and action the run was admitted through (#1893, `runs.admit` and the
    /// operator commands' `coordinator`). A record, never authority.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<RunCoordinator>,
    /// The parent's collaboration group a delegated run joins (#376, `runs.admit` `collaboration`,
    /// experimental `peer-collaboration`): what the delegation bridge on this daemon serves the run
    /// for. A record, never a grant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<RunCollaboration>,
    /// A dry run (#183): every event of this run is simulated. Children of a dry run carry it too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<DryRun>,
    /// An eval trial (#2465): which one this run is. Children of a trial carry it too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval_trial: Option<EvalTrial>,
    /// A one-off workflow's root run (#2444). Set only by the start path of its approved action.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub one_off: Option<RunOneOff>,
    /// The most agent turns this run and the runs below it may take (#2443). Root runs only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_limit: Option<RunTurnLimit>,
}

impl RunCreated {
    /// The fields without a default. The others have theirs.
    pub fn new(
        workflow_id: String,
        workflow_version: String,
        workspace: Workspace,
        vars: IndexMap<String, Value>,
    ) -> Self {
        Self {
            actor: None,
            workflow_id,
            workflow_version,
            request_id: None,
            request_admission_id: None,
            direct_admission_id: None,
            work_item_id: None,
            parent_run_id: None,
            parent_step_run_id: None,
            workspace,
            vars,
            overrides: None,
            provenance: None,
            workflow_stored: false,
            execution_inputs_stored: false,
            checkpoint: None,
            origin: None,
            coordinator: None,
            collaboration: None,
            dry_run: None,
            eval_trial: None,
            one_off: None,
            turn_limit: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStarted {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunPaused {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunResumed {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCompleted {
    pub outcome: RunOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl RunCompleted {
    /// The fields without a default. The others have theirs.
    pub fn new(outcome: RunOutcome) -> Self {
        Self { outcome, message: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunFailed {
    pub error: ErrorInfo,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCancelled {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<MutationActor>,
    /// The retry journal operation of the keyed `operator.cancel` whose cancellation this event
    /// records (#474), written with the event under the run's lease. A retry of that command
    /// after a lost receipt finds its own cancellation by it instead of cancelling again.
    /// Absent on every other cancellation; an older reader ignores it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VarsSet {
    pub vars: IndexMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepScheduled {
    pub step_run_id: String,
    pub node_id: String,
    pub node_type: String,
    pub attempt: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration: Option<i64>,
    /// Edge that led here (for tracing).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_edge: Option<StepScheduledViaEdge>,
}

impl StepScheduled {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, node_id: String, node_type: String, attempt: i64) -> Self {
        Self {
            step_run_id,
            node_id,
            node_type,
            attempt,
            iteration: None,
            via_edge: None,
        }
    }
}

/// Edge that led here (for tracing).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepScheduledViaEdge {
    pub from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl StepScheduledViaEdge {
    /// The fields without a default. The others have theirs.
    pub fn new(from: String) -> Self {
        Self { from, label: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepStarted {
    pub step_run_id: String,
    pub input_artifact_ids: Vec<String>,
}

impl StepStarted {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String) -> Self {
        Self {
            step_run_id,
            input_artifact_ids: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepInputs {
    pub step_run_id: String,
    pub artifact_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepWaiting {
    pub step_run_id: String,
    pub on: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl StepWaiting {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, on: String) -> Self {
        Self {
            step_run_id,
            on,
            detail: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepCompleted {
    pub step_run_id: String,
    pub result: StepResult,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepFailed {
    pub step_run_id: String,
    pub error: ErrorInfo,
    pub will_retry: bool,
    /// The executor stated this attempt did nothing outside Orrery (#357); see `StepRun.noEffect`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<StepFailedEffect>,
}

impl StepFailed {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, error: ErrorInfo, will_retry: bool) -> Self {
        Self {
            step_run_id,
            error,
            will_retry,
            effect: None,
        }
    }
}

orrery_schema::string_enum! {
    /// The executor stated this attempt did nothing outside Orrery (#357); see `StepRun.noEffect`.
    pub enum StepFailedEffect {
        None = "none",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepCancelled {
    pub step_run_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepSkipped {
    pub step_run_id: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepFilesRestoreStarted {
    pub step_run_id: String,
    pub checkpoint: FileCheckpoint,
    pub files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<MutationActor>,
}

impl StepFilesRestoreStarted {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, checkpoint: FileCheckpoint, files: Vec<String>) -> Self {
        Self {
            step_run_id,
            checkpoint,
            files,
            actor: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepFilesRestored {
    pub outcome: StepFilesRestoredOutcome,
    pub checkpoint: FileCheckpoint,
    pub files: Vec<FileRestoreFile>,
    /// Files Claude Code reported it left alone because a link or other non-regular file stood there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_links: Option<i64>,
    /// The step's calls of other tools (a shell command, an MCP tool): no checkpoint holds their changes.
    pub not_restored: Vec<NotRestoredCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub step_run_id: String,
}

impl StepFilesRestored {
    /// The fields without a default. The others have theirs.
    pub fn new(outcome: StepFilesRestoredOutcome, checkpoint: FileCheckpoint, step_run_id: String) -> Self {
        Self {
            outcome,
            checkpoint,
            files: Vec::new(),
            skipped_links: None,
            not_restored: Vec::new(),
            reason: None,
            step_run_id,
        }
    }
}

orrery_schema::string_enum! {
    pub enum StepFilesRestoredOutcome {
        Restored = "restored",
        Partial = "partial",
        Uncertain = "uncertain",
        Failed = "failed",
        Withdrawn = "withdrawn",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepEffectReviewed {
    pub step_run_id: String,
    pub decision: EffectReviewDecision,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<MutationActor>,
}

impl StepEffectReviewed {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, decision: EffectReviewDecision) -> Self {
        Self {
            step_run_id,
            decision,
            note: None,
            actor: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionOpened {
    /// Conversation context only; loading never restores a pending tool approval.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continuity: Option<AgentSessionOpenedContinuity>,
    pub step_run_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub host_id: String,
    pub cwd: String,
    /// The model the session runs on (#187): the run's selection as applied, or the agent's own
    /// current model when the run selected none. Absent when neither is known, and on logs
    /// written before v0.6.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// What Orrery did about the agent's own memory (#1399): present only for a session opened
    /// with project memory on (experimental flag `project-memory`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_memory: Option<AgentOwnMemoryRecord>,
    /// The agent's own id for this conversation (#1140), which a later fork of it names: only
    /// for a session that can be forked (`driver: claude-agent-sdk`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,
    /// What this session branched (#1140): the step whose session it forked, that session, and
    /// the transcript entry it kept history up to (absent: the source's whole history). `empty`:
    /// the source step began with no history, so this session started fresh in its own workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork: Option<AgentSessionOpenedFork>,
}

impl AgentSessionOpened {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, session_id: String, agent_id: String, host_id: String, cwd: String) -> Self {
        Self {
            continuity: None,
            step_run_id,
            session_id,
            agent_id,
            host_id,
            cwd,
            model: None,
            own_memory: None,
            acp_session_id: None,
            fork: None,
        }
    }
}

/// Conversation context only; loading never restores a pending tool approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionOpenedContinuity {
    pub mode: AgentSessionOpenedContinuityMode,
    pub reason: AgentSessionOpenedContinuityReason,
}

orrery_schema::string_enum! {
    pub enum AgentSessionOpenedContinuityMode {
        Fresh = "fresh",
        Loaded = "loaded",
    }
}

orrery_schema::string_enum! {
    pub enum AgentSessionOpenedContinuityReason {
        New = "new",
        LoadSupported = "load-supported",
        LoadUnsupported = "load-unsupported",
        LoadFailed = "load-failed",
    }
}

/// What this session branched (#1140): the step whose session it forked, that session, and
/// the transcript entry it kept history up to (absent: the source's whole history). `empty`:
/// the source step began with no history, so this session started fresh in its own workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionOpenedFork {
    pub from_step_run_id: String,
    pub from_session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Which end of that step the fork kept history up to, as the workflow asked (#1140).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point: Option<AgentSessionOpenedForkPoint>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub empty: bool,
}

impl AgentSessionOpenedFork {
    /// The fields without a default. The others have theirs.
    pub fn new(from_step_run_id: String, from_session_id: String) -> Self {
        Self {
            from_step_run_id,
            from_session_id,
            at: None,
            point: None,
            empty: false,
        }
    }
}

orrery_schema::string_enum! {
    /// Which end of that step the fork kept history up to, as the workflow asked (#1140).
    pub enum AgentSessionOpenedForkPoint {
        Start = "start",
        End = "end",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTurnStarted {
    pub step_run_id: String,
    pub session_id: String,
    pub prompt_hash: String,
    pub prompt_preview: String,
    pub follow_up: i64,
    /// Where a fork of the session taken before this turn would branch (#1140): the last entry of
    /// its transcript, or `null` when it had none yet. Only for a session that can be forked.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub fork_point: Option<Option<String>>,
    /// Claude Code's file checkpoint this turn's message names (#1139): sent only to a session
    /// that keeps them (`claudeCode.fileCheckpoints: on`), and recorded before the prompt is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_checkpoint: Option<FileCheckpoint>,
    /// What project memory gave this turn (#1396): the entries' ids and revisions and the
    /// brief's hash, never its text. Present only for a turn with project memory on (incubating
    /// flag `project-memory`) and a brief to give.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<AgentTurnStartedMemory>,
    /// Context `prompt.pre` gates appended to this turn's prompt (#1940, protocol 2.131; incubating
    /// flag `hooks`): one entry per labelled block, in the order appended, naming the gate (a
    /// hook's or a plugin gate's id) and the block's size in UTF-8 bytes, label included. Ids and
    /// counts only, never the text; the bytes are part of the prompt this turn sent (its
    /// `promptHash` covers them). Absent when no gate added any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook_context: Option<Vec<AgentTurnStartedHookContext>>,
}

impl AgentTurnStarted {
    /// The fields without a default. The others have theirs.
    pub fn new(
        step_run_id: String,
        session_id: String,
        prompt_hash: String,
        prompt_preview: String,
        follow_up: i64,
    ) -> Self {
        Self {
            step_run_id,
            session_id,
            prompt_hash,
            prompt_preview,
            follow_up,
            fork_point: None,
            file_checkpoint: None,
            memory: None,
            hook_context: None,
        }
    }
}

/// What project memory gave this turn (#1396): the entries' ids and revisions and the
/// brief's hash, never its text. Present only for a turn with project memory on (incubating
/// flag `project-memory`) and a brief to give.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTurnStartedMemory {
    pub entries: Vec<AgentTurnStartedMemoryEntries>,
    pub hash: String,
    /// The brief's size in UTF-8 bytes (#1400); absent on turns recorded before it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<i64>,
}

impl AgentTurnStartedMemory {
    /// The fields without a default. The others have theirs.
    pub fn new(entries: Vec<AgentTurnStartedMemoryEntries>, hash: String) -> Self {
        Self {
            entries,
            hash,
            bytes: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTurnStartedMemoryEntries {
    pub id: String,
    pub revision: String,
}

/// Context `prompt.pre` gates appended to this turn's prompt (#1940, protocol 2.131; incubating
/// flag `hooks`): one entry per labelled block, in the order appended, naming the gate (a
/// hook's or a plugin gate's id) and the block's size in UTF-8 bytes, label included. Ids and
/// counts only, never the text; the bytes are part of the prompt this turn sent (its
/// `promptHash` covers them). Absent when no gate added any.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTurnStartedHookContext {
    pub gate: String,
    pub bytes: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUpdate {
    pub step_run_id: String,
    pub session_id: String,
    pub update: AgentUpdateSummary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFileObserved {
    pub step_run_id: String,
    pub session_id: String,
    pub tool_call_id: String,
    pub phase: AgentFileObservedPhase,
    pub path: String,
    pub digest: String,
}

orrery_schema::string_enum! {
    pub enum AgentFileObservedPhase {
        Before = "before",
        After = "after",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionControlled {
    pub step_run_id: String,
    pub session_id: String,
    pub control: AgentSessionControlledControl,
    pub record: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<RunActor>,
    /// The route the control came by, when not a client's own `runs.controlSession` (#1887):
    /// `operator` (`operator.controlSession`) or `coordinator` (that method, called for the
    /// coordinator on its approver's authority). `actor` is then the approver. Never the words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<AgentSessionControlledRoute>,
    /// A person's words the step's live delivery held for its next prompt (#1888, protocol 2.162;
    /// incubating flag `coordinator`): `held` on the steer that queued them, then at most one later
    /// event for the same `actor` saying how they came out: `sent` (the prompt that carried them
    /// was answered), `unconfirmed` (that prompt was interrupted after it may have reached the
    /// agent), or `dropped` (no prompt sent them before the step let go of its session; nothing
    /// carries into another step). Absent on every other control, and on a steer the route took
    /// or held itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guidance: Option<AgentSessionControlledGuidance>,
}

impl AgentSessionControlled {
    /// The fields without a default. The others have theirs.
    pub fn new(
        step_run_id: String,
        session_id: String,
        control: AgentSessionControlledControl,
        record: String,
    ) -> Self {
        Self {
            step_run_id,
            session_id,
            control,
            record,
            actor: None,
            route: None,
            guidance: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentSessionControlledControl {
        Model = "model",
        PermissionMode = "permission-mode",
        StopTask = "stop-task",
        McpReconnect = "mcp-reconnect",
        McpEnabled = "mcp-enabled",
        Effort = "effort",
        Steer = "steer",
    }
}

orrery_schema::string_enum! {
    /// The route the control came by, when not a client's own `runs.controlSession` (#1887):
    /// `operator` (`operator.controlSession`) or `coordinator` (that method, called for the
    /// coordinator on its approver's authority). `actor` is then the approver. Never the words.
    pub enum AgentSessionControlledRoute {
        Operator = "operator",
        Coordinator = "coordinator",
    }
}

orrery_schema::string_enum! {
    /// A person's words the step's live delivery held for its next prompt (#1888, protocol 2.162;
    /// incubating flag `coordinator`): `held` on the steer that queued them, then at most one later
    /// event for the same `actor` saying how they came out: `sent` (the prompt that carried them
    /// was answered), `unconfirmed` (that prompt was interrupted after it may have reached the
    /// agent), or `dropped` (no prompt sent them before the step let go of its session; nothing
    /// carries into another step). Absent on every other control, and on a steer the route took
    /// or held itself.
    pub enum AgentSessionControlledGuidance {
        Held = "held",
        Sent = "sent",
        Unconfirmed = "unconfirmed",
        Dropped = "dropped",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMemoryMarked {
    pub step_run_id: String,
    pub session_id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

impl AgentMemoryMarked {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, session_id: String, label: String) -> Self {
        Self {
            step_run_id,
            session_id,
            label,
            line: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPeerDelivered {
    pub step_run_id: String,
    pub session_id: String,
    pub participant_id: String,
    pub mode: AgentPeerDeliveredMode,
    pub message_ids: Vec<String>,
    /// How many were possibly repeats of an earlier handover.
    pub redeliveries: i64,
}

orrery_schema::string_enum! {
    pub enum AgentPeerDeliveredMode {
        Prompt = "prompt",
        InboxTurn = "inbox-turn",
        Steer = "steer",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermission {
    pub step_run_id: String,
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub title: String,
    pub decision: String,
    /// The role subagent that made the call (#1141), when one of the step's roles did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
    /// What decided it (#702): the basis, and for a rule its layer and its index in that
    /// layer. Absent on events written before this existed and where the policy was not
    /// consulted. It deliberately has no sidecar revision: a digest of the whole permission
    /// file in an ordinary event would reach every reader and export of the run log and could
    /// correlate a workspace's policy across runs (#702 review). Parsing drops one if a
    /// writer sends it, so the public log never keeps it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<AgentPermissionRule>,
    /// Explicit standing-rule Save acceptance; protected entry is never public or a callback answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scoped_approval_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<IndexMap<String, Value>>,
}

impl AgentPermission {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, session_id: String, title: String, decision: String) -> Self {
        Self {
            step_run_id,
            session_id,
            tool_call_id: None,
            title,
            decision,
            subagent: None,
            rule: None,
            scoped_approval_ref: None,
            entry: None,
        }
    }
}

/// What decided it (#702): the basis, and for a rule its layer and its index in that
/// layer. Absent on events written before this existed and where the policy was not
/// consulted. It deliberately has no sidecar revision: a digest of the whole permission
/// file in an ordinary event would reach every reader and export of the run log and could
/// correlate a workspace's policy across runs (#702 review). Parsing drops one if a
/// writer sends it, so the public log never keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPermissionRule {
    pub basis: AgentPermissionRuleBasis,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<AgentPermissionRuleLayer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capped: Option<bool>,
    /// What the judged lane said, when it looked (#702): never the rule's content digest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge: Option<AgentPermissionRuleJudge>,
    /// The hooks that made this decision stricter, and what each said (#1938, protocol 2.131;
    /// experimental flag `hooks`). Ids and the decision only, never a reason a hook wrote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<HookStricterEntry>>,
}

impl AgentPermissionRule {
    /// The fields without a default. The others have theirs.
    pub fn new(basis: AgentPermissionRuleBasis) -> Self {
        Self {
            basis,
            layer: None,
            index: None,
            file: None,
            capped: None,
            judge: None,
            hooks: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentPermissionRuleBasis {
        Protected = "protected",
        Rule = "rule",
        Default = "default",
        CommandRestricted = "command-restricted",
        UnverifiedIdentity = "unverified-identity",
        Judged = "judged",
    }
}

orrery_schema::string_enum! {
    pub enum AgentPermissionRuleLayer {
        Config = "config",
        Sidecar = "sidecar",
        Default = "default",
    }
}

/// What the judged lane said, when it looked (#702): never the rule's content digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionRuleJudge {
    pub verdict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge_config_ref: Option<String>,
    /// The experimental class asked about (#701): absent for a read or search.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<AgentPermissionRuleJudgeKind>,
    /// A command verdict: a recommendation shown to the person, never an allow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advisory: Option<bool>,
}

impl AgentPermissionRuleJudge {
    /// The fields without a default. The others have theirs.
    pub fn new(verdict: String) -> Self {
        Self {
            verdict,
            rule_id: None,
            reason_code: None,
            judge_config_ref: None,
            kind: None,
            advisory: None,
        }
    }
}

orrery_schema::string_enum! {
    /// The experimental class asked about (#701): absent for a read or search.
    pub enum AgentPermissionRuleJudgeKind {
        Edit = "edit",
        Mcp = "mcp",
        Command = "command",
        Network = "network",
        OutsidePath = "outsidePath",
        Plan = "plan",
        Elicitation = "elicitation",
        Prompt = "prompt",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFsAuthorized {
    pub step_run_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub operation_id: String,
    pub access: AgentFsAuthorizedAccess,
    pub display: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linked: bool,
    /// How the I/O is carried out: `bound` to the checked file or directory, `compatibility`
    /// (a new file the strict path cannot bind; best effort, outside the guarantee), or
    /// `unbound` (a remote host: SFTP path checks, or compared as written; best effort, never
    /// proof of containment, `ownedFsIoProvesTarget`).
    pub io: AgentFsAuthorizedIo,
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<AgentFsAuthorizedRule>,
}

impl AgentFsAuthorized {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        step_run_id: String,
        session_id: String,
        turn_id: String,
        operation_id: String,
        access: AgentFsAuthorizedAccess,
        display: String,
        io: AgentFsAuthorizedIo,
        decision: String,
    ) -> Self {
        Self {
            step_run_id,
            session_id,
            turn_id,
            operation_id,
            access,
            display,
            linked: false,
            io,
            decision,
            rule: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentFsAuthorizedAccess {
        Read = "read",
        Write = "write",
    }
}

orrery_schema::string_enum! {
    /// How the I/O is carried out: `bound` to the checked file or directory, `compatibility`
    /// (a new file the strict path cannot bind; best effort, outside the guarantee), or
    /// `unbound` (a remote host: SFTP path checks, or compared as written; best effort, never
    /// proof of containment, `ownedFsIoProvesTarget`).
    pub enum AgentFsAuthorizedIo {
        Bound = "bound",
        Compatibility = "compatibility",
        Unbound = "unbound",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFsAuthorizedRule {
    pub basis: AgentFsAuthorizedRuleBasis,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<AgentFsAuthorizedRuleLayer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capped: Option<bool>,
    /// A read a plain-language rule allowed (#701, decision `judged`): the judge's verdict and the rule by its
    /// id, as on `agent.permission`. Never the rule's revision (a content digest).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge: Option<AgentFsAuthorizedRuleJudge>,
}

impl AgentFsAuthorizedRule {
    /// The fields without a default. The others have theirs.
    pub fn new(basis: AgentFsAuthorizedRuleBasis) -> Self {
        Self {
            basis,
            layer: None,
            index: None,
            file: None,
            capped: None,
            judge: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentFsAuthorizedRuleBasis {
        Protected = "protected",
        Rule = "rule",
        Default = "default",
        CommandRestricted = "command-restricted",
        UnverifiedIdentity = "unverified-identity",
        Judged = "judged",
    }
}

orrery_schema::string_enum! {
    pub enum AgentFsAuthorizedRuleLayer {
        Config = "config",
        Sidecar = "sidecar",
        Default = "default",
    }
}

/// A read a plain-language rule allowed (#701, decision `judged`): the judge's verdict and the rule by its
/// id, as on `agent.permission`. Never the rule's revision (a content digest).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFsAuthorizedRuleJudge {
    pub verdict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge_config_ref: Option<String>,
}

impl AgentFsAuthorizedRuleJudge {
    /// The fields without a default. The others have theirs.
    pub fn new(verdict: String) -> Self {
        Self {
            verdict,
            rule_id: None,
            reason_code: None,
            judge_config_ref: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFsCompleted {
    pub step_run_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub operation_id: String,
    pub outcome: AgentFsCompletedOutcome,
}

orrery_schema::string_enum! {
    pub enum AgentFsCompletedOutcome {
        Completed = "completed",
        Failed = "failed",
        NotDispatched = "not-dispatched",
        EffectUnknown = "effect-unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTurnCompleted {
    pub step_run_id: String,
    pub session_id: String,
    pub stop_reason: String,
    pub duration_ms: f64,
    /// The transcript entry this turn ended at (#1140): only for a session that can be forked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork_point: Option<String>,
}

impl AgentTurnCompleted {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, session_id: String, stop_reason: String, duration_ms: f64) -> Self {
        Self {
            step_run_id,
            session_id,
            stop_reason,
            duration_ms,
            fork_point: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionClosed {
    pub step_run_id: String,
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
}

impl AgentSessionClosed {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, session_id: String) -> Self {
        Self {
            step_run_id,
            session_id,
            error: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactRecorded {
    pub step_run_id: String,
    pub artifact: Artifact,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactRejected {
    pub step_run_id: String,
    pub kind: String,
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanSignalsRejected {
    pub step_run_id: String,
    pub artifact_id: String,
    pub issues: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionResolved {
    pub step_run_id: String,
    pub choice: String,
    pub source: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub raw: Option<Value>,
}

impl DecisionResolved {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, choice: String, source: String) -> Self {
        Self {
            step_run_id,
            choice,
            source,
            raw: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopIteration {
    pub step_run_id: String,
    pub iteration: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_run_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub item: Option<Value>,
}

impl LoopIteration {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, iteration: i64) -> Self {
        Self {
            step_run_id,
            iteration,
            child_run_id: None,
            item: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildSpawned {
    pub step_run_id: String,
    pub child_run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed: Option<bool>,
}

impl ChildSpawned {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, child_run_id: String) -> Self {
        Self {
            step_run_id,
            child_run_id,
            branch: None,
            work_item_id: None,
            resumed: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildFinished {
    pub step_run_id: String,
    pub child_run_id: String,
    pub status: RunStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
}

impl ChildFinished {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, child_run_id: String, status: RunStatus) -> Self {
        Self {
            step_run_id,
            child_run_id,
            status,
            outcome: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSkipped {
    pub step_run_id: String,
    pub branch: String,
    pub reason: BranchSkipReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

impl BranchSkipped {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, branch: String, reason: BranchSkipReason) -> Self {
        Self {
            step_run_id,
            branch,
            reason,
            work_item_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanRequested {
    pub step_run_id: String,
    pub request_id: String,
    pub kind: HumanRequestedKind,
    pub question: String,
    /// `human.answered.answer` carries the chosen option's `id`. A log written before
    /// v0.4.0 holds bare strings here and `GateOptionSchema` reads each one as
    /// `{ id: s, label: s }`, so those answers still match - see `toGateOption`.
    pub options: Vec<GateOption>,
    /// The agent whose turn this ask is holding open, when one is (#248). A `permission`
    /// always has one; a workflow `decision` or `question` has none, and the absence is
    /// the answer rather than a gap.
    ///
    /// It is recorded here as well as derivable from `agent.session.opened` because the
    /// `input.opened` notification is a pure function of this one event: a push that had
    /// to scan a log to say whose turn is blocked would turn every append into a
    /// projection. Only what the moment of asking *knows* is stored - the agent's id and
    /// the host it was spawned on. A host's transport is configuration, so it is resolved
    /// from the registry on a read and never frozen into the log.
    ///
    /// An event written before this field existed simply has none; `inputs.list` answers
    /// for those logs from the session scan, which is why the read path does not use it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<HumanRequestedAgent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_decision: Option<HumanInputLiveIdentity>,
    pub context: IndexMap<String, Value>,
}

impl HumanRequested {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, request_id: String, kind: HumanRequestedKind, question: String) -> Self {
        Self {
            step_run_id,
            request_id,
            kind,
            question,
            options: Vec::new(),
            agent: None,
            live_decision: None,
            context: IndexMap::new(),
        }
    }
}

orrery_schema::string_enum! {
    pub enum HumanRequestedKind {
        Decision = "decision",
        Permission = "permission",
        Question = "question",
    }
}

/// The agent whose turn this ask is holding open, when one is (#248). A `permission`
/// always has one; a workflow `decision` or `question` has none, and the absence is
/// the answer rather than a gap.
///
/// It is recorded here as well as derivable from `agent.session.opened` because the
/// `input.opened` notification is a pure function of this one event: a push that had
/// to scan a log to say whose turn is blocked would turn every append into a
/// projection. Only what the moment of asking *knows* is stored - the agent's id and
/// the host it was spawned on. A host's transport is configuration, so it is resolved
/// from the registry on a read and never frozen into the log.
///
/// An event written before this field existed simply has none; `inputs.list` answers
/// for those logs from the session scan, which is why the read path does not use it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanRequestedAgent {
    pub id: String,
    pub host_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationRecorded {
    pub continuation_id: String,
    pub state: ContinuationRecordedState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<ContinuationRecordedDecision>,
    /// Versioned authoritative record is encrypted and omitted from public projections.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<IndexMap<String, Value>>,
}

impl ContinuationRecorded {
    /// The fields without a default. The others have theirs.
    pub fn new(continuation_id: String, state: ContinuationRecordedState) -> Self {
        Self {
            continuation_id,
            state,
            decision: None,
            entry: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum ContinuationRecordedState {
        Prepared = "prepared",
        Accepted = "accepted",
        Blocked = "blocked",
        Settled = "settled",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationRecordedDecision {
    pub request_id: String,
    pub step_run_id: String,
    pub answer: String,
    pub actor: MutationActor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionRecorded {
    pub destination_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<RevisionRecordedState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<RevisionRecordedDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<IndexMap<String, Value>>,
}

impl RevisionRecorded {
    /// The fields without a default. The others have theirs.
    pub fn new(destination_id: String) -> Self {
        Self {
            destination_id,
            revision_id: None,
            state: None,
            decision: None,
            entry: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum RevisionRecordedState {
        Pending = "pending",
        Delivered = "delivered",
        Rejected = "rejected",
        Superseded = "superseded",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionRecordedDecision {
    pub request_id: String,
    pub step_run_id: String,
    pub answer: String,
    pub actor: MutationActor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanAnswered {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<MutationActor>,
    pub step_run_id: String,
    pub request_id: String,
    pub answer: String,
    /// The free-text note the person wrote beside the answer (#238). The run does not
    /// branch on it - `answer` is the whole of the decision - but it is the record of
    /// *why* that decision was taken, and until now it reached the operator's log and not
    /// the run's, which made it something a client had to be told not to display.
    ///
    /// Absent on every answer recorded before this release, and on every answer given
    /// without one; a reader must not turn that into an empty string on screen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The retry journal operation of the keyed `operator.answer` that recorded this answer
    /// (#474). A retry of that command after a lost reply finds its own answer by it instead
    /// of answering again. Absent on every other answer; an older reader ignores it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
}

impl HumanAnswered {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String, request_id: String, answer: String) -> Self {
        Self {
            actor: None,
            step_run_id,
            request_id,
            answer,
            note: None,
            command_id: None,
        }
    }
}

/// `EventJournalCorrelationSchema`
pub static EVENT_JOURNAL_CORRELATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 781);
/// `MutationActorSchema`
pub static MUTATION_ACTOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 782);
/// `ToolCallBodySchema`
pub static TOOL_CALL_BODY_SCHEMA: Schema = Schema::at(&super::GRAPH, 783);
/// `TokenCount`
pub static TOKEN_COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 784);
/// `AgentTokensSchema`
pub static AGENT_TOKENS_SCHEMA: Schema = Schema::at(&super::GRAPH, 786);
/// `AgentUpdateSummarySchema`
pub static AGENT_UPDATE_SUMMARY_SCHEMA: Schema = Schema::at(&super::GRAPH, 798);
/// `OrreryEventSchema`
pub static ORRERY_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 991);
orrery_schema::parsed!(EventJournalCorrelation, EVENT_JOURNAL_CORRELATION_SCHEMA);
orrery_schema::parsed!(MutationActor, MUTATION_ACTOR_SCHEMA);
orrery_schema::parsed!(ToolCallBody, TOOL_CALL_BODY_SCHEMA);
orrery_schema::parsed!(AgentTokens, AGENT_TOKENS_SCHEMA);
orrery_schema::parsed!(AgentUpdateSummary, AGENT_UPDATE_SUMMARY_SCHEMA);
orrery_schema::parsed!(OrreryEvent, ORRERY_EVENT_SCHEMA);
