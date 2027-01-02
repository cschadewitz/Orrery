//! The coordinator admit field (#1893, protocol 2.87; incubating flag `coordinator`): the
//! `coordinator: { workspaceId, threadId, actionId }` that `runs.admit` takes, recorded on the run.
//! The public operator admission and Request commands take no such field: for them the daemon passes
//! none here, so only a call made under `via` records one.
//!
//! It is a record, never authority: it grants no permission. One thing reads `verified`, which only the
//! daemon records: such a start may name the configuration from before a restart when nothing recorded
//! changed (`across_restart`, #2677). Beyond that nothing reads it to decide anything: admission runs under the
//! caller's (for an action, the approver's) own credential, scope and preflight guards exactly as it
//! would without it, so naming a coordinator can never widen what the caller could admit. What this
//! module decides is only whether the statement is honest enough to record:
//!
//! - With the flag off the daemon does not take it (`hello.admitFields` does not list it).
//! - A call this daemon makes for an approved coordinator action (the guard bound `via`) records
//!   exactly that thread and action, under this daemon's workspace, as `verified`: a field that says
//!   anything else is refused, and an absent one is filled in from `via`, so such a run always says so.
//! - Any other caller (a linked daemon's coordinator, through the credential it holds here) states
//!   its own workspace, thread and action. Nothing here can verify that statement (no linked sender
//!   is verified yet), so it is recorded as `caller-reported`, like `origin`, and every surface shows
//!   it as that caller's report, never as a run started through the coordinator. It may not name this
//!   daemon's workspace: only this daemon's coordinator path speaks for this daemon's threads.
//!
//! A caller never states the attribution: the field it sends is a `RunCoordinatorStatement`, which
//! has none, and only this function sets it.
//!
//! From packages/daemon/src/coordinator/admit-field.ts.

use orrery_auth::errors::auth_forbidden;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_model::features::feature_enabled;
use orrery_model::{ActorVia, MutationActor, RunCoordinator, RunCoordinatorAttribution, RunCoordinatorStatement};

/// Whether this daemon takes the field now: `coordinator` in `hello.admitFields`.
pub fn takes_coordinator_field() -> bool {
    feature_enabled("coordinator")
}

/// The `coordinator` to record for one admission, from the field the caller sent, the actor the guard
/// bound and this daemon's workspace. Fails when the field may not be taken or does not match.
pub fn coordinator_to_record(
    field: Option<&RunCoordinatorStatement>,
    actor: Option<&MutationActor>,
    workspace_id: Option<&str>,
) -> Result<Option<RunCoordinator>> {
    let unsupported = |message| Err(OrreryError::new(ErrorCode::NotSupported, message));
    if !takes_coordinator_field() {
        return match field {
            Some(_) => unsupported("this daemon does not take the coordinator admit field"),
            None => Ok(None),
        };
    }
    let record = |statement: RunCoordinatorStatement, attribution| RunCoordinator {
        workspace_id: statement.workspace_id,
        thread_id: statement.thread_id,
        action_id: statement.action_id,
        attribution,
    };
    match actor.and_then(|actor| actor.via.as_ref()) {
        // A hook never admits a run (#1943): an `orrery` hook calls only reads and its own run's controls.
        Some(ActorVia::HookVia(_)) => Err(auth_forbidden()),
        Some(ActorVia::CoordinatorVia(via)) => {
            // Without its own workspace id the daemon cannot state the record; it never guesses one.
            let Some(workspace_id) = workspace_id.filter(|id| !id.is_empty()) else {
                return unsupported("this daemon has no workspace id to record");
            };
            let own = RunCoordinatorStatement {
                workspace_id: workspace_id.to_owned(),
                thread_id: via.coordinator.clone(),
                action_id: via.action.clone(),
            };
            if field.is_some_and(|field| *field != own) {
                return Err(auth_forbidden());
            }
            Ok(Some(record(own, RunCoordinatorAttribution::Verified)))
        }
        None => match field {
            Some(field) if workspace_id == Some(&field.workspace_id) => Err(auth_forbidden()),
            Some(field) => Ok(Some(record(field.clone(), RunCoordinatorAttribution::CallerReported))),
            None => Ok(None),
        },
    }
}
