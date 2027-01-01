//! The policy fence on Orrery's own file executor (#703).
//!
//! An ACP agent that is given `fs.readTextFile`/`fs.writeTextFile` asks *Orrery* to read and
//! write its files: Orrery's process does the I/O. Before this, those handlers checked the
//! session roots and Orrery's protected paths and nothing else, so an agent that simply never
//! sent `session/request_permission` wrote whatever it liked inside its roots, whatever the
//! policy said. The decision to ask was the agent's.
//!
//! Now every `fs/*` call is decided by the same evaluated policy as an ask, read fresh for the
//! call, immediately before the I/O (`authorize_fs` in the ACP session):
//!
//! - **allow**: the call proceeds.
//! - **deny**: refused; nothing is read or written.
//! - **ask**: Orrery asks a person on the agent's behalf, with one-time options only, and the
//!   call proceeds only on that answer's `allow_once`, which covers this one operation. The
//!   policy is read again after the answer and the turn must still be live.
//!
//! An answer the agent's own earlier ask received is not reused for a later `fs/*` call: one
//! answer covers one operation, and a permit minted from an ask's caller-supplied locations
//! waits for physical target verification (#703 review). So an agent that asks before writing
//! is asked about the write too.
//!
//! What this covers and what it does not: it is the client-owned ACP file path only. An
//! agent's native tools (its own shell, its own file access, an MCP server it connects to by
//! itself) never pass through Orrery and are not covered; keeping an agent to this path is an
//! operating-system boundary's job (ADR 0009). On a local host the target is resolved
//! physically (`resolve_owned_fs_target`): a link inside the roots that leads outside them is
//! refused, the policy decides both the path as written and the file it reaches (the stricter
//! answer stands), and the I/O goes to the resolved file (`owned_fs_io`). Only an ordinary
//! file is read or written. An existing file is bound to the identity the decision saw (checked
//! before a safe open and again on the descriptor). A new file in a directory that exists is
//! bound too (created through the checked, open directory). One whose directories must be made
//! first is created the same anchored way but is best effort (`compatibility`): the directories
//! made are checked only for type and device (#1034). A path whose identity
//! cannot be established is refused. This is still not an operating-system boundary. On a remote
//! (SSH) host with `python3` the same checks run on the host in a helper sent over the
//! connection, and the I/O there is bound as it is locally (#1032),
//! except a new file whose directories must be made first, which is best effort and recorded
//! `unbound`. Without it the target is resolved and contained the same way over SFTP, and only
//! an ordinary file is read or written there, but its I/O is not bound to a file's identity;
//! a host with no SFTP subsystem has its paths compared as written.
//!
//! The durable record is separate (`record_fs_operation`, `agent.fs.authorized` and
//! `agent.fs.completed`): each authorized operation is recorded, durably (the store's exact-event
//! barrier, or the operation is refused), before its I/O can start, and its outcome after,
//! through a recorder bound to the step, session and turn it was authorized in. The record
//! names the file by a bounded, root-relative reference only. After the record the policy is
//! read again and must still allow the operation, the turn must be live and the target
//! unchanged; otherwise the outcome is `not-dispatched`. A write that failed once it may have
//! changed the file is `effect-unknown`, never `failed`. An authorization with no outcome is
//! execution-unknown (`owned_fs_executions`), never replayed. The `fs:` decisions logged through
//! `on_permission` remain the decision log, written alongside and not awaited.

use orrery_base::node_path::{is_absolute, join, relative};
use orrery_contracts::acp::ToolCallUpdate;
use orrery_contracts::agents::{FsAccess, OwnedFsTarget};
use orrery_model::permission::{PermissionExplanation, PermissionPolicy};
use serde_json::json;

use crate::permissions::{PermissionEvalContext, explain_permission, physical_path_of, strictness};
use crate::policy_call::policy_call_from_acp_tool_call;

/// The tool call an `fs/*` request is decided as. Its id is `orrery-fs-<access>` unless given.
pub fn fs_tool_call(path: &str, access: FsAccess, tool_call_id: Option<&str>) -> ToolCallUpdate {
    let (verb, kind) = match access {
        FsAccess::Read => ("Read", "read"),
        FsAccess::Write => ("Write", "edit"),
    };
    let id = tool_call_id.map_or_else(|| format!("orrery-fs-{}", access.as_str()), str::to_owned);
    ToolCallUpdate::new(id)
        .with("title", format!("{verb} {path}"))
        .with("kind", kind)
        .with("locations", json!([{ "path": path }]))
}

/// The policy's answer for one `fs/*` call, protected paths first, with what decided it, for the
/// `fs:` record (#702).
pub fn explain_fs_call(
    policy: &PermissionPolicy,
    path: &str,
    access: FsAccess,
    ctx: &PermissionEvalContext,
) -> PermissionExplanation {
    let call = policy_call_from_acp_tool_call(&fs_tool_call(path, access, None));
    explain_permission(policy, &call, Some(ctx))
}

/// Where a local `fs/*` request really lands (#703): see [`OwnedFsTarget`].
pub fn resolve_owned_fs_target(path: &str, roots: &[String]) -> OwnedFsTarget {
    let Some(io) = physical_path_of(path) else {
        return OwnedFsTarget::Unresolvable;
    };
    for root in roots {
        let Some(physical_root) = physical_path_of(root) else {
            return OwnedFsTarget::Unresolvable;
        };
        let rel = relative(&physical_root, &io);
        if rel.is_empty() || (!rel.starts_with("..") && !is_absolute(&rel)) {
            let as_written = join(&[root, &rel]);
            return OwnedFsTarget::Inside { io, as_written };
        }
    }
    OwnedFsTarget::Outside
}

/// The stricter of two answers: deny over ask over allow. On a tie, the first.
pub fn stricter_explanation(a: PermissionExplanation, b: PermissionExplanation) -> PermissionExplanation {
    if strictness(b.decision) > strictness(a.decision) {
        b
    } else {
        a
    }
}
