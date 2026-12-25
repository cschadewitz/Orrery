//! Generated from packages/core/src/model/recovery.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

orrery_schema::string_enum! {
    pub enum RecoveryKind {
        Resume = "resume",
        NewRun = "new-run",
        CheckpointAttempt = "checkpoint-attempt",
    }
}

orrery_schema::string_enum! {
    /// Why an option or a checkpoint cannot be used. Each has one sentence an operator can act on.
    pub enum RecoveryBlocker {
        Terminal = "terminal",
        NotTerminal = "not-terminal",
        NotFailed = "not-failed",
        Leased = "leased",
        ChildRun = "child-run",
        CrossPrincipal = "cross-principal",
        WorkflowUnpinned = "workflow-unpinned",
        WorkflowMissing = "workflow-missing",
        WorkflowRevisionMismatch = "workflow-revision-mismatch",
        GenerationMissing = "generation-missing",
        ExecutionInputsMissing = "execution-inputs-missing",
        MissingArtifact = "missing-artifact",
        NoCheckpoint = "no-checkpoint",
        EffectUnreviewed = "effect-unreviewed",
        EffectAbandoned = "effect-abandoned",
    }
}

orrery_schema::string_enum! {
    /// What the read path could not confirm. An option with any of these is unverified, not available.
    pub enum RecoveryUnverified {
        GenerationRestore = "generation-restore",
        GenerationUnreadable = "generation-unreadable",
        ArtifactsUnchecked = "artifacts-unchecked",
    }
}

orrery_schema::string_enum! {
    /// `available`: nothing blocks it and nothing is unconfirmed. Never a promise that it will succeed.
    pub enum RecoveryReadiness {
        Available = "available",
        Unverified = "unverified",
        Blocked = "blocked",
    }
}

