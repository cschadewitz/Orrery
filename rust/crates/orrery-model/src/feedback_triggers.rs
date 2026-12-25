//! Stand-ins for the types SCHEMA generates from packages/core/src/model/feedback-triggers.ts: same
//! names, same fields. Removed when the generated ones land. They do not check anything, and they
//! do not write the `v` of a record.

use serde::{Deserialize, Serialize};

macro_rules! string_enum {
    ($($name:ident { $($variant:ident = $text:literal),* $(,)? })*) => {
        $(
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
            pub enum $name { $(#[serde(rename = $text)] $variant),* }
            impl $name {
                pub const ALL: &'static [Self] = &[$(Self::$variant),*];
                pub fn as_str(self) -> &'static str { match self { $(Self::$variant => $text),* } }
                pub fn parse(text: &str) -> Option<Self> { match text { $($text => Some(Self::$variant),)* _ => None } }
            }
        )*
    };
}

string_enum! {
    FeedbackProvider { Github = "github" }
    FeedbackEventKind { Review = "review", ReviewComment = "review_comment", IssueComment = "issue_comment" }
    FeedbackReviewState {
        ChangesRequested = "CHANGES_REQUESTED",
        Commented = "COMMENTED",
        Approved = "APPROVED",
        Dismissed = "DISMISSED",
        Pending = "PENDING",
    }
    FeedbackEventState {
        Baseline = "baseline",
        Accepted = "accepted",
        Suppressed = "suppressed",
        Superseded = "superseded",
        Tombstoned = "tombstoned",
    }
    FeedbackActorType { User = "user", Bot = "bot", Other = "other" }
    FeedbackLaneState {
        Idle = "idle",
        Accumulating = "accumulating",
        Sealed = "sealed",
        Dispatched = "dispatched",
        Running = "running",
        Publishing = "publishing",
        Held = "held",
        Uncertain = "uncertain",
    }
    FeedbackBindingState { Enrolling = "enrolling", Enabled = "enabled", Disabled = "disabled", Suspended = "suspended" }
    FeedbackEffectOutcomeKind { Success = "success", Failed = "failed", Uncertain = "uncertain", Held = "held" }
    FeedbackReasonCode {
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
    }
}

macro_rules! records {
    ($($name:ident { $($field:ident : $type:ty),* $(,)? $(; $($optional:ident : $inner:ty),* $(,)?)? })*) => {
        $(
            #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
            #[serde(rename_all = "camelCase")]
            pub struct $name {
                $(pub $field: $type,)*
                $($(#[serde(default, skip_serializing_if = "Option::is_none")] pub $optional: Option<$inner>,)*)?
            }
        )*
    };
}

records! {
    FeedbackEventSource { provider: FeedbackProvider, binding_id: String, repository_id: i64 }
    FeedbackEventSubject { pr_number: i64, pr_node_id: String }
    FeedbackActor { id: i64, login: String, r#type: FeedbackActorType }
    FeedbackEvent {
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
        state: FeedbackEventState;
        review_id: i64,
        review_state: FeedbackReviewState,
        payload_ref: String,
        reason: FeedbackReasonCode,
    }
    FeedbackLaneKey { workspace_id: String, repository_id: i64, pr_number: i64 }
    FeedbackBatchEvent { event_id: String, kind: FeedbackEventKind, native_id: i64, content_digest: String }
    FeedbackBatch {
        batch_id: String,
        lane: FeedbackLaneKey,
        sequence: i64,
        head_sha: String,
        binding_id: String,
        binding_revision: i64,
        profile_digest: String,
        rule_version: i64,
        events: Vec<FeedbackBatchEvent>,
        sealed_at: String,
    }
    FeedbackLaneQuota { day: String, batches: i64 }
    FeedbackLane {
        key: FeedbackLaneKey,
        generation: i64,
        fence: i64,
        state: FeedbackLaneState,
        last_sequence: i64,
        pending: Vec<String>,
        rounds: i64,
        quota: FeedbackLaneQuota,
        updated_at: String;
        reason: FeedbackReasonCode,
        active_batch_id: String,
        pending_first_at: String,
        pending_last_at: String,
    }
    FeedbackLimits { runs_per_repository: i64, batches_per_pr_per_day: i64, rounds: i64 }
    FeedbackBindingReviewer { id: i64, login: String }
    FeedbackBindingBaseline { max_pr_number: i64, completed_at: String }
    FeedbackBindingPrincipal { id: String, credential_id: String }
    FeedbackBinding {
        binding_id: String,
        revision: i64,
        provider: FeedbackProvider,
        repository_id: i64,
        repository_name: String,
        workspace_id: String,
        state: FeedbackBindingState,
        reviewers: Vec<FeedbackBindingReviewer>,
        token_account_id: i64,
        source_secret: String,
        publish_secret: String,
        workflow_id: String,
        agent_id: String,
        verify: Vec<Vec<String>>,
        profile_digest: String,
        protected_branches: Vec<String>,
        protected_paths: Vec<String>,
        limits: FeedbackLimits;
        reason: FeedbackReasonCode,
        prepare: Vec<String>,
        opt_out_label_id: i64,
        baseline: FeedbackBindingBaseline,
        principal: FeedbackBindingPrincipal,
    }
    FeedbackDispatchIntentCommandVars { batch_id: String, repository_id: i64, pr_number: i64 }
    FeedbackDispatchIntentCommand {
        workflow_id: String,
        expected_workflow_revision: String,
        git_ref: String,
        expected_git_ref_object: String,
        vars: FeedbackDispatchIntentCommandVars,
    }
    FeedbackDispatchIntentReceipt { operation_id: String; admission_id: String, run_id: String }
    FeedbackDispatchIntent {
        batch_id: String,
        lane: FeedbackLaneKey,
        idempotency_key: String,
        principal_id: String,
        command: FeedbackDispatchIntentCommand,
        created_at: String;
        receipt: FeedbackDispatchIntentReceipt,
    }
    FeedbackEffectIntentPush {
        effect_id: String,
        batch_id: String,
        run_id: String,
        lane: FeedbackLaneKey,
        created_at: String,
        r#ref: String,
        expected_head: String,
        candidate: String,
    }
    FeedbackEffectIntentComment {
        effect_id: String,
        batch_id: String,
        run_id: String,
        lane: FeedbackLaneKey,
        created_at: String,
        body_digest: String,
    }
    FeedbackEffectOutcomePush {
        effect_id: String,
        outcome: FeedbackEffectOutcomeKind,
        at: String;
        reason: FeedbackReasonCode,
        remote_head: String,
    }
    FeedbackEffectOutcomeComment {
        effect_id: String,
        outcome: FeedbackEffectOutcomeKind,
        at: String;
        reason: FeedbackReasonCode,
        comment_id: i64,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum FeedbackEffectIntent {
    Push(FeedbackEffectIntentPush),
    Comment(FeedbackEffectIntentComment),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum FeedbackEffectOutcome {
    Push(FeedbackEffectOutcomePush),
    Comment(FeedbackEffectOutcomeComment),
}
