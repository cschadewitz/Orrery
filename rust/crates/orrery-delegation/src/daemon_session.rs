//! A delegated agent session: a workflow run on another Orrery daemon (#883). From
//! packages/daemon/src/delegation/daemon-session.ts.

use orrery_base::{ErrorCode, Json, OrreryError, json};

/// The calls a delegation makes. A daemon that does not answer all of them cannot take one.
pub const DELEGATION_METHODS: &[&str] = &[
    "hello",
    "operator.discover",
    "runs.admit",
    "admissions.find",
    "admissions.fence",
    "admissions.get",
    "admissions.reconcile",
    "runs.get",
    "runs.events",
    "runs.cancel",
    "inputs.list",
    "inputs.answer",
    "artifacts.list",
    "artifacts.get",
];

/// Why a delegation was refused: `DELEGATION_REFUSED`'s `details.reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DelegationRefusalReason {
    ProfileInvalid,
    CredentialMissing,
    NotEnrolled,
    Tunnel,
    Auth,
    Protocol,
    AdmissionClosed,
    Workflow,
    GitRef,
    ScopeChanged,
    /// A linked daemon could not prove which workspace it serves, so the credential was not sent (#2011).
    WorkspaceUnconfirmed,
    EnrollmentInProgress,
}

impl DelegationRefusalReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProfileInvalid => "profile-invalid",
            Self::CredentialMissing => "credential-missing",
            Self::NotEnrolled => "not-enrolled",
            Self::Tunnel => "tunnel",
            Self::Auth => "auth",
            Self::Protocol => "protocol",
            Self::AdmissionClosed => "admission-closed",
            Self::Workflow => "workflow",
            Self::GitRef => "git-ref",
            Self::ScopeChanged => "scope-changed",
            Self::WorkspaceUnconfirmed => "workspace-unconfirmed",
            Self::EnrollmentInProgress => "enrollment-in-progress",
        }
    }
}

/// `DELEGATION_REFUSED` for a remote. `more` is an object of further details.
pub fn delegation_refusal(
    profile: &str,
    reason: DelegationRefusalReason,
    message: impl AsRef<str>,
    more: Json,
) -> OrreryError {
    let mut details = json!({ "reason": reason.as_str(), "profile": profile });
    if let (Some(details), Json::Object(more)) = (details.as_object_mut(), more) {
        details.extend(more);
    }
    OrreryError::new(ErrorCode::DelegationRefused, message).with_details(details)
}
