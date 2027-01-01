//! Which of some paths are files of a run's workspace on an SSH host that may be served (#2544):
//! `workspace_look` for files that are not on this machine, through Orrery's helper there as
//! `ssh_workspace_read` does it. No file is opened. Where the helper cannot run nothing is listed,
//! since nothing would be served.

use orrery_base::{OrreryError, Result, json};
use orrery_contracts::agents::{WorkspaceEntry, WorkspaceLook, WorkspaceLookRequest};
use serde_json::Value;

use crate::ssh_owned_helper::{OwnedHelper, OwnedHelperError};

/// `None` when the helper cannot do this on that system.
pub(crate) async fn helper_workspace_look(
    helper: &OwnedHelper,
    request: &WorkspaceLookRequest,
) -> Result<Option<WorkspaceLook>> {
    let body = json!({
        "root": request.root,
        "rootMayBeLink": request.root_may_be_link,
        "paths": request.paths,
        "refuse": request.refuse,
    });
    let reply = helper.request("workspaceLook", body).await?;
    if reply.contains_key("code") {
        return Err(OrreryError::plain("the helper could not look at the workspace"));
    }
    let says = |name: &str| reply.get(name) == Some(&Value::Bool(true));
    if says("unsupported") {
        return Ok(None);
    }
    if says("gone") {
        return Ok(Some(WorkspaceLook::Gone));
    }
    let answers = reply.get("files").and_then(Value::as_array);
    let answers = answers.filter(|answers| answers.len() == request.paths.len());
    let files = answers.and_then(|answers| answers.iter().map(entry_of).collect());
    let files = files
        .ok_or_else(|| OwnedHelperError::connection("the helper answered a look at a workspace with something else"))?;
    Ok(Some(WorkspaceLook::Looked { files }))
}

/// `None` for what is no answer at all, and an answer of `None` for a path that is not served.
fn entry_of(answer: &Value) -> Option<Option<WorkspaceEntry>> {
    if answer.is_null() {
        return Some(None);
    }
    let changed_at = answer.get("changedAt")?;
    Some(Some(WorkspaceEntry {
        path: answer.get("path")?.as_str()?.to_owned(),
        size: answer.get("size")?.as_u64()?,
        // A time past what 64 bits hold stays past what a date holds.
        changed_at: changed_at.as_i64().or_else(|| Some(changed_at.as_f64()? as i64))?,
    }))
}
