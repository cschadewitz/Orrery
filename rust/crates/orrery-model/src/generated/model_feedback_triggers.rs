//! Generated from packages/core/src/model/feedback-triggers.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// The version of every record in this module. A record with any other `v` is refused.
pub const FEEDBACK_RECORD_VERSION: i64 = 1;

/// Stable reason codes. Shown to operators, recorded on events, lanes, bindings and effects, and
/// matched by tests; never renamed once released. A new code is added at the end of its group.
pub const FEEDBACK_REASON_CODES: &[&str] = &[
    "baseline",
    "binding-disabled",
    "binding-suspended",
    "pr-not-open",
    "pr-draft",
    "pr-fork",
    "pr-default-branch",
    "pr-protected-branch",
    "pr-opt-out-label",
    "actor-not-enrolled",
    "kind-unsupported",
    "review-state-unsupported",
    "own-effect",
    "event-edited",
    "review-dismissed",
    "event-deleted",
    "scan-saturated",
    "batch-too-large",
    "repository-run-limit",
    "daily-batch-limit",
    "round-limit",
    "profile-changed",
    "profile-unsupported",
    "repository-mismatch",
    "source-secret-unavailable",
    "publisher-secret-unavailable",
    "principal-revoked",
    "baseline-incomplete",
    "head-moved",
    "admission-refused",
    "admission-uncertain",
    "retry-conflict",
    "run-interrupted",
    "no-candidate",
    "verify-failed",
    "candidate-mismatch",
    "protected-path",
    "protected-ref",
    "diff-too-large",
    "secret-in-diff",
    "binding-not-current",
    "effect-uncertain",
    "provider-refused",
    "verify-provisional",
    "settled-by-person",
];

/// The type of [`FEEDBACK_LIMIT_DEFAULTS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FeedbackLimitDefaults {
    pub runs_per_pr: i64,
    pub runs_per_repository: i64,
    pub batches_per_pr_per_day: i64,
    pub rounds: i64,
}

/// The agreed limits (#1852). One run per pull request is structural: a lane holds at most one
/// active batch, so it is not a setting.
pub const FEEDBACK_LIMIT_DEFAULTS: FeedbackLimitDefaults = FeedbackLimitDefaults {
    runs_per_pr: 1,
    runs_per_repository: 2,
    batches_per_pr_per_day: 6,
    rounds: 3,
};

/// Never a verify toolchain directory, nor above or inside one of these (a home, `/etc`, `/var`,
/// ...). The daemon's own home and temporary directory are refused as well, where it runs
/// (`feedbackToolchainProblem` in `@orrery/engine`, which uses these lists).
pub const FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS: &[&str] = &[
    "/etc",
    "/home",
    "/root",
    "/var",
    "/tmp",
    "/run",
    "/srv",
    "/mnt",
    "/media",
    "/usr/local/etc",
];

/// Never a verify toolchain directory, nor above one of these (inside is fine: `/opt/node`).
pub const FEEDBACK_TOOLCHAIN_WHOLE_ROOTS: &[&str] = &["/opt", "/usr/local", "/usr", "/proc", "/sys", "/dev"];

orrery_schema::string_enum! {
    /// The providers feedback can come from. GitHub only in v1.
    pub enum FeedbackProvider {
        Github = "github",
    }
}

orrery_schema::string_enum! {
    pub enum FeedbackReasonCode {
        Baseline = "baseline",
        BindingDisabled = "binding-disabled",
        BindingSuspended = "binding-suspended",
        PrNotOpen = "pr-not-open",
        PrDraft = "pr-draft",
        PrFork = "pr-fork",
        PrDefaultBranch = "pr-default-branch",
        PrProtectedBranch = "pr-protected-branch",
        PrOptOutLabel = "pr-opt-out-label",
        ActorNotEnrolled = "actor-not-enrolled",
        KindUnsupported = "kind-unsupported",
        ReviewStateUnsupported = "review-state-unsupported",
        OwnEffect = "own-effect",
        EventEdited = "event-edited",
        ReviewDismissed = "review-dismissed",
        EventDeleted = "event-deleted",
        ScanSaturated = "scan-saturated",
        BatchTooLarge = "batch-too-large",
        RepositoryRunLimit = "repository-run-limit",
        DailyBatchLimit = "daily-batch-limit",
        RoundLimit = "round-limit",
        ProfileChanged = "profile-changed",
        ProfileUnsupported = "profile-unsupported",
        RepositoryMismatch = "repository-mismatch",
        SourceSecretUnavailable = "source-secret-unavailable",
        PublisherSecretUnavailable = "publisher-secret-unavailable",
        PrincipalRevoked = "principal-revoked",
        BaselineIncomplete = "baseline-incomplete",
        HeadMoved = "head-moved",
        AdmissionRefused = "admission-refused",
        AdmissionUncertain = "admission-uncertain",
        RetryConflict = "retry-conflict",
        RunInterrupted = "run-interrupted",
        NoCandidate = "no-candidate",
        VerifyFailed = "verify-failed",
        CandidateMismatch = "candidate-mismatch",
        ProtectedPath = "protected-path",
        ProtectedRef = "protected-ref",
        DiffTooLarge = "diff-too-large",
        SecretInDiff = "secret-in-diff",
        BindingNotCurrent = "binding-not-current",
        EffectUncertain = "effect-uncertain",
        ProviderRefused = "provider-refused",
        VerifyProvisional = "verify-provisional",
        SettledByPerson = "settled-by-person",
    }
}