orrery_schema::string_enum! {
    /// What an operator should know about a step before recovery runs or reuses it.
    pub enum RecoveryEffect {
        Uncertain = "uncertain",
        Repeats = "repeats",
        Reused = "reused",
        NotStarted = "not-started",
        Restarts = "restarts",
        Reviewed = "reviewed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryStep {
    /// The run the step belongs to: an ancestor's step when resume re-drives that ancestor.
    pub run_id: String,
    pub step_run_id: String,
    pub node_id: String,
    pub node_type: String,
    pub attempt: i64,
    pub status: String,
    pub effect: RecoveryEffect,
    /// The agent the run's provenance recorded for this node, when it is an agent step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// A person will be asked. True for a gate, or a step that recorded a request to a person,
    /// unless resume continues with an answer this run already recorded for it.
    pub asks_again: bool,
    /// Resume only: the answer this run recorded for the step still stands, so nobody is asked again.
    pub answer_carried: bool,
    pub artifact_ids: Vec<String>,
    pub missing_artifact_ids: Vec<String>,
    /// The operator's recorded review of this attempt, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<RecoveryStepReview>,
    /// Claude Code kept a file checkpoint at this attempt's first turn (#1139): an operator may ask
    /// to restore the files its edit tools changed (`runs.restoreFiles`), separately from the review.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub file_checkpoint: bool,
    /// Restoring this attempt's files, once asked (#1139): `started` until its outcome is recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files_restore: Option<RecoveryStepFilesRestore>,
}

impl RecoveryStep {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        run_id: String,
        step_run_id: String,
        node_id: String,
        node_type: String,
        attempt: i64,
        status: String,
        effect: RecoveryEffect,
        asks_again: bool,
        answer_carried: bool,
        artifact_ids: Vec<String>,
        missing_artifact_ids: Vec<String>,
    ) -> Self {
        Self {
            run_id,
            step_run_id,
            node_id,
            node_type,
            attempt,
            status,
            effect,
            agent: None,
            asks_again,
            answer_carried,
            artifact_ids,
            missing_artifact_ids,
            review: None,
            file_checkpoint: false,
            files_restore: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCheckpoint {
    /// The exact completed step attempt a checkpoint attempt would start after.
    pub step_run_id: String,
    pub node_id: String,
    pub attempt: i64,
    pub readiness: RecoveryReadiness,
    pub blockers: Vec<RecoveryBlocker>,
    pub unverified: Vec<RecoveryUnverified>,
    /// The latest attempt of each node up to and including this step, when that attempt completed.
    pub reused: Vec<RecoveryStep>,
    /// What ran after this point last time. Routing is re-evaluated, so this is a guide, not a promise.
    pub ran_after: Vec<RecoveryStep>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryOption {
    pub kind: RecoveryKind,
    pub readiness: RecoveryReadiness,
    pub blockers: Vec<RecoveryBlocker>,
    pub unverified: Vec<RecoveryUnverified>,
    /// Resume only: the run that would actually be re-driven (the topmost paused ancestor).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_run_id: Option<String>,
    /// Checkpoint attempt only: the step attempt this option describes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint_step_run_id: Option<String>,
    /// Steps this option would run, with their effect review.
    pub runs_again: Vec<RecoveryStep>,
}

impl RecoveryOption {
    /// The fields without a default. The others have theirs.
    pub fn new(
        kind: RecoveryKind,
        readiness: RecoveryReadiness,
        blockers: Vec<RecoveryBlocker>,
        unverified: Vec<RecoveryUnverified>,
        runs_again: Vec<RecoveryStep>,
    ) -> Self {
        Self {
            kind,
            readiness,
            blockers,
            unverified,
            target_run_id: None,
            checkpoint_step_run_id: None,
            runs_again,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryAssessment {
    pub run_id: String,
    pub workflow_id: String,
    pub workflow_version: String,
    pub status: String,
    pub options: Vec<RecoveryOption>,
    pub checkpoints: Vec<RecoveryCheckpoint>,
    /// Steps whose effects nobody can confirm. Each needs review before anything repeats it.
    pub uncertain: Vec<RecoveryStep>,
    /// Present when the current workflow or configuration differs from what the run used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drift: Option<RecoveryAssessmentDrift>,
}

impl RecoveryAssessment {
    /// The fields without a default. The others have theirs.
    pub fn new(
        run_id: String,
        workflow_id: String,
        workflow_version: String,
        status: String,
        options: Vec<RecoveryOption>,
        checkpoints: Vec<RecoveryCheckpoint>,
        uncertain: Vec<RecoveryStep>,
    ) -> Self {
        Self {
            run_id,
            workflow_id,
            workflow_version,
            status,
            options,
            checkpoints,
            uncertain,
            drift: None,
        }
    }
}

orrery_schema::string_enum! {
    /// The operator's recorded review of this attempt, when there is one.
    pub enum RecoveryStepReview {
        RunAgain = "run-again",
        Abandon = "abandon",
    }
}

/// Restoring this attempt's files, once asked (#1139): `started` until its outcome is recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryStepFilesRestore {
    pub state: RecoveryStepFilesRestoreState,
    pub restored: i64,
    pub unconfirmed: i64,
    pub not_restored: i64,
}

orrery_schema::string_enum! {
    pub enum RecoveryStepFilesRestoreState {
        Started = "started",
        Restored = "restored",
        Partial = "partial",
        Uncertain = "uncertain",
        Failed = "failed",
        Withdrawn = "withdrawn",
    }
}

impl From<RecoveryStepFilesRestoreStateKnown> for RecoveryStepFilesRestoreState {
    fn from(value: RecoveryStepFilesRestoreStateKnown) -> Self {
        match value {
            RecoveryStepFilesRestoreStateKnown::Restored => Self::Restored,
            RecoveryStepFilesRestoreStateKnown::Partial => Self::Partial,
            RecoveryStepFilesRestoreStateKnown::Uncertain => Self::Uncertain,
            RecoveryStepFilesRestoreStateKnown::Failed => Self::Failed,
            RecoveryStepFilesRestoreStateKnown::Withdrawn => Self::Withdrawn,
        }
    }
}

orrery_schema::string_enum! {
    pub enum RecoveryStepFilesRestoreStateKnown {
        Restored = "restored",
        Partial = "partial",
        Uncertain = "uncertain",
        Failed = "failed",
        Withdrawn = "withdrawn",
    }
}

/// Present when the current workflow or configuration differs from what the run used.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryAssessmentDrift {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_workflow_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_config_generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recorded_config_generation: Option<String>,
}

/// `RecoveryKindSchema`
pub static RECOVERY_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 2311);
/// `RecoveryBlockerSchema`
pub static RECOVERY_BLOCKER_SCHEMA: Schema = Schema::at(&super::GRAPH, 2312);
/// `RecoveryUnverifiedSchema`
pub static RECOVERY_UNVERIFIED_SCHEMA: Schema = Schema::at(&super::GRAPH, 2313);
/// `RecoveryReadinessSchema`
pub static RECOVERY_READINESS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2314);
/// `RecoveryEffectSchema`
pub static RECOVERY_EFFECT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2315);
/// `RecoveryStepSchema`
pub static RECOVERY_STEP_SCHEMA: Schema = Schema::at(&super::GRAPH, 2321);
/// `RecoveryCheckpointSchema`
pub static RECOVERY_CHECKPOINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2325);
/// `RecoveryOptionSchema`
pub static RECOVERY_OPTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2326);
/// `RecoveryAssessmentSchema`
pub static RECOVERY_ASSESSMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2331);
orrery_schema::parsed!(RecoveryStep, RECOVERY_STEP_SCHEMA);
orrery_schema::parsed!(RecoveryCheckpoint, RECOVERY_CHECKPOINT_SCHEMA);
orrery_schema::parsed!(RecoveryOption, RECOVERY_OPTION_SCHEMA);
orrery_schema::parsed!(RecoveryAssessment, RECOVERY_ASSESSMENT_SCHEMA);
