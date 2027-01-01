//! Reading one file of a run's workspace on an SSH host (#2539): `workspace_read` for files that are
//! not on this machine, through Orrery's helper there (`ssh_owned_helper_script`), where the host has
//! `python3` and is Linux. The helper does what the daemon does on its own Linux host, with the same
//! guarantee: the file found is judged by what the kernel says of it, and that file is what is read.
//!
//! There is no second way. SFTP reports no device or inode and opens by name, so what it opened cannot
//! be shown to be what was checked, and a host where the helper cannot run is `Unsupported`.

use orrery_base::error::JsonObject;
use orrery_base::{OrreryError, json};
use orrery_contracts::agents::{WorkspaceCopy, WorkspaceCopyRequest, WorkspacePieces, WorkspaceRefusal};
use orrery_js::buffer;
use serde_json::Value;

use crate::ssh_owned_helper::{OwnedHelper, OwnedHelperError};

/// The most bytes asked of the helper at once.
const PIECE_BYTES: u64 = 1_048_576;

/// Whose a failure is.
pub(crate) enum CopyFailure {
    /// What the caller does with a piece failed for its own reasons, which are not the host's.
    Own(OrreryError),
    Host(OrreryError),
}

type Answer<T> = std::result::Result<T, CopyFailure>;

fn wrong<T>() -> Answer<T> {
    let error = OwnedHelperError::connection("the helper answered a workspace read with something else");
    Err(CopyFailure::Host(error.into()))
}

async fn ask(helper: &OwnedHelper, op: &str, body: Value) -> Answer<JsonObject> {
    let reply = helper.request(op, body).await;
    let reply = reply.map_err(|error| CopyFailure::Host(error.into()))?;
    if reply.contains_key("code") {
        let error = OrreryError::plain("the helper could not read the workspace");
        return Err(CopyFailure::Host(error));
    }
    Ok(reply)
}

/// `None` when the helper cannot do this on that system.
pub(crate) async fn helper_workspace_copy(
    helper: &OwnedHelper,
    request: &WorkspaceCopyRequest,
    pieces: &dyn WorkspacePieces,
) -> Answer<Option<WorkspaceCopy>> {
    let mut body = json!({
        "root": request.root,
        "rootMayBeLink": request.root_may_be_link,
        "path": request.path,
        "refuse": request.refuse,
        "maxBytes": request.max_bytes,
    });
    if let Some(known) = &request.known {
        body["known"] = known.as_str().into();
    }
    let opened = ask(helper, "workspaceOpen", body).await?;
    let says = |name: &str| opened.get(name) == Some(&Value::Bool(true));
    let number = |name: &str| opened.get(name).and_then(Value::as_u64);
    let text = |name: &str| opened.get(name).and_then(Value::as_str).map(str::to_owned);
    if says("unsupported") {
        return Ok(None);
    }
    if says("gone") {
        return Ok(Some(WorkspaceCopy::Gone));
    }
    if let Some(reason) = text("refused").as_deref().and_then(WorkspaceRefusal::parse) {
        return Ok(Some(WorkspaceCopy::Refused { reason }));
    }
    if let Some(size) = number("tooLarge") {
        return Ok(Some(WorkspaceCopy::TooLarge { size }));
    }
    let Some(path) = text("path") else { return wrong() };
    if says("unchanged") {
        return Ok(Some(WorkspaceCopy::Unchanged { path }));
    }
    let (Some(read), Some(size), Some(version)) = (number("read"), number("size"), text("version")) else {
        return wrong();
    };
    if size > request.max_bytes {
        return wrong();
    }
    let copied = match give(helper, read, size, pieces).await {
        Ok(copied) => copied,
        Err(error) => {
            // A session that was lost closed the file with it.
            let _ = helper.request("workspaceClose", json!({ "read": read })).await;
            return Err(error);
        }
    };
    let after = ask(helper, "workspaceClose", json!({ "read": read })).await?;
    if copied != size || after.get("version").and_then(Value::as_str) != Some(&version) {
        return Ok(Some(WorkspaceCopy::Changed));
    }
    Ok(Some(WorkspaceCopy::Copied {
        size,
        version,
        path,
        redacted: false,
    }))
}

/// Every piece of the file the helper has open, and how many bytes came.
async fn give(helper: &OwnedHelper, read: u64, size: u64, pieces: &dyn WorkspacePieces) -> Answer<u64> {
    let mut copied = 0;
    loop {
        let length = PIECE_BYTES.min(size + 1 - copied);
        let body = json!({ "read": read, "offset": copied, "length": length });
        let piece = ask(helper, "workspaceRead", body).await?;
        let Some(content) = piece.get("content").and_then(Value::as_str) else {
            return wrong();
        };
        let bytes = buffer::from_base64(content);
        copied += bytes.len() as u64;
        if bytes.is_empty() || copied > size {
            return Ok(copied);
        }
        pieces.write(&bytes).await.map_err(CopyFailure::Own)?;
    }
}