orrery_schema::string_enum! {
    /// What was observed. `review` is a submitted pull request review; `review_comment` an inline
    /// comment on one; `issue_comment` a conversation comment on the pull request. Only reviews (with
    /// their inline comments) can trigger in v1; conversation comments are observed so that Orrery's
    /// own summary comments are recognised.
    pub enum FeedbackEventKind {
        Review = "review",
        ReviewComment = "review_comment",
        IssueComment = "issue_comment",
    }
}

orrery_schema::string_enum! {
    /// A review's state as the provider reports it. Only `CHANGES_REQUESTED` and `COMMENTED` trigger in v1.
    pub enum FeedbackReviewState {
        ChangesRequested = "CHANGES_REQUESTED",
        Commented = "COMMENTED",
        Approved = "APPROVED",
        Dismissed = "DISMISSED",
        Pending = "PENDING",
    }
}

orrery_schema::string_enum! {
    /// The journal state of one observation.
    /// - `baseline`: present when the repository was enrolled; never dispatched.
    /// - `accepted`: the router let it through; it joins a lane's accumulator.
    /// - `suppressed`: observed and kept, not dispatched (the reason says why).
    /// - `superseded`: a later observation of the same event replaced it (an edit), or its batch's
    /// head moved before admission.
    /// - `tombstoned`: gone at the provider. The dedupe identity is kept forever; the payload may go.
    pub enum FeedbackEventState {
        Baseline = "baseline",
        Accepted = "accepted",
        Suppressed = "suppressed",
        Superseded = "superseded",
        Tombstoned = "tombstoned",
    }
}

/// Who wrote it. `id` is what every decision binds to; `login` is for display only, because a
/// login can be renamed and reused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackActor {
    pub id: i64,
    pub login: String,
    pub r#type: FeedbackActorType,
}

/// One observation of one provider event, as the intake journal stores it. The event's identity is
/// `(source.repositoryId, kind, nativeId)`; the journal appends a new observation only when
/// `contentDigest` differs from the last one.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackEvent {
    /// Orrery's id for this observation.
    pub event_id: String,
    pub source: FeedbackEventSource,
    pub subject: FeedbackEventSubject,
    pub kind: FeedbackEventKind,
    /// The provider's numeric id for the review or comment.
    pub native_id: i64,
    /// For a `review_comment`: the review it belongs to, which is its batch root.
    pub review_id: Option<i64>,
    /// For a `review`: its state when observed.
    pub review_state: Option<FeedbackReviewState>,
    pub actor: FeedbackActor,
    /// When Orrery observed it, by Orrery's clock. Never used to decide whether it is new.
    pub observed_at: String,
    /// Orrery's local, monotonic observation order within the source.
    pub observation_seq: i64,
    /// The pull request's head commit when observed. Evidence, not authority.
    pub head_sha: String,
    /// Over the canonical content (body, state, path and position for inline comments).
    pub content_digest: String,
    /// Where the protected payload is. Required while the event can still be dispatched.
    pub payload_ref: Option<String>,
    pub state: FeedbackEventState,
    pub reason: Option<FeedbackReasonCode>,
}

impl Serialize for FeedbackEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("eventId", &self.event_id)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("subject", &self.subject)?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("nativeId", &self.native_id)?;
        if let Some(value) = &self.review_id {
            map.serialize_entry("reviewId", value)?;
        }
        if let Some(value) = &self.review_state {
            map.serialize_entry("reviewState", value)?;
        }
        map.serialize_entry("actor", &self.actor)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("observationSeq", &self.observation_seq)?;
        map.serialize_entry("headSha", &self.head_sha)?;
        map.serialize_entry("contentDigest", &self.content_digest)?;
        if let Some(value) = &self.payload_ref {
            map.serialize_entry("payloadRef", value)?;
        }
        map.serialize_entry("state", &self.state)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        map.end()
    }
}

impl FeedbackEvent {
    pub const V: i64 = 1;
}

impl FeedbackEvent {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        event_id: String,
        source: FeedbackEventSource,
        subject: FeedbackEventSubject,
        kind: FeedbackEventKind,
        native_id: i64,
        actor: FeedbackActor,
        observed_at: String,
        observation_seq: i64,
        head_sha: String,
        content_digest: String,
        state: FeedbackEventState,
    ) -> Self {
        Self {
            event_id,
            source,
            subject,
            kind,
            native_id,
            review_id: None,
            review_state: None,
            actor,
            observed_at,
            observation_seq,
            head_sha,
            content_digest,
            payload_ref: None,
            state,
            reason: None,
        }
    }
}

