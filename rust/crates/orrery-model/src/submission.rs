//! Submitting a Request and admitting a run directly: the commands, their results, and the
//! authority a caller brings. The interfaces of packages/core/src/model/request.ts and
//! admission-retry.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, JsonObject, Result};
use serde::{Deserialize, Serialize};

use crate::admission_retry::{RetryOptions, RetryResult};
use crate::{MutationActor, RunCollaboration, RunCoordinator, RunOneOff, RunOrigin, RunTurnLimit, SubmissionCommand};

/// How to go on after a recoverable failure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureRecovery {
    #[default]
    Reconcile,
}

/// Why an admission has not been settled yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmissionFailure {
    pub code: ErrorCode,
    pub message: String,
    pub recovery: FailureRecovery,
}

impl AdmissionFailure {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        AdmissionFailure {
            code,
            message: message.into(),
            recovery: FailureRecovery::Reconcile,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum SubmissionResult {
    Prepared {
        admission_id: String,
        request_id: String,
    },
    Accepted {
        admission_id: String,
        request_id: String,
        run_id: String,
    },
    RecoverableFailure {
        admission_id: String,
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        failure: AdmissionFailure,
    },
}

impl SubmissionResult {
    pub fn admission_id(&self) -> &str {
        match self {
            SubmissionResult::Prepared { admission_id, .. }
            | SubmissionResult::Accepted { admission_id, .. }
            | SubmissionResult::RecoverableFailure { admission_id, .. } => admission_id,
        }
    }

    pub fn request_id(&self) -> &str {
        match self {
            SubmissionResult::Prepared { request_id, .. }
            | SubmissionResult::Accepted { request_id, .. }
            | SubmissionResult::RecoverableFailure { request_id, .. } => request_id,
        }
    }

    pub fn run_id(&self) -> Option<&str> {
        match self {
            SubmissionResult::Prepared { .. } => None,
            SubmissionResult::Accepted { run_id, .. } => Some(run_id),
            SubmissionResult::RecoverableFailure { run_id, .. } => run_id.as_deref(),
        }
    }
}

/// `verifyRunAdmitted`, for an authority that has it.
#[async_trait(?Send)]
pub trait RunAdmissionVerifier {
    /// Verify existing exact durable ownership without attributing or repairing it.
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()>;
}

/// Verified server-side authority. Rechecks must consult live grants/revocation.
#[async_trait(?Send)]
pub trait SubmissionAuthority {
    fn workspace_id(&self) -> &str;
    fn actor(&self) -> &MutationActor;
    async fn authorize(&self, command: &SubmissionCommand) -> Result<()>;
    async fn on_run_admitted(&self, run_id: &str) -> Result<()>;
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        None
    }
}

#[async_trait(?Send)]
pub trait SubmissionService {
    async fn submit(
        &self,
        command: SubmissionCommand,
        authority: Rc<dyn SubmissionAuthority>,
        retry: Option<RetryOptions>,
    ) -> Result<SubmissionResult>;
    async fn reconcile(&self, admission_id: &str, authority: Rc<dyn SubmissionAuthority>) -> Result<SubmissionResult>;
    async fn inspect(&self, admission_id: &str, authority: Rc<dyn SubmissionAuthority>) -> Result<SubmissionResult>;
    async fn list(&self, authority: Rc<dyn SubmissionAuthority>) -> Result<Vec<SubmissionResult>>;
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectAdmissionCommand {
    pub workflow_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vars: Option<JsonObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_workflow_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_config_generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    /// A delegated run's parent workspace, run and step (#883): recorded on the run, never
    /// authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunOrigin>,
    /// The coordinator thread and action the run is admitted through (#1893): recorded on the run,
    /// never authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<RunCoordinator>,
    /// The parent's collaboration group a delegated run joins (#376, protocol 2.102): recorded on
    /// the run for the delegation bridge, never authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<RunCollaboration>,
    /// The one-off graph this run is (#2444). Never set by `runs.admit`: it needs an authority that
    /// grants exactly it (`DirectAdmissionAuthority::one_off`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_off: Option<RunOneOff>,
    /// The most agent turns the run and the runs below it may take (#2443). Never set by
    /// `runs.admit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_limit: Option<RunTurnLimit>,
    /// A named git ref the run works from (#883): checked before admission, fetched at creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    /// The object `git_ref` must name (#1852, protocol 2.78): a commit, or an annotated tag's tag
    /// object. Admission ends with the final refusal `GIT_REF_MOVED` unless the ref names exactly
    /// this object when it is checked; only with `git_ref`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_git_ref_object: Option<String>,
    /// Launch vars protected as if the workflow declared them `sensitive` (#363).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive_vars: Option<Vec<String>>,
    /// Values redacted wherever they appear in the run (#363).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protected_values: Option<Vec<String>>,
    /// A fence (#883, `admissions.fence`): claims the key so that no later admission under it can
    /// admit a run. Never set by `runs.admit`. Absent or `true`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fence: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum DirectAdmissionResult {
    Prepared {
        admission_id: String,
    },
    Accepted {
        admission_id: String,
        run_id: String,
    },
    RecoverableFailure {
        admission_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        failure: AdmissionFailure,
    },
    /// The key was claimed by a fence: no run was, or ever will be, admitted under it (#883).
    Fenced {
        admission_id: String,
    },
}

impl DirectAdmissionResult {
    pub fn admission_id(&self) -> &str {
        match self {
            DirectAdmissionResult::Prepared { admission_id }
            | DirectAdmissionResult::Accepted { admission_id, .. }
            | DirectAdmissionResult::RecoverableFailure { admission_id, .. }
            | DirectAdmissionResult::Fenced { admission_id } => admission_id,
        }
    }

