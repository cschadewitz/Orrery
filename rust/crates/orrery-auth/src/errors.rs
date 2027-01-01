//! The refusals, in one place so every path that refuses says the same thing.
//!
//! Messages are generic on purpose. A missing credential is `AUTH_REQUIRED`; a malformed,
//! unknown, wrong, expired or revoked one is the same `AUTH_INVALID` with the same message and
//! no details, whichever it was - the reason is the audit log's (audit.rs), never the
//! caller's. A verified caller asking for an operation it was not granted is `AUTH_FORBIDDEN`.
//!
//! A *resource* the caller may not see is not `AUTH_FORBIDDEN`: that would confirm it exists.
//! It is the same not-found the method gives for an id that names nothing, built here so the
//! two cannot drift - the guard throws these for both cases rather than letting the
//! underlying model answer one and the guard answer the other.

use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, json};

use orrery_protocol::{ProtocolError, ProtocolFault, ProtocolOnlyErrorCode, protocol_error};

pub const AUTH_REQUIRED_MESSAGE: &str = "authentication required";
pub const AUTH_INVALID_MESSAGE: &str = "invalid credentials";
pub const AUTH_FORBIDDEN_MESSAGE: &str = "not permitted";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthFailureCode {
    Required,
    Invalid,
    Forbidden,
}

impl AuthFailureCode {
    fn code(self) -> ProtocolOnlyErrorCode {
        match self {
            AuthFailureCode::Required => ProtocolOnlyErrorCode::AuthRequired,
            AuthFailureCode::Invalid => ProtocolOnlyErrorCode::AuthInvalid,
            AuthFailureCode::Forbidden => ProtocolOnlyErrorCode::AuthForbidden,
        }
    }

    pub fn as_str(self) -> &'static str {
        self.code().as_str()
    }

    pub fn message(self) -> &'static str {
        match self {
            AuthFailureCode::Required => AUTH_REQUIRED_MESSAGE,
            AuthFailureCode::Invalid => AUTH_INVALID_MESSAGE,
            AuthFailureCode::Forbidden => AUTH_FORBIDDEN_MESSAGE,
        }
    }

    fn fault(self) -> OrreryError {
        ProtocolFault::new(self.code(), self.message()).into()
    }
}

pub fn auth_required() -> OrreryError {
    AuthFailureCode::Required.fault()
}

pub fn auth_invalid() -> OrreryError {
    AuthFailureCode::Invalid.fault()
}

pub fn auth_forbidden() -> OrreryError {
    AuthFailureCode::Forbidden.fault()
}

pub fn auth_error(code: AuthFailureCode) -> ProtocolError {
    protocol_error(code.code(), code.message(), None)
}

// ----------------------------------------------------------- the not-founds

/// What `runs.events` (and the engine's `get_state`) say for a run with no log.
pub fn run_not_found(run_id: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunNotFound, format!("run {run_id} not found")).with_details(json!({ "runId": run_id }))
}

/// What the registry says for an id it has not got - minus `known`, the list of every
/// registered id, which is exactly what a workflow allowlist exists to hide.
pub fn workflow_not_found(workflow_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::WorkflowNotFound,
        format!("workflow '{workflow_id}' not registered"),
    )
}

/// What `files.*` say for a picture or recording that run's log does not name (#2536), or no such run.
pub fn media_not_found(run_id: &str, media_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::ArtifactMissing,
        format!("media {media_id} in run {run_id} not found"),
    )
    .with_details(json!({ "runId": run_id, "mediaId": media_id }))
}

/// What `artifacts.get` says for an address that names nothing - the same address, the same details.
/// `params` is the call's own: an `artifactId`, or a `runId` and `name` and perhaps a `version`.
pub fn artifact_not_found(params: &Json) -> OrreryError {
    // A template literal writes an absent field as `undefined`.
    let text = |name: &str| match params.get(name) {
        None => "undefined".to_owned(),
        Some(Json::String(text)) => text.clone(),
        Some(other) => orrery_js::json::stringify(other),
    };
    let mut details = JsonObject::new();
    let mut keep = |name: &str| {
        if let Some(value) = params.get(name) {
            details.insert(name.to_owned(), value.clone());
        }
    };
    let address = if params.get("artifactId").is_some() {
        keep("artifactId");
        text("artifactId")
    } else {
        for name in ["runId", "name", "version"] {
            keep(name);
        }
        let version = if params.get("version").is_some() {
            format!("@v{}", text("version"))
        } else {
            String::new()
        };
        format!("{}{version} in run {}", text("name"), text("runId"))
    };
    OrreryError::new(ErrorCode::ArtifactMissing, format!("artifact {address} not found")).with_details(details)
}

/// What `files.*` say for every workspace file they do not serve (#2539): outside the workspace,
/// protected, not an ordinary file, not there, or in a run the caller cannot see or that does not
/// exist. One text with nothing of the request in it, so it cannot say which.
pub fn workspace_file_not_found() -> OrreryError {
    OrreryError::new(ErrorCode::FileNotFound, "no such file in this run's workspace")
}

/// What `inputs.answer` says for a request id it cannot find (control `find_input`).
pub fn input_not_found(request_id: &str, run_id: Option<&str>) -> OrreryError {
    let mut details = JsonObject::new();
    details.insert("requestId".to_owned(), request_id.into());
    if let Some(run_id) = run_id {
        details.insert("runId".to_owned(), run_id.into());
    }
    OrreryError::new(
        ErrorCode::RunState,
        format!("no human input '{request_id}' in this store"),
    )
    .with_details(details)
}

/// What `claims.release` says for a work item nobody has claimed (engine `release_claim`).
pub fn claim_not_found(work_item_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::ClaimNotFound,
        format!("work item {work_item_id} is not claimed"),
    )
    .with_details(json!({ "workItemId": work_item_id }))
}

/// What `PlanService.require_plan` says for a plan id or key that names nothing (#366).
pub fn plan_not_found(id_or_key: &str) -> OrreryError {
    OrreryError::new(ErrorCode::PlanNotFound, format!("plan '{id_or_key}' not found"))
}

/// `codeOf(e)`: the wire code of any failure, or the code of the system call that failed (`EACCES`).
/// `INTERNAL` for one without a code of its own.
pub fn code_of(error: &OrreryError) -> String {
    match ProtocolFault::of(error) {
        Some(fault) => fault.code.as_str().to_owned(),
        None => error.errno().unwrap_or_else(|| error.code().as_str()).to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use orrery_base::NodeResult as _;

    use super::*;

    #[test]
    fn a_failure_has_its_own_code_where_it_has_one() {
        let unreadable = std::fs::read("/nowhere/at/all")
            .node("open", "/nowhere/at/all")
            .unwrap_err();
        assert_eq!(code_of(&unreadable), "ENOENT");
        assert_eq!(code_of(&plan_not_found("one")), "PLAN_NOT_FOUND");
        assert_eq!(code_of(&OrreryError::plain("a bug")), "INTERNAL");
    }
}