/// One lane per pull request per workspace. One binding per repository per workspace, so no trigger id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackLaneKey {
    pub workspace_id: String,
    pub repository_id: i64,
    pub pr_number: i64,
}

/// One event in a sealed batch: its observation, identity and the digest it was sealed with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackBatchEvent {
    pub event_id: String,
    pub kind: FeedbackEventKind,
    pub native_id: i64,
    pub content_digest: String,
}

/// A sealed batch: immutable. Its id is the digest of its canonical content, so the same events
/// against the same head under the same binding revision, profile and rules are the same batch.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackBatch {
    pub batch_id: String,
    pub lane: FeedbackLaneKey,
    /// The lane's batch sequence, from 1.
    pub sequence: i64,
    /// The pull request head the events were revalidated against before sealing.
    pub head_sha: String,
    pub binding_id: String,
    pub binding_revision: i64,
    pub profile_digest: String,
    /// The router's rule version.
    pub rule_version: i64,
    /// In order. At least one; each event at most once.
    pub events: Vec<FeedbackBatchEvent>,
    pub sealed_at: String,
}

impl Serialize for FeedbackBatch {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("batchId", &self.batch_id)?;
        map.serialize_entry("lane", &self.lane)?;
        map.serialize_entry("sequence", &self.sequence)?;
        map.serialize_entry("headSha", &self.head_sha)?;
        map.serialize_entry("bindingId", &self.binding_id)?;
        map.serialize_entry("bindingRevision", &self.binding_revision)?;
        map.serialize_entry("profileDigest", &self.profile_digest)?;
        map.serialize_entry("ruleVersion", &self.rule_version)?;
        map.serialize_entry("events", &self.events)?;
        map.serialize_entry("sealedAt", &self.sealed_at)?;
        map.end()
    }
}

impl FeedbackBatch {
    pub const V: i64 = 1;
}

orrery_schema::string_enum! {
    /// Where a lane is.
    /// - `idle`: nothing pending, nothing running.
    /// - `accumulating`: accepted events waiting for the debounce to seal them.
    /// - `sealed`: a batch is sealed and not yet dispatched.
    /// - `dispatched`: the dispatch intent is durable; the admission is in flight or being reconciled.
    /// - `running`: the batch's run was admitted.
    /// - `publishing`: the run is terminal and its effects are not all decided. With a reason, an effect
    /// was left open that will not settle on its own (`effect-uncertain`, or why its push is blocked):
    /// a person is asked to look. The lane stays occupied and is still published each sweep.
    /// - `held`: a quota or a gate stopped it (the reason says which). Events are kept.
    /// - `uncertain`: an admission or effect outcome is unknown; the lane stays occupied until it is
    /// reconciled. No timeout frees it.
    pub enum FeedbackLaneState {
        Idle = "idle",
        Accumulating = "accumulating",
        Sealed = "sealed",
        Dispatched = "dispatched",
        Running = "running",
        Publishing = "publishing",
        Held = "held",
        Uncertain = "uncertain",
    }
}

/// One pull request's lane. Written only by compare-and-swap on `generation`, under `fence`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackLane {
    pub key: FeedbackLaneKey,
    /// Increases by one on every write; a write names the generation it read.
    pub generation: i64,
    /// The dispatcher lease's fence token at the last write. A lower token cannot write.
    pub fence: i64,
    pub state: FeedbackLaneState,
    pub reason: Option<FeedbackReasonCode>,
    /// The batch the lane is working on, at most one.
    pub active_batch_id: Option<String>,
    /// The last sequence sealed on this lane; 0 before the first.
    pub last_sequence: i64,
    /// Accepted events not yet in a batch, in order.
    pub pending: Vec<String>,
    /// When the first and the last pending event were accepted: the debounce reads these.
    pub pending_first_at: Option<String>,
    pub pending_last_at: Option<String>,
    /// Consecutive rounds without an approval or a human-authored commit.
    pub rounds: i64,
    /// Batches sealed on `day` (UTC, YYYY-MM-DD).
    pub quota: FeedbackLaneQuota,
    pub updated_at: String,
}

impl Serialize for FeedbackLane {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("key", &self.key)?;
        map.serialize_entry("generation", &self.generation)?;
        map.serialize_entry("fence", &self.fence)?;
        map.serialize_entry("state", &self.state)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        if let Some(value) = &self.active_batch_id {
            map.serialize_entry("activeBatchId", value)?;
        }
        map.serialize_entry("lastSequence", &self.last_sequence)?;
        map.serialize_entry("pending", &self.pending)?;
        if let Some(value) = &self.pending_first_at {
            map.serialize_entry("pendingFirstAt", value)?;
        }
        if let Some(value) = &self.pending_last_at {
            map.serialize_entry("pendingLastAt", value)?;
        }
        map.serialize_entry("rounds", &self.rounds)?;
        map.serialize_entry("quota", &self.quota)?;
        map.serialize_entry("updatedAt", &self.updated_at)?;
        map.end()
    }
}