    pub fn run_id(&self) -> Option<&str> {
        match self {
            DirectAdmissionResult::Prepared { .. } | DirectAdmissionResult::Fenced { .. } => None,
            DirectAdmissionResult::Accepted { run_id, .. } => Some(run_id),
            DirectAdmissionResult::RecoverableFailure { run_id, .. } => run_id.as_deref(),
        }
    }
}

/// One named ref allowed for one admission beyond the workspace's `allowedRefs` (#1852), together
/// with the object it must name. The two are one grant: the ref is allowed only while it names
/// exactly `object`, so an allowance never admits whatever the ref names when it is checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRefAllowance {
    /// A fully qualified ref (`refs/heads/…` or `refs/tags/…`), matched exactly: never a pattern.
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// The full lowercase hex id of the object `ref` must name (for an annotated tag, the tag
    /// object).
    pub object: String,
}

#[async_trait(?Send)]
pub trait DirectAdmissionAuthority {
    fn workspace_id(&self) -> &str;
    fn actor(&self) -> &MutationActor;
    /// A ref and the object it must name, allowed for this one admission beyond the workspace's
    /// `allowedRefs` (#1852): set only by trusted in-process composition (the feedback-trigger
    /// dispatcher, from the repository binding), never from the wire. It must be exactly the
    /// command's own `git_ref` and `expected_git_ref_object`, or nothing is claimed; the admission
    /// records it, and creation, replay and recovery need the same allowance.
    fn git_ref_allowance(&self) -> Option<&GitRefAllowance> {
        None
    }
    /// The one-off graph this one admission may create a run of (#2444): set only by the start path
    /// of an approved coordinator action, never from the wire. It must equal the command's own
    /// `one_off`. Creating the run needs it. Finding, inspecting or finishing the admission of a run
    /// that already exists does not, so a receipt stays readable and no receipt can start the graph.
    fn one_off(&self) -> Option<&RunOneOff> {
        None
    }
    async fn authorize(&self, command: &DirectAdmissionCommand) -> Result<()>;
    async fn on_run_admitted(&self, run_id: &str) -> Result<()>;
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        None
    }
}

#[async_trait(?Send)]
pub trait RetrySafeAdmissions {
    async fn submit(
        &self,
        command: SubmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn SubmissionAuthority>,
    ) -> Result<RetryResult<SubmissionResult>>;
    async fn admit_run(
        &self,
        command: DirectAdmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn DirectAdmissionAuthority>,
    ) -> Result<RetryResult<DirectAdmissionResult>>;
}

#[cfg(test)]
mod tests {
    use orrery_base::json;
    use orrery_js::json::{from_value, stringify};

    use super::*;

    #[test]
    fn writes_results_as_the_wire_has_them() {
        let failed = SubmissionResult::RecoverableFailure {
            admission_id: "adm_1".into(),
            request_id: "req_1".into(),
            run_id: None,
            failure: AdmissionFailure::new(ErrorCode::StoreWrite, "disk full"),
        };
        let text = r#"{"state":"recoverable-failure","admissionId":"adm_1","requestId":"req_1","failure":{"code":"STORE_WRITE","message":"disk full","recovery":"reconcile"}}"#;
        assert_eq!(stringify(&failed), text);
        let fenced = DirectAdmissionResult::Fenced {
            admission_id: "adm_1".into(),
        };
        assert_eq!(stringify(&fenced), r#"{"state":"fenced","admissionId":"adm_1"}"#);
    }

    #[test]
    fn leaves_out_what_a_command_does_not_say() {
        let command: DirectAdmissionCommand = from_value(json!({ "workflowId": "review", "gitRef": "main" })).unwrap();
        assert_eq!(stringify(&command), r#"{"workflowId":"review","gitRef":"main"}"#);
        let fence = DirectAdmissionCommand { fence: true, ..command };
        assert_eq!(
            stringify(&fence),
            r#"{"workflowId":"review","gitRef":"main","fence":true}"#
        );
    }
}