impl FeedbackLane {
    pub const V: i64 = 1;
}

impl FeedbackLane {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        key: FeedbackLaneKey,
        generation: i64,
        fence: i64,
        state: FeedbackLaneState,
        last_sequence: i64,
        pending: Vec<String>,
        rounds: i64,
        quota: FeedbackLaneQuota,
        updated_at: String,
    ) -> Self {
        Self {
            key,
            generation,
            fence,
            state,
            reason: None,
            active_batch_id: None,
            last_sequence,
            pending,
            pending_first_at: None,
            pending_last_at: None,
            rounds,
            quota,
            updated_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackLimits {
    pub runs_per_repository: i64,
    pub batches_per_pr_per_day: i64,
    /// Consecutive rounds without an approval or a human-authored commit before the lane holds.
    pub rounds: i64,
}

impl Serialize for FeedbackLimits {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("runsPerPr", &1)?;
        map.serialize_entry("runsPerRepository", &self.runs_per_repository)?;
        map.serialize_entry("batchesPerPrPerDay", &self.batches_per_pr_per_day)?;
        map.serialize_entry("rounds", &self.rounds)?;
        map.end()
    }
}

impl FeedbackLimits {
    pub const RUNS_PER_PR: i64 = 1;
}

impl Default for FeedbackLimits {
    fn default() -> Self {
        Self {
            runs_per_repository: 2,
            batches_per_pr_per_day: 6,
            rounds: 3,
        }
    }
}

orrery_schema::string_enum! {
    /// - `enrolling`: the baseline is being taken; nothing is dispatched.
    /// - `enabled`: intake, dispatch and publication run. Only an enabled binding needs its baseline.
    /// - `disabled`: a person turned it off, possibly before its baseline was complete.
    /// - `suspended`: Orrery stopped it, failing closed (the reason says why), until a person acts;
    /// also during enrollment (a token revoked, `baseline-incomplete`), so with no baseline.
    pub enum FeedbackBindingState {
        Enrolling = "enrolling",
        Enabled = "enabled",
        Disabled = "disabled",
        Suspended = "suspended",
    }
}

/// One enrolled repository in one workspace. The unique key is `(workspaceId, repositoryId)`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackBinding {
    pub binding_id: String,
    /// Increases on every change to the binding.
    pub revision: i64,
    pub provider: FeedbackProvider,
    pub repository_id: i64,
    /// `owner/name` when enrolled. Display only; a mismatch with the fetch remote suspends.
    pub repository_name: String,
    pub workspace_id: String,
    pub state: FeedbackBindingState,
    pub reason: Option<FeedbackReasonCode>,
    /// Enrolled reviewers, by numeric id. Logins are display only.
    pub reviewers: Vec<FeedbackBindingReviewers>,
    /// The source token's own account, from the authenticated-user endpoint.
    pub token_account_id: i64,
    pub source_secret: String,
    pub publish_secret: String,
    pub workflow_id: String,
    pub agent_id: String,
    pub prepare: Option<Vec<String>>,
    pub verify: Vec<Vec<String>>,
    /// Over the security-relevant execution profile (docs/feedback-triggers.md).
    pub profile_digest: String,
    /// Branch patterns never pushed to, besides the default branch.
    pub protected_branches: Vec<String>,
    /// Path patterns a published diff may not touch, besides the built-in list.
    pub protected_paths: Vec<String>,
    /// The opt-out label, by id.
    pub opt_out_label_id: Option<i64>,
    pub limits: FeedbackLimits,
    /// Set once the baseline is complete; a binding cannot be enabled without it.
    pub baseline: Option<FeedbackBindingBaseline>,
    /// The restricted trigger principal enrollment issued for this binding: its name and the
    /// credential that holds its grants. Admission runs as it only while that credential is
    /// current, so revoking it fails admission closed. Absent: nothing is admitted.
    pub principal: Option<FeedbackBindingPrincipal>,
}

impl Serialize for FeedbackBinding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("bindingId", &self.binding_id)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("provider", &self.provider)?;
        map.serialize_entry("repositoryId", &self.repository_id)?;
        map.serialize_entry("repositoryName", &self.repository_name)?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        map.serialize_entry("state", &self.state)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        map.serialize_entry("reviewers", &self.reviewers)?;
        map.serialize_entry("tokenAccountId", &self.token_account_id)?;
        map.serialize_entry("sourceSecret", &self.source_secret)?;
        map.serialize_entry("publishSecret", &self.publish_secret)?;
        map.serialize_entry("workflowId", &self.workflow_id)?;
        map.serialize_entry("agentId", &self.agent_id)?;
        if let Some(value) = &self.prepare {
            map.serialize_entry("prepare", value)?;
        }
        map.serialize_entry("verify", &self.verify)?;
        map.serialize_entry("profileDigest", &self.profile_digest)?;
        map.serialize_entry("protectedBranches", &self.protected_branches)?;
        map.serialize_entry("protectedPaths", &self.protected_paths)?;
        if let Some(value) = &self.opt_out_label_id {
            map.serialize_entry("optOutLabelId", value)?;
        }
        map.serialize_entry("limits", &self.limits)?;
        if let Some(value) = &self.baseline {
            map.serialize_entry("baseline", value)?;
        }
        if let Some(value) = &self.principal {
            map.serialize_entry("principal", value)?;
        }
        map.end()
    }
}

impl FeedbackBinding {
    pub const V: i64 = 1;
}

impl FeedbackBinding {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        binding_id: String,
        revision: i64,
        provider: FeedbackProvider,
        repository_id: i64,
        repository_name: String,
        workspace_id: String,
        state: FeedbackBindingState,
        reviewers: Vec<FeedbackBindingReviewers>,
        token_account_id: i64,
        source_secret: String,
        publish_secret: String,
        workflow_id: String,
        agent_id: String,
        verify: Vec<Vec<String>>,
        profile_digest: String,
        limits: FeedbackLimits,
    ) -> Self {
        Self {
            binding_id,
            revision,
            provider,
            repository_id,
            repository_name,
            workspace_id,
            state,
            reason: None,
            reviewers,
            token_account_id,
            source_secret,
            publish_secret,
            workflow_id,
            agent_id,
            prepare: None,
            verify,
            profile_digest,
            protected_branches: vec!["main".to_owned(), "release/*".to_owned()],
            protected_paths: Vec::new(),
            opt_out_label_id: None,
            limits,
            baseline: None,
            principal: None,
        }
    }
}

/// Persisted on the lane before the admission call: the exact command and the idempotency key,
/// so a lost response, contention or a restart replays the same admission. Launch vars carry only
/// the batch id and provider ids: never text, paths, commands or secret names from feedback.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackDispatchIntent {
    pub batch_id: String,
    pub lane: FeedbackLaneKey,
    /// Derived from the batch id.
    pub idempotency_key: String,
    /// The trigger principal the admission runs as.
    pub principal_id: String,
    pub command: FeedbackDispatchIntentCommand,
    pub created_at: String,
    /// Filled from the admission's answer, once known.
    pub receipt: Option<FeedbackDispatchIntentReceipt>,
}

impl Serialize for FeedbackDispatchIntent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("batchId", &self.batch_id)?;
        map.serialize_entry("lane", &self.lane)?;
        map.serialize_entry("idempotencyKey", &self.idempotency_key)?;
        map.serialize_entry("principalId", &self.principal_id)?;
        map.serialize_entry("command", &self.command)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        if let Some(value) = &self.receipt {
            map.serialize_entry("receipt", value)?;
        }
        map.end()
    }
}

impl FeedbackDispatchIntent {
    pub const V: i64 = 1;
}

impl FeedbackDispatchIntent {
    /// The fields without a default. The others have theirs.
    pub fn new(
        batch_id: String,
        lane: FeedbackLaneKey,
        idempotency_key: String,
        principal_id: String,
        command: FeedbackDispatchIntentCommand,
        created_at: String,
    ) -> Self {
        Self {
            batch_id,
            lane,
            idempotency_key,
            principal_id,
            command,
            created_at,
            receipt: None,
        }
    }
}

/// One external write, persisted and synced before it is made. Immutable.
/// - `push`: `candidate` to `ref` with an exact lease on `expectedHead`; never forced.
/// - `comment`: one summary comment; `bodyDigest` is over the exact body, hidden tag included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum FeedbackEffectIntent {
    Push(FeedbackEffectIntentPush),
    Comment(FeedbackEffectIntentComment),
}

impl<'de> Deserialize<'de> for FeedbackEffectIntent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("push") => types::read(value).map(Self::Push),
            Some("comment") => types::read(value).map(Self::Comment),
            _ => Err(types::unknown_tag("FeedbackEffectIntent", "kind", &value)),
        }
    }
}

impl FeedbackEffectIntent {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Push(_) => "push",
            Self::Comment(_) => "comment",
        }
    }

    pub fn effect_id(&self) -> &str {
        match self {
            Self::Push(inner) => &inner.effect_id,
            Self::Comment(inner) => &inner.effect_id,
        }
    }

    pub fn batch_id(&self) -> &str {
        match self {
            Self::Push(inner) => &inner.batch_id,
            Self::Comment(inner) => &inner.batch_id,
        }
    }

    pub fn run_id(&self) -> &str {
        match self {
            Self::Push(inner) => &inner.run_id,
            Self::Comment(inner) => &inner.run_id,
        }
    }

    pub fn lane(&self) -> &FeedbackLaneKey {
        match self {
            Self::Push(inner) => &inner.lane,
            Self::Comment(inner) => &inner.lane,
        }
    }

    pub fn created_at(&self) -> &str {
        match self {
            Self::Push(inner) => &inner.created_at,
            Self::Comment(inner) => &inner.created_at,
        }
    }
}

impl From<FeedbackEffectIntentPush> for FeedbackEffectIntent {
    fn from(value: FeedbackEffectIntentPush) -> Self {
        Self::Push(value)
    }
}

impl From<FeedbackEffectIntentComment> for FeedbackEffectIntent {
    fn from(value: FeedbackEffectIntentComment) -> Self {
        Self::Comment(value)
    }
}

orrery_schema::string_enum! {
    /// - `success`: applied, decided by object identity (push) or by the hidden tag (comment).
    /// - `failed`: not applied, and will not be retried under this intent. With `settled-by-person`, a
    /// person stopped it while its outcome was unknown: never retried, and not known to be unapplied.
    /// - `uncertain`: unknown; reconciled by reading the provider before any retry. Never success.
    /// - `held`: a gate refused it before the call; nothing was sent.
    pub enum FeedbackEffectOutcomeKind {
        Success = "success",
        Failed = "failed",
        Uncertain = "uncertain",
        Held = "held",
    }
}

/// The single outcome of one effect intent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum FeedbackEffectOutcome {
    Push(FeedbackEffectOutcomePush),
    Comment(FeedbackEffectOutcomeComment),
}

impl<'de> Deserialize<'de> for FeedbackEffectOutcome {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("push") => types::read(value).map(Self::Push),
            Some("comment") => types::read(value).map(Self::Comment),
            _ => Err(types::unknown_tag("FeedbackEffectOutcome", "kind", &value)),
        }
    }
}

impl FeedbackEffectOutcome {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Push(_) => "push",
            Self::Comment(_) => "comment",
        }
    }

    pub fn effect_id(&self) -> &str {
        match self {
            Self::Push(inner) => &inner.effect_id,
            Self::Comment(inner) => &inner.effect_id,
        }
    }

    pub fn outcome(&self) -> FeedbackEffectOutcomeKind {
        match self {
            Self::Push(inner) => inner.outcome,
            Self::Comment(inner) => inner.outcome,
        }
    }

    pub fn reason(&self) -> Option<FeedbackReasonCode> {
        match self {
            Self::Push(inner) => inner.reason,
            Self::Comment(inner) => inner.reason,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Push(inner) => &inner.at,
            Self::Comment(inner) => &inner.at,
        }
    }
}

impl From<FeedbackEffectOutcomePush> for FeedbackEffectOutcome {
    fn from(value: FeedbackEffectOutcomePush) -> Self {
        Self::Push(value)
    }
}

impl From<FeedbackEffectOutcomeComment> for FeedbackEffectOutcome {
    fn from(value: FeedbackEffectOutcomeComment) -> Self {
        Self::Comment(value)
    }
}

/// `feedbackTriggers:` (#1852, experimental flag `feedback-triggers`): settings of the daemon that
/// runs feedback triggers, read only with the flag on, when `orrery serve` starts.
///
/// `verifyIsolation` turns on sealed verify: `serve` asks the host once, at its start, for a
/// bubblewrap namespace that binds the verify step's inputs (Linux, the system's bubblewrap, a
/// probe that passes), with `toolchain` the directories beyond the system's own a verify command
/// may read, read-only (a language runtime's install, such as `/opt/node`; `\[]` for none). Absent,
/// verify evidence is provisional and every push is held, as before. Named, not digested; no
/// network, prepare included. It approves no publication. Experimental, not a certified guard.
///
/// `verifyIsolation.scratch` (#453) names directories inside the otherwise read-only work directory
/// that each verify command gets empty, writable and its own, for tools that insist on writing
/// beside what they read (`node_modules/.vite-temp`, `coverage`). Nothing in them is an input, and
/// nothing written there outlives the command.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackTriggersConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify_isolation: Option<FeedbackTriggersConfigVerifyIsolation>,
}

/// A provider's numeric id (repository, user, review, comment, label). A value JavaScript cannot
/// hold exactly is refused rather than rounded onto someone else's id.
pub type GitHubNumericId = i64;

/// A full git object id, lowercase hex: SHA-1 (40) or SHA-256 (64). Never an abbreviation.
pub type GitObjectId = String;

/// A content digest: `sha256:\<64 hex>`.
pub type FeedbackDigest = String;

/// A branch as a full ref. Only `refs/heads/`; a tag or any other namespace is refused. The
/// characters git itself forbids in a ref name are refused too.
pub type FeedbackBranchRef = String;

orrery_schema::string_enum! {
    pub enum FeedbackActorType {
        User = "user",
        Bot = "bot",
        Other = "other",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackEventSource {
    pub provider: FeedbackProvider,
    pub binding_id: String,
    pub repository_id: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackEventSubject {
    pub pr_number: i64,
    /// The provider's global node id for the pull request, checked with the number.
    pub pr_node_id: String,
}

/// Batches sealed on `day` (UTC, YYYY-MM-DD).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackLaneQuota {
    pub day: String,
    pub batches: i64,
}

/// A fixed command vector, run without a shell. Never built from feedback.
pub type FeedbackArgv = Vec<String>;

/// Enrolled reviewers, by numeric id. Logins are display only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackBindingReviewers {
    pub id: i64,
    pub login: String,
}

/// Set once the baseline is complete; a binding cannot be enabled without it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackBindingBaseline {
    pub max_pr_number: i64,
    pub completed_at: String,
}

/// The restricted trigger principal enrollment issued for this binding: its name and the
/// credential that holds its grants. Admission runs as it only while that credential is
/// current, so revoking it fails admission closed. Absent: nothing is admitted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackBindingPrincipal {
    pub id: String,
    pub credential_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackDispatchIntentCommand {
    pub workflow_id: String,
    pub expected_workflow_revision: String,
    /// The pull request's head branch.
    pub git_ref: String,
    /// The head the batch was verified against; admission refuses if the ref moved.
    pub expected_git_ref_object: String,
    pub vars: FeedbackDispatchIntentCommandVars,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackDispatchIntentCommandVars {
    pub batch_id: String,
    pub repository_id: i64,
    pub pr_number: i64,
}

/// Filled from the admission's answer, once known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackDispatchIntentReceipt {
    pub operation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admission_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

impl FeedbackDispatchIntentReceipt {
    /// The fields without a default. The others have theirs.
    pub fn new(operation_id: String) -> Self {
        Self {
            operation_id,
            admission_id: None,
            run_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackEffectIntentPush {
    pub effect_id: String,
    pub batch_id: String,
    pub run_id: String,
    pub lane: FeedbackLaneKey,
    pub created_at: String,
    pub r#ref: String,
    pub expected_head: String,
    pub candidate: String,
}

impl Serialize for FeedbackEffectIntentPush {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("effectId", &self.effect_id)?;
        map.serialize_entry("batchId", &self.batch_id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("lane", &self.lane)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        map.serialize_entry("kind", "push")?;
        map.serialize_entry("ref", &self.r#ref)?;
        map.serialize_entry("expectedHead", &self.expected_head)?;
        map.serialize_entry("candidate", &self.candidate)?;
        map.end()
    }
}

impl FeedbackEffectIntentPush {
    pub const V: i64 = 1;
    pub const KIND: &'static str = "push";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackEffectIntentComment {
    pub effect_id: String,
    pub batch_id: String,
    pub run_id: String,
    pub lane: FeedbackLaneKey,
    pub created_at: String,
    pub body_digest: String,
}

impl Serialize for FeedbackEffectIntentComment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("effectId", &self.effect_id)?;
        map.serialize_entry("batchId", &self.batch_id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("lane", &self.lane)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        map.serialize_entry("kind", "comment")?;
        map.serialize_entry("bodyDigest", &self.body_digest)?;
        map.end()
    }
}

impl FeedbackEffectIntentComment {
    pub const V: i64 = 1;
    pub const KIND: &'static str = "comment";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackEffectOutcomePush {
    pub effect_id: String,
    pub outcome: FeedbackEffectOutcomeKind,
    pub reason: Option<FeedbackReasonCode>,
    pub at: String,
    /// The remote ref as read when deciding. Required for `success`.
    pub remote_head: Option<String>,
}

impl Serialize for FeedbackEffectOutcomePush {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("effectId", &self.effect_id)?;
        map.serialize_entry("outcome", &self.outcome)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("kind", "push")?;
        if let Some(value) = &self.remote_head {
            map.serialize_entry("remoteHead", value)?;
        }
        map.end()
    }
}

impl FeedbackEffectOutcomePush {
    pub const V: i64 = 1;
    pub const KIND: &'static str = "push";
}

impl FeedbackEffectOutcomePush {
    /// The fields without a default. The others have theirs.
    pub fn new(effect_id: String, outcome: FeedbackEffectOutcomeKind, at: String) -> Self {
        Self {
            effect_id,
            outcome,
            reason: None,
            at,
            remote_head: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackEffectOutcomeComment {
    pub effect_id: String,
    pub outcome: FeedbackEffectOutcomeKind,
    pub reason: Option<FeedbackReasonCode>,
    pub at: String,
    /// The comment's id. Required for `success`; intake suppresses it by this id.
    pub comment_id: Option<i64>,
}

impl Serialize for FeedbackEffectOutcomeComment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("effectId", &self.effect_id)?;
        map.serialize_entry("outcome", &self.outcome)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("kind", "comment")?;
        if let Some(value) = &self.comment_id {
            map.serialize_entry("commentId", value)?;
        }
        map.end()
    }
}

impl FeedbackEffectOutcomeComment {
    pub const V: i64 = 1;
    pub const KIND: &'static str = "comment";
}

impl FeedbackEffectOutcomeComment {
    /// The fields without a default. The others have theirs.
    pub fn new(effect_id: String, outcome: FeedbackEffectOutcomeKind, at: String) -> Self {
        Self {
            effect_id,
            outcome,
            reason: None,
            at,
            comment_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackTriggersConfigVerifyIsolation {
    pub toolchain: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scratch: Option<Vec<String>>,
}

impl FeedbackTriggersConfigVerifyIsolation {
    /// The fields without a default. The others have theirs.
    pub fn new(toolchain: Vec<String>) -> Self {
        Self {
            toolchain,
            scratch: None,
        }
    }
}

/// `v`
pub static V_SCHEMA: Schema = Schema::at(&super::GRAPH, 1337);
/// `FeedbackProviderSchema`
pub static FEEDBACK_PROVIDER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1338);
/// `GitHubNumericIdSchema`
pub static GIT_HUB_NUMERIC_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1339);
/// `GitObjectIdSchema`
pub static GIT_OBJECT_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1340);
/// `FeedbackDigestSchema`
pub static FEEDBACK_DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1341);
/// `FeedbackBranchRefSchema`
pub static FEEDBACK_BRANCH_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1342);
/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1343);
/// `Timestamp`
pub static TIMESTAMP_SCHEMA: Schema = Schema::at(&super::GRAPH, 1344);
/// `Count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1345);
/// `FeedbackReasonCodeSchema`
pub static FEEDBACK_REASON_CODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1346);
/// `FeedbackEventKindSchema`
pub static FEEDBACK_EVENT_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 1347);
/// `FeedbackReviewStateSchema`
pub static FEEDBACK_REVIEW_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1348);
/// `FeedbackEventStateSchema`
pub static FEEDBACK_EVENT_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1349);
/// `FeedbackActorSchema`
pub static FEEDBACK_ACTOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 1352);
/// `FeedbackEventSchema`
pub static FEEDBACK_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1359);
/// `FeedbackLaneKeySchema`
pub static FEEDBACK_LANE_KEY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1360);
/// `FeedbackBatchEventSchema`
pub static FEEDBACK_BATCH_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1361);
/// `FeedbackBatchSchema`
pub static FEEDBACK_BATCH_SCHEMA: Schema = Schema::at(&super::GRAPH, 1363);
/// `FeedbackLaneStateSchema`
pub static FEEDBACK_LANE_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1364);
/// `CalendarDay`
pub static CALENDAR_DAY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1365);
/// `FeedbackLaneSchema`
pub static FEEDBACK_LANE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1370);
/// `FeedbackLimitsSchema`
pub static FEEDBACK_LIMITS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1374);
/// `FeedbackArgvSchema`
pub static FEEDBACK_ARGV_SCHEMA: Schema = Schema::at(&super::GRAPH, 1376);
/// `SecretId`
pub static SECRET_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1377);
/// `FeedbackBindingStateSchema`
pub static FEEDBACK_BINDING_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1378);
/// `FeedbackBindingSchema`
pub static FEEDBACK_BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 1390);
/// `FeedbackDispatchIntentSchema`
pub static FEEDBACK_DISPATCH_INTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1396);
/// `FeedbackEffectIntentSchema`
pub static FEEDBACK_EFFECT_INTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1401);
/// `FeedbackEffectOutcomeKindSchema`
pub static FEEDBACK_EFFECT_OUTCOME_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 1402);
/// `FeedbackEffectOutcomeSchema`
pub static FEEDBACK_EFFECT_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 1406);
/// `FeedbackTriggersConfigSchema`
pub static FEEDBACK_TRIGGERS_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 1414);
orrery_schema::parsed!(FeedbackActor, FEEDBACK_ACTOR_SCHEMA);
orrery_schema::parsed!(FeedbackEvent, FEEDBACK_EVENT_SCHEMA);
orrery_schema::parsed!(FeedbackLaneKey, FEEDBACK_LANE_KEY_SCHEMA);
orrery_schema::parsed!(FeedbackBatchEvent, FEEDBACK_BATCH_EVENT_SCHEMA);
orrery_schema::parsed!(FeedbackBatch, FEEDBACK_BATCH_SCHEMA);
orrery_schema::parsed!(FeedbackLane, FEEDBACK_LANE_SCHEMA);
orrery_schema::parsed!(FeedbackLimits, FEEDBACK_LIMITS_SCHEMA);
orrery_schema::parsed!(FeedbackBinding, FEEDBACK_BINDING_SCHEMA);
orrery_schema::parsed!(FeedbackDispatchIntent, FEEDBACK_DISPATCH_INTENT_SCHEMA);
orrery_schema::parsed!(FeedbackEffectIntent, FEEDBACK_EFFECT_INTENT_SCHEMA);
orrery_schema::parsed!(FeedbackEffectOutcome, FEEDBACK_EFFECT_OUTCOME_SCHEMA);
orrery_schema::parsed!(FeedbackTriggersConfig, FEEDBACK_TRIGGERS_CONFIG_SCHEMA);
